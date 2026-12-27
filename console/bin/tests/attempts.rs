use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_stream::wrappers::TcpListenerStream;
use tonic::{Request, Response, Status, async_trait};
use virtax_control_api::access as a;
use virtax_program::testing::{Running, loopback};

/// As many sign-ins as control lets wait: the console holds no more.
const WAITING_AT_MOST: usize = 1000;

static BEGUN: AtomicUsize = AtomicUsize::new(0);
static FINISHED: AtomicUsize = AtomicUsize::new(0);

/// Control, as far as sign-in goes: every begin gives an attempt, and every
/// finish refuses its answer, as a wrong one is refused.
#[derive(Clone)]
struct Control;

#[async_trait]
impl a::access_server::Access for Control {
    async fn begin(&self, _: Request<a::BeginRequest>) -> Result<Response<a::BeginAnswer>, Status> {
        let n = BEGUN.fetch_add(1, Ordering::SeqCst);
        Ok(Response::new(a::BeginAnswer {
            attempt: format!("attempt-{n}"),
            at: "https://provider.virtax.test/authorize".to_owned(),
        }))
    }

    async fn finish(&self, _: Request<a::FinishRequest>) -> Result<Response<a::Session>, Status> {
        FINISHED.fetch_add(1, Ordering::SeqCst);
        Err(Status::invalid_argument(
            "the provider's answer does not vouch for anyone",
        ))
    }
}

async fn control(at: std::net::Ipv4Addr) {
    let listener = TcpListener::bind(SocketAddr::new(at.into(), virtax_client::api::PORT))
        .await
        .expect("the control API's port on the test's own address");
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(a::access_server::AccessServer::new(Control))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );
}

