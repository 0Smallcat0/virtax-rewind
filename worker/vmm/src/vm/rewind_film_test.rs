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
        tokio::spawn(
            async move { tokio::io::copy_bidirectional(&mut guest, &mut terminal).await },
        );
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
                let times = check(&mut linux, point, &mut now)?;
                println!("rewound in {:.1} ms", ms(whole(&times)));
                println!("  processor held  {:5.1}", ms(times.pause));
                println!(
                    "  memory          {:5.1}  {} pages",
                    ms(times.memory),
                    times.pages
                );
                println!("  disk, devices   {:5.1}", ms(times.devices));
                println!("  registers       {:5.1}", ms(times.processors));
                println!("  running again   {:5.1}", ms(times.resume));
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

/// One way back to the point, as often as it goes in VIRTAX_FILM_SECONDS. A
/// round is what the rate proof times: the machine is at the point again and
/// the guest has written 16 pages; a machine that was started is ended too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires x86 KVM, the host module and a Linux guest"]
async fn counter() -> anyhow::Result<()> {
    const PAGES: u64 = 16;
    /// Tells the guest to leave out the read of its disk (rewind-ci/guest.c).
    const ONLY_WRITE: u64 = 1 << 32;
    let side = std::env::var("VIRTAX_FILM_SIDE")?;
    let seconds = Duration::from_secs(rounds("VIRTAX_FILM_SECONDS", 12) as u64);
    let mut linux = Linux::boot(" bench")?;
    let at = linux.up();
    for pages in [8_192, 1] {
        worked(&linux.session.vm.maker.guest, at, pages, Instant::now());
    }
    let own = linux.layer(1);
    linux.session.capture(own)?;
    let (title, what) = match side.as_str() {
        "rewind" => ("rewind in place", "rewinds"),
        "start" => {
            // Held, the session's machine takes no processor from the others.
            assert!(linux.session.vm.pause() == vcpu::Paused::Whole);
            ("a new machine from the point", "machines")
        }
        other => anyhow::bail!("no such side: {other}"),
    };
    print!("\x1b[2J\x1b[H");
    println!("{title}\n");
    let mut next = 2;
    let mut times: Vec<Duration> = Vec::new();
    let begin = Instant::now();
    let mut shown = begin;
    loop {
        let start = Instant::now();
        if side == "rewind" {
            linux.session.rewind()?;
            worked_only(&linux.session.vm.maker.guest, at, PAGES | ONLY_WRITE);
        } else {
            next += 1;
            let own = linux.layer(next);
            let name = MemoryName::try_from(own.to_string().as_str())?;
            let state = &linux.session.point.as_ref().unwrap().state;
            let region = linux
                .control
                .create(Bytes(SIZE), &[linux.layer(0)], &own)??
                .name;
            linux.control.map(&region, &name, Bytes(0))??;
            let backing = Backing::Module(name);
            let (out, _reader) = serial::output();
            let setup = linux.host.setup(&backing, out);
            let vm = Vm::start(setup, super::super::super::Beginning::Carry(state))?;
            worked_only(&vm.maker.guest, at, PAGES | ONLY_WRITE);
            drop(vm);
            linux.control.remove(&region)??;
        }
        times.push(start.elapsed());
        let over = begin.elapsed() >= seconds;
        if over || shown.elapsed() >= Duration::from_millis(50) {
            shown = Instant::now();
            let ran = begin.elapsed().as_secs_f64();
            let count = times.len();
            print!(
                "\x1b[3H{what:<10} {count:>8}\x1b[K\n{:<10} {ran:>8.2} s\x1b[K\n{:<10} {:>8.0}\x1b[K\n",
                "clock",
                "a second",
                count as f64 / ran
            );
            std::io::stdout().flush()?;
        }
        if over {
            break;
        }
    }
    times.sort_unstable();
    println!("{:<10} {:>8.2} ms", "median", ms(times[times.len() / 2]));
    println!(
        "counter_ns {side} rounds {} elapsed {}",
        times.len(),
        begin.elapsed().as_nanos()
    );
    linux.end()
}

/// Has the guest write its pages and nothing else, and waits until it has.
fn worked_only(guest: &GuestMemoryMmap, at: u64, order: u64) {
    let start = Instant::now();
    guest
        .write_obj(order, GuestAddress(at + 15 * 8))
        .unwrap();
    while guest.read_obj::<u64>(GuestAddress(at + 16 * 8)).unwrap() != order {
        assert!(start.elapsed() < Duration::from_secs(2), "no work is done");
        std::hint::spin_loop();
    }
}
