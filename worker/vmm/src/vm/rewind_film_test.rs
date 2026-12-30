//! What the film shows (film/): a Linux guest with a shell for whoever types,
//! and the host's side of it, which takes the point and goes back to it.
use std::io::{BufRead, Write};
use std::os::unix::fs::PermissionsExt;

use sha2::{Digest, Sha256};

use super::*;

const PORT: u32 = 5_000;

fn hash(disk: &[u8]) -> String {
    let sum = Sha256::digest(disk);
    sum.iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1e3
}

fn whole(times: &Times) -> Duration {
    times.pause + times.memory + times.devices + times.processors + times.resume
}

/// The memory and the disk at the point.
struct Then {
    memory: Vec<u8>,
    disk: Vec<u8>,
}

fn point(linux: &mut Linux) -> anyhow::Result<Then> {
    let mut disk = vec![0; DISK as usize];
    let own = linux.layer(1);
    linux.session.capture_with(own, |vm| {
        Linux::work(vm, &mut disk);
        Ok(())
    })?;
    let mut memory = vec![0; SIZE as usize];
    let reference = linux
        .control
        .create(Bytes(SIZE), &[linux.layer(0)], &linux.layer(2))??;
    read(&linux.control, &reference.name, 0, &mut memory);
    linux.control.remove(&reference.name)??;
    Ok(Then { memory, disk })
}

/// Goes back, and compares every page and every sector before the guest runs.
fn check(linux: &mut Linux, then: &Then, now: &mut [u8]) -> anyhow::Result<Times> {
    let (control, region) = (&linux.control, &linux.region);
    linux.session.checked(Mode::Fresh, |vm, _| {
        let wrong = differing(control, region, &vm.maker.guest, &then.memory);
        ensure!(wrong.is_empty(), "{} pages differ", wrong.len());
        Linux::work(vm, now);
        ensure!(now == then.disk, "the disk differs");
        Ok(())
    })
}

/// The host's prompt. The guest's shell is at the socket VIRTAX_FILM_SOCKET.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires x86 KVM, the host module and a Linux guest"]
async fn shell() -> anyhow::Result<()> {
    let socket = std::env::var("VIRTAX_FILM_SOCKET")?;
    let images = std::env::var("VIRTAX_TRY_OUT")?;
    let mut linux = Linux::boot("")?;
    let connector = linux.session.connector();
    let mut guest = connector.connect_when_listening(PORT).await?;
    let listener = tokio::net::UnixListener::bind(&socket)?;
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o666))?;
    let (mut terminal, _) = listener.accept().await?;
    let between =
        tokio::spawn(async move { tokio::io::copy_bidirectional(&mut guest, &mut terminal).await });
    let vmm = std::process::id();
    print!("\x1b[2J\x1b[H");
    println!("Linux guest, 512 MiB, VMM process {vmm}");
    let mut then = None;
    let mut now = vec![0; DISK as usize];
    let mut lines = std::io::stdin().lock().lines();
    loop {
        print!("host> ");
        std::io::stdout().flush()?;
        let Some(line) = lines.next().transpose()? else {
            break;
        };
        match (line.trim(), &then) {
            ("", _) => {}
            ("quit", _) => break,
            ("point", None) => {
                then = Some(point(&mut linux)?);
                println!("point taken");
            }
            ("rewind", Some(_)) => {
                let times = linux.session.rewind()?;
                println!(
                    "rewound in {:.1} ms, VMM process {}",
                    ms(whole(&times)),
                    std::process::id()
                );
            }
            ("rewind check", Some(point)) => {
                // No time: the machine is held while all of it is compared.
                check(&mut linux, point, &mut now)?;
                println!("back at the point");
                println!("VMM process {}", std::process::id());
                println!("every page and sector: the point's");
                std::fs::write(format!("{images}/point.img"), &point.disk)?;
                std::fs::write(format!("{images}/back.img"), &now)?;
            }
            ("hash", _) => {
                Linux::work(&linux.session.vm, &mut now);
                println!("disk now       {}", hash(&now));
                if let Some(point) = &then {
                    println!("disk at point  {}", hash(&point.disk));
                }
            }
            (other, _) => println!("not known here: {other}"),
        }
    }
    between.abort();
    let _ = between.await;
    linux.end()
}