/// What the console answers `request`: its status line, the attempt cookie
/// it sets if any, and its body.
async fn asked(
    running: &mut Running,
    at: SocketAddr,
    request: String,
) -> (String, Option<String>, Value) {
    let started = Instant::now();
    let mut stream = loop {
        match TcpStream::connect(at).await {
            Ok(stream) => break stream,
            Err(_) => {
                assert_eq!(
                    running.exited(),
                    None,
                    "the console exited before it listened"
                );
                assert!(
                    started.elapsed() < Duration::from_secs(20),
                    "the console never listened"
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    };
    stream
        .write_all(request.as_bytes())
        .await
        .expect("the console takes the request");
    let mut answer = Vec::new();
    stream
        .read_to_end(&mut answer)
        .await
        .expect("the console answers");
    let answer = String::from_utf8_lossy(&answer).into_owned();
    let (head, body) = answer.split_once("\r\n\r\n").unwrap_or((&answer, ""));
    let status = head.lines().next().unwrap_or_default().to_owned();
    let cookie = head
        .lines()
        .filter_map(|line| line.strip_prefix("set-cookie: "))
        .filter_map(|cookie| cookie.split(';').next())
        .find(|pair| {
            pair.starts_with("virtax-console-attempt=")
                && pair.len() > "virtax-console-attempt=".len()
        })
        .map(str::to_owned);
    (
        status,
        cookie,
        serde_json::from_str(body).unwrap_or(Value::Null),
    )
}

fn post(path: &str, cookie: Option<&str>, body: &str) -> String {
    let cookie = cookie
        .map(|cookie| format!("Cookie: {cookie}\r\n"))
        .unwrap_or_default();
    format!(
        "POST {path} HTTP/1.1\r\nHost: console\r\nContent-Type: application/json\r\n{cookie}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// The console keeps a browser's attempt only while control does: it is
/// let go the moment its finish is asked, whatever the answer, and the
/// console holds at most as many attempts as control lets wait.
#[tokio::test]
async fn an_attempt_is_kept_only_while_control_keeps_it_and_no_more_than_control_lets_wait() {
    let host = loopback();
    control(host).await;
    let at = SocketAddr::new(host.into(), 7482);
    let config = std::env::temp_dir().join(format!(
        "virtax-console-attempts-{}.toml",
        std::process::id()
    ));
    std::fs::write(
        &config,
        "[common]\ncontrols = []\nranges = []\nkek = \"kek\"\nnode_key = \"node\"\n\n[own]\nname = \"ctl-0\"\nat = \"127.0.0.1\"\n",
    )
    .expect("the configuration is written");
    let mut running = Running::start_alone(
        env!("CARGO_BIN_EXE_virtax-console"),
        &[
            "--listen",
            &at.to_string(),
            "--control",
            &host.to_string(),
            "--config",
            &config.to_string_lossy(),
        ],
    );
    let wrong = r#"{"answer":"https://console.virtax.test/?code=wrong"}"#;

    // Finishes with wrong answers leave no attempt behind: the attempt is
    // asked of control once, and then the console has none.
    for _ in 0..5 {
        let (status, cookie, body) =
            asked(&mut running, at, post("/console/signIn", None, "")).await;
        assert!(status.starts_with("HTTP/1.1 200"), "{status} {body}");
        let cookie = cookie.expect("an attempt cookie");
        let (status, _, body) = asked(
            &mut running,
            at,
            post("/console/signedIn", Some(&cookie), wrong),
        )
        .await;
        assert!(status.starts_with("HTTP/1.1 4"), "{status} {body}");
        let (status, _, body) = asked(
            &mut running,
            at,
            post("/console/signedIn", Some(&cookie), wrong),
        )
        .await;
        assert!(status.starts_with("HTTP/1.1 404"), "{status} {body}");
        assert_eq!(body["failure"], "missing", "{body}");
    }
    assert_eq!(
        FINISHED.load(Ordering::SeqCst),
        5,
        "each attempt finished once"
    );

    // As many attempts as control lets wait are kept, the wrong ones above
    // among none of them; the last places are taken by sign-ins all asked
    // at once, of which no more are kept than there are places; one more
    // after is refused as control says it, and control is not asked.
    const AT_ONCE: usize = 100;
    const LEFT: usize = 10;
    for n in 0..WAITING_AT_MOST - LEFT {
        let (status, _, body) = asked(&mut running, at, post("/console/signIn", None, "")).await;
        assert!(status.starts_with("HTTP/1.1 200"), "{n}: {status} {body}");
    }
    let asking: Vec<_> = (0..AT_ONCE)
        .map(|_| {
            tokio::spawn(async move {
                let mut stream = TcpStream::connect(at).await.expect("the console listens");
                stream
                    .write_all(post("/console/signIn", None, "").as_bytes())
                    .await
                    .expect("the console takes the request");
                let mut answer = Vec::new();
                stream
                    .read_to_end(&mut answer)
                    .await
                    .expect("the console answers");
                String::from_utf8_lossy(&answer).into_owned()
            })
        })
        .collect();
    let mut kept = 0;
    for asked in asking {
        let answer = asked.await.expect("asked");
        match answer.lines().next().unwrap_or_default() {
            line if line.starts_with("HTTP/1.1 200") => kept += 1,
            line if line.starts_with("HTTP/1.1 429") => {}
            line => panic!("{line}"),
        }
    }
    assert_eq!(kept, LEFT, "no more kept than there were places");
    let begun = BEGUN.load(Ordering::SeqCst);
    let (status, _, body) = asked(&mut running, at, post("/console/signIn", None, "")).await;
    assert!(status.starts_with("HTTP/1.1 429"), "{status} {body}");
    assert_eq!(body["failure"], "exhausted", "{body}");
    assert_eq!(
        body["reason"], "too many sign-ins or pairings are waiting; ask again later",
        "{body}"
    );
    assert_eq!(
        BEGUN.load(Ordering::SeqCst),
        begun,
        "control is not asked past the bound"
    );

    assert!(running.stop().await.success());
    std::fs::remove_file(&config).expect("the configuration is removed");
}
