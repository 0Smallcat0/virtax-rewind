//! A Linux guest whose devices are in use goes back to its point.
use std::os::fd::{AsRawFd, FromRawFd};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use virtax_host_module::PAGE;
use virtax_machine::{Block, BlockName, Blocks, By, Bytes, Machine, MachineId, Most, VolumeName};
use vm_memory::{Bytes as _, GuestAddress, GuestMemoryMmap};
use zerocopy::FromBytes;

use super::tests::{compare, no_trend, read, resources, shows_hyper_v, word};
use super::*;
use crate::fitting::{Fittings, InterruptController};
use crate::storage::Storage;
use crate::vm::virtio::vsock::{Connector, Stream};

#[path = "rewind_film_test.rs"]
mod film;

const SIZE: u64 = 512 << 20;
const DISK: u64 = 64 << 20;
const KEY: u64 = 0x9e37_79b9_7f4a_7c15;
/// How much memory is compared at once.
const PIECE: usize = 1 << 20;
/// How long after it is let go the guest may take to be seen at work: a
/// later one fails the test at its end.
const PATIENCE: Duration = Duration::from_millis(100);
/// One that takes this long is looked into, though it is not too late yet.
const SLOW: Duration = Duration::from_millis(40);
/// A guest that is not at work after this long hangs.
const HANG: Duration = Duration::from_secs(5);
/// How long this thread sleeps between two looks. It does not spin: that
/// would take a processor from the guest's own on a host with few.
const NAP: Duration = Duration::from_micros(50);
/// The longest a single look at the guest counts for: a longer one is this
/// thread not running, which says nothing of the guest.
const LOOK: Duration = Duration::from_millis(2);

/// A stop of a processor of this host that is worth noting.
const STOP: Duration = Duration::from_millis(5);

/// When a processor of this host stood still, and for how long.
type Stops = Arc<Mutex<Vec<(usize, Instant, Duration)>>>;

/// Watches this host's own processors, for it is a virtual machine itself: a
/// thread on each, ahead of every other one, sleeps a millisecond at a time
/// and notes when it was let run much later. The guest cannot have run on that
/// processor then either.
fn watch_host() -> Stops {
    let stops = Stops::default();
    for processor in 0..std::thread::available_parallelism().map_or(1, usize::from) {
        let stops = stops.clone();
        std::thread::spawn(move || {
            // SAFETY: both calls read a local of the size they are told, and
            // are about the calling thread.
            let set = unsafe {
                let mut on: libc::cpu_set_t = std::mem::zeroed();
                libc::CPU_SET(processor, &mut on);
                let first: libc::sched_param = libc::sched_param { sched_priority: 1 };
                libc::sched_setaffinity(0, size_of_val(&on), &raw const on) == 0
                    && libc::sched_setscheduler(0, libc::SCHED_FIFO, &raw const first) == 0
            };
            assert!(set, "cannot watch processor {processor} of this host");
            loop {
                let before = Instant::now();
                std::thread::sleep(Duration::from_millis(1));
                let slept = before.elapsed();
                if slept > STOP {
                    stops.lock().unwrap().push((processor, before, slept));
                }
            }
        });
    }
    stops
}

/// How long every thread of this process has run, and waited to be run.
fn ran() -> Vec<(String, u64, u64)> {
    let tasks = std::fs::read_dir("/proc/self/task").unwrap();
    tasks
        .filter_map(|task| {
            let path = task.ok()?.path();
            let name = std::fs::read_to_string(path.join("comm")).ok()?;
            let times = std::fs::read_to_string(path.join("schedstat")).ok()?;
            let mut times = times
                .split_whitespace()
                .map(|time| time.parse::<u64>().ok());
            let id = path.file_name()?.to_string_lossy().into_owned();
            Some((
                format!("{} {id}", name.trim()),
                times.next()??,
                times.next()??,
            ))
        })
        .collect()
}

/// The kernel's trace, when rewind-ci/linux.sh has armed it before the test:
/// arming it in the middle of a round calls out to every processor hundreds of
/// times, which made rounds late that were not.
struct Trace {
    marker: std::fs::File,
    kept: usize,
}

impl Trace {
    const AT: &str = "/sys/kernel/tracing";

    fn armed() -> Option<Self> {
        std::env::var_os("VIRTAX_TRY_TRACE")?;
        let marker = std::fs::File::options()
            .write(true)
            .open(format!("{}/trace_marker", Self::AT))
            .unwrap();
        Some(Self { marker, kept: 0 })
    }

    fn mark(&mut self, what: &str) {
        std::io::Write::write_all(&mut self.marker, what.as_bytes()).unwrap();
    }

    /// Keeps what led up to now as a file of its own, for the first few.
    fn keep(&mut self, round: usize) {
        if self.kept == 6 {
            return;
        }
        self.kept += 1;
        std::fs::write(format!("{}/tracing_on", Self::AT), "0").unwrap();
        let trace = std::fs::read(format!("{}/trace", Self::AT)).unwrap();
        let directory = std::env::var("VIRTAX_TRY_OUT").unwrap();
        std::fs::write(format!("{directory}/trace-{round}.txt"), trace).unwrap();
        std::fs::write(format!("{}/trace", Self::AT), "").unwrap();
        std::fs::write(format!("{}/tracing_on", Self::AT), "1").unwrap();
    }
}

/// What KVM counted so far, exits, page faults, interrupts and the like, for
/// the machines of this host (there is one, this test's), and the interrupts
/// of the host itself by their kind.
fn counted() -> Vec<(String, u64)> {
    let Ok(machines) = std::fs::read_dir("/sys/kernel/debug/kvm") else {
        return Vec::new();
    };
    machines
        .flatten()
        .filter_map(|machine| std::fs::read_dir(machine.path()).ok())
        .flat_map(|counters| counters.flatten())
        .filter_map(|counter| {
            let count = std::fs::read_to_string(counter.path()).ok()?;
            let name = counter.file_name().to_string_lossy().into_owned();
            Some((name, count.trim().parse().ok()?))
        })
        .chain(interrupts())
        .collect()
}

fn interrupts() -> Vec<(String, u64)> {
    let table = std::fs::read_to_string("/proc/interrupts").unwrap_or_default();
    let kinds = table.lines().filter_map(|line| line.split_once(':'));
    kinds
        .map(|(kind, rest)| {
            let mut words = rest.split_whitespace().peekable();
            let mut count = 0;
            while let Some(on_one) = words.peek().and_then(|word| word.parse::<u64>().ok()) {
                count += on_one;
                words.next();
            }
            let what: Vec<_> = words.collect();
            (
                format!("host interrupt {} {}", kind.trim(), what.join(" ")),
                count,
            )
        })
        .collect()
}

/// The words of the guest's page (rewind-ci/guest.c).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Mail {
    count: u64,
    errors: u64,
    code: u64,
    monotonic: u64,
    boottime: u64,
    tsc: u64,
    wakes: u64,
    reads: u64,
    readers: [u64; 2],
    writer: u64,
    wiped: u64,
    pairs: u64,
    hung: u64,
}

impl Mail {
    fn of(page: &[u8]) -> Self {
        assert_eq!(word(page, 0), KEY, "the guest's page is not there");
        let word = |at: usize| word(page, at * 8);
        Self {
            count: word(2),
            errors: word(3),
            code: word(4),
            monotonic: word(5),
            boottime: word(6),
            tsc: word(7),
            wakes: word(8),
            reads: word(9),
            readers: [word(10), word(11)],
            writer: word(12),
            wiped: word(14),
            pairs: word(18),
            hung: word(19),
        }
    }

    /// Whether every process of the guest got on since `then`: the timer's
    /// and the disk's interrupts both came.
    fn past(&self, then: &Self) -> bool {
        self.count >= then.count + 2
            && self.wakes >= then.wakes + 2
            && self.reads >= then.reads + 2
            && self.writer > then.writer
            && (self.pairs > then.pairs || processors() == 1)
            && self.readers.iter().zip(then.readers).all(|(a, b)| *a > b)
    }
}

fn processors() -> u8 {
    u8::try_from(rounds("VIRTAX_TRY_CPUS", 1)).unwrap()
}

fn sealed(name: &std::ffi::CStr, fill: impl FnOnce(&std::fs::File)) -> std::fs::File {
    // SAFETY: the kernel borrows a static C string and returns a new fd.
    let fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_ALLOW_SEALING) };
    assert!(fd >= 0, "cannot make a disk");
    // SAFETY: fd is fresh and has exactly one owner.
    let disk = unsafe { std::fs::File::from_raw_fd(fd) };
    fill(&disk);
    let seals = libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK;
    // SAFETY: the descriptor belongs to disk and F_ADD_SEALS takes an int mask.
    assert_eq!(
        unsafe { libc::fcntl(disk.as_raw_fd(), libc::F_ADD_SEALS, seals) },
        0,
        "cannot seal a disk"
    );
    disk
}

/// The machine and what it is built from, for a session and for the machines
/// started from its point.
struct Host {
    machine: Machine,
    fittings: Fittings,
    storage: Storage,
    _disks: [std::fs::File; 3],
}

impl Host {
    fn new(words: &str) -> anyhow::Result<Self> {
        let copied = |from: &str| {
            let from = std::env::var(from).unwrap();
            move |disk: &std::fs::File| {
                let mut from = std::fs::File::open(from).unwrap();
                std::io::copy(&mut from, &mut &*disk).unwrap();
            }
        };
        let root = sealed(c"root", copied("VIRTAX_TRY_ROOT"));
        let work = sealed(c"work", copied("VIRTAX_TRY_WORK"));
        let data = sealed(c"data", |disk| {
            use std::os::unix::fs::FileExt;
            let words: Vec<u8> = (0..DISK / 8)
                .flat_map(|at| ((at * 8) ^ KEY).to_le_bytes())
                .collect();
            disk.write_all_at(&words, 0).unwrap();
        });
        let block = |name: &str| Block {
            name: BlockName::from(name),
            volume: VolumeName::from(name),
        };
        let machine = Machine {
            id: MachineId::from("linux"),
            cpus: processors().into(),
            most: Most {
                cpus: processors().into(),
                memory: Bytes(SIZE),
            },
            memory: Bytes(SIZE),
            blocks: Blocks {
                first: block("root"),
                rest: vec![block("data"), block("work")],
            },
            boot: virtax_machine::Boot {
                by: By::Kernel,
                block: BlockName::from("root"),
            },
            nets: Vec::new(),
        };
        let path = |disk: &std::fs::File| format!("/proc/self/fd/{}", disk.as_raw_fd()).into();
        let fittings = Fittings {
            interrupt_controller: InterruptController::GicV3,
            boot: Boot::Kernel {
                kernel: std::env::var("VIRTAX_TRY_KERNEL")?.into(),
                command_line: format!("console=ttyS0 root=/dev/vda ro init=/init panic=-1{words}"),
                initramfs: None,
            },
            taps: Default::default(),
            memory: None,
            files: [
                (BlockName::from("root"), path(&root)),
                (BlockName::from("data"), path(&data)),
                (BlockName::from("work"), path(&work)),
            ]
            .into(),
            state: None,
            seen: None,
            assets: None,
        };
        let storage = Storage::new(
            std::path::Path::new("/no-storage.sock"),
            tokio::runtime::Handle::current(),
        );
        Ok(Self {
            machine,
            fittings,
            storage,
            _disks: [root, data, work],
        })
    }

    fn setup<'a>(&'a self, memory: &'a Backing, out: serial::Output) -> Setup<'a> {
        Setup {
            machine: &self.machine,
            fittings: &self.fittings,
            memory,
            storage: &self.storage,
            assets: None,
            out,
            endings: tokio::sync::mpsc::unbounded_channel().0,
        }
    }
}

struct Linux {
    control: Control,
    prefix: String,
    region: RegionName,
    session: Session,
    console: Arc<Mutex<Vec<u8>>>,
    host: Host,
    stops: Stops,
}

impl Linux {
    fn layer(&self, n: u32) -> MemoryLayerName {
        MemoryLayerName::try_from(format!("{}-{n}", self.prefix)).unwrap()
    }

    fn boot(words: &str) -> anyhow::Result<Self> {
        let control = Control::open()?;
        let prefix = format!("linux-{}", std::process::id());
        let first = MemoryLayerName::try_from(format!("{prefix}-0"))?;
        let region = control.create(Bytes(SIZE), &[], &first)??.name;
        let name = MemoryName::try_from(prefix.as_str())?;
        control.map(&region, &name, Bytes(0))??;
        let host = Host::new(words)?;
        let (out, mut reader) = serial::output();
        let console = Arc::new(Mutex::new(Vec::new()));
        let heard = console.clone();
        std::thread::spawn(move || {
            while let Some(bytes) = reader.blocking_recv() {
                heard.lock().unwrap().extend(bytes);
            }
        });
        let session = Session::boot(host.setup(&Backing::Module(name), out))?;
        Ok(Self {
            control,
            prefix,
            region,
            session,
            console,
            host,
            stops: Stops::default(),
        })
    }

    fn end(self) -> anyhow::Result<()> {
        let points = u32::try_from(self.session.points.len())?;
        let points: Vec<_> = (0..points).map(|n| self.layer(n)).collect();
        drop(self.session);
        // The region's own layer goes with it.
        self.control.remove(&self.region)??;
        for point in points {
            self.control.forget(&point)??;
        }
        Ok(())
    }

    /// Where the guest says its page is, once it is up.
    fn up(&self) -> u64 {
        let start = Instant::now();
        loop {
            let said = String::from_utf8_lossy(&self.console.lock().unwrap()).into_owned();
            let line = said
                .split_once("its page is at 0x")
                .and_then(|(_, rest)| rest.split_once(['\r', '\n']));
            if let Some((address, _)) = line {
                return u64::from_str_radix(address, 16).unwrap();
            }
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "the guest is not up:\n{said}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The whole of the disk the guest writes, as the guest would read it.
    fn work(vm: &Vm, into: &mut [u8]) {
        let disk = lock(&vm.root).disk("work").unwrap();
        disk.read_all(into).unwrap();
    }

    /// Orders the guest to wipe its disk, and waits until it has.
    fn wiped(&self, at: u64) {
        let guest = &self.session.vm.maker.guest;
        guest.write_obj(1u64, GuestAddress(at + 13 * 8)).unwrap();
        let start = Instant::now();
        while self.mail(at).wiped == 0 {
            if start.elapsed() > Duration::from_secs(5) {
                self.autopsy(at);
                panic!("the guest does not wipe its disk");
            }
            std::thread::sleep(Duration::from_micros(200));
        }
    }

    /// Waits until the guest has written its disk since the point: the file
    /// it was at, or the one after it, is synced by then.
    fn wrote(&self, at: u64, then: &Mail) {
        let start = Instant::now();
        while self.mail(at).writer < then.writer + 2 {
            if start.elapsed() > HANG {
                self.autopsy(at);
                panic!("the guest does not write its disk");
            }
            std::thread::sleep(NAP);
        }
    }

    /// Waits until the guest has seen the connection end that the host let go
    /// of after the point.
    fn hung(&self, at: u64, then: &Mail, round: usize) {
        let start = Instant::now();
        while self.mail(at).hung == then.hung {
            if start.elapsed() > HANG {
                self.autopsy(at);
                panic!("over vsock in round {round}: no connection ends");
            }
            std::thread::sleep(NAP);
        }
    }

    fn mail(&self, at: u64) -> Mail {
        let mut page = [0u8; PAGE as usize];
        self.session
            .vm
            .maker
            .guest
            .read_slice(&mut page, GuestAddress(at))
            .unwrap();
        Mail::of(&page)
    }

    /// Watches the guest until all of it got on from `then`: how long that
    /// took, and what its page then had. One that takes longer than SLOW is
    /// told of, and one that hangs is held as it is and everything known
    /// of it said.
    fn gets_on(&self, at: u64, then: &Mail, round: usize) -> (Duration, Mail) {
        let start = Instant::now();
        let mut last = start;
        let mut watched = Duration::ZERO;
        let mut told = false;
        let mut halfway: Option<(Vec<(String, u64, u64)>, Vec<(String, u64)>)> = None;
        loop {
            let mail = self.mail(at);
            if mail.errors != 0 {
                self.autopsy(at);
                panic!("the guest's check {} failed in round {round}", mail.code);
            }
            if mail.past(then) {
                return (start.elapsed(), mail);
            }
            let now = Instant::now();
            watched += (now - last).min(LOOK);
            last = now;
            if watched > SLOW / 2 && halfway.is_none() {
                halfway = Some((ran(), counted()));
            }
            if watched > SLOW && !told {
                told = true;
                println!("slow in round {round}: {then:?} -> {mail:?}");
                let (had_run, had_counted) = halfway.as_ref().unwrap();
                for (counter, count) in counted() {
                    let before = had_counted.iter().find(|(name, _)| *name == counter);
                    let more = count.wrapping_sub(before.map_or(0, |(_, count)| *count));
                    if more != 0 {
                        println!("slow: {counter} went up by {more} in the last half");
                    }
                }
                for (thread, run, wait) in ran() {
                    let before = had_run.iter().find(|(name, ..)| *name == thread);
                    let (_, had_run, had_waited) = before.unwrap_or(&(String::new(), 0, 0)).clone();
                    if run != had_run || wait != had_waited {
                        let (run, waited) = ((run - had_run) / 1_000, (wait - had_waited) / 1_000);
                        println!(
                            "slow: {thread} ran {run} us and waited {waited} us of the last half"
                        );
                    }
                }
                for (processor, from, long) in self.stops.lock().unwrap().iter() {
                    if *from + *long >= start {
                        let from = from.saturating_duration_since(start);
                        println!(
                            "slow: the host's processor {processor} stood {long:?} from {from:?} on"
                        );
                    }
                }
            }
            if watched > HANG {
                self.autopsy(at);
                panic!("the guest hangs in round {round}: {then:?} -> {mail:?}");
            }
            std::thread::sleep(NAP);
        }
    }

    /// The guest's clocks run on from the point's: never behind it, and no
    /// further ahead than the guest ran.
    fn clocks(&self, then: &Mail, now: &Mail, ran: Duration, round: usize) {
        let khz = self.session.last().unwrap().state.processors[0].tsc_khz;
        let most = ran + PATIENCE;
        for (clock, then, now) in [
            ("CLOCK_MONOTONIC", then.monotonic, now.monotonic),
            ("CLOCK_BOOTTIME", then.boottime, now.boottime),
            (
                "TSC",
                0,
                now.tsc.wrapping_sub(then.tsc) / u64::from(khz) * 1_000_000,
            ),
        ] {
            assert!(
                now >= then && u128::from(now - then) < most.as_nanos(),
                "{clock} went from {then} to {now} in {ran:?} of round {round}"
            );
        }
    }

    fn autopsy(&self, at: u64) {
        let vm = &self.session.vm;
        println!("autopsy: mail {:?}", self.mail(at));
        println!("autopsy: whole {}", vm.pause() == vcpu::Paused::Whole);
        let state = match vm.save() {
            Ok(state) => state,
            Err(error) => {
                println!("autopsy: no state: {error:#}");
                return;
            }
        };
        for (id, cpu) in state.processors.iter().enumerate() {
            println!(
                "autopsy: processor {id} {:x?}",
                kvm_bindings::kvm_regs::read_from_bytes(&cpu.regs)
            );
            println!(
                "autopsy: mp_state {:?} events {:x?}",
                cpu.mp_state, cpu.events
            );
            for (at, name) in [(0x100, "ISR"), (0x200, "IRR")] {
                for word in 0..8 {
                    let at = at + word * 0x10;
                    let bits = u32::from_le_bytes(cpu.lapic[at..at + 4].try_into().unwrap());
                    if bits != 0 {
                        println!("autopsy: {name} word {word} {bits:#x}");
                    }
                }
            }
            println!("autopsy: LVTT {:x?}", &cpu.lapic[0x320..0x324]);
            for msr in cpu
                .msrs
                .iter()
                .filter(|msr| [0x10, 0x6e0].contains(&msr.index) || msr.index >> 8 == 0x4b_564d)
            {
                println!("autopsy: MSR {:#x} {:#x}", msr.index, msr.data);
            }
        }
        for device in &state.devices {
            println!(
                "autopsy: {} {:?} {:?}",
                device.name, device.transport, device.msix
            );
            for queue in device.transport.iter().flat_map(|had| &had.queues) {
                let index = |at: u64| {
                    vm.maker
                        .guest
                        .read_obj::<u16>(GuestAddress(at + 2))
                        .unwrap_or(0)
                };
                if queue.enabled {
                    println!(
                        "autopsy: ring avail {} used {}",
                        index(queue.avail),
                        index(queue.used)
                    );
                }
            }
        }
        println!("autopsy: chips {:x?}", state.chips);
        let console = self.console.lock().unwrap();
        let tail = &console[console.len().saturating_sub(16_384)..];
        println!("autopsy: console\n{}", String::from_utf8_lossy(tail));
    }
}

/// The host's ends of connections to the guest over vsock.
struct Talk {
    connector: Connector,
    /// The guest answers each word sent here with its chain so far.
    asked: Stream,
    /// The answer to what was asked just before the point, not read by then.
    answer: u64,
    /// The guest sends numbers without end here.
    numbers: Stream,
    /// How many bytes of them had been read at the point, and now.
    at_point: usize,
    at: usize,
    /// One opened after the point.
    since: Option<Stream>,
}

impl Talk {
    const PORT: u32 = 5_000;
    const ANSWERS: u64 = 1;
    const NUMBERS: u64 = 2;
    /// So many bytes and more, not whole words, twice over are beyond what the
    /// guest may send with none of them read: it must be told of the room.
    const MANY: usize = 200_003;

    fn chain(chain: u64, word: u64) -> u64 {
        (chain ^ word).wrapping_mul(KEY).wrapping_add(1)
    }

    async fn answers(connector: &Connector) -> anyhow::Result<Stream> {
        let mut stream = connector.connect_when_listening(Self::PORT).await?;
        stream.write_u64_le(Self::ANSWERS).await?;
        Ok(stream)
    }

    async fn ask(stream: &mut Stream, chain: u64, word: u64) -> anyhow::Result<u64> {
        stream.write_u64_le(word).await?;
        let (right, answer) = (Self::chain(chain, word), stream.read_u64_le().await?);
        ensure!(answer == right, "the answer is {answer:#x}, not {right:#x}");
        Ok(answer)
    }

    async fn count(&mut self) -> anyhow::Result<()> {
        let mut bytes = vec![0; Self::MANY];
        self.numbers.read_exact(&mut bytes).await?;
        let mut right = Vec::with_capacity(Self::MANY + 16);
        for number in self.at / 8..=(self.at + Self::MANY) / 8 {
            right.extend_from_slice(&(number as u64 ^ KEY).to_le_bytes());
        }
        let right = &right[self.at % 8..][..Self::MANY];
        if let Some(first) = bytes.iter().zip(right).position(|(is, right)| is != right) {
            let (at, is, right) = (self.at + first, bytes[first], right[first]);
            anyhow::bail!("byte {at} of the numbers is {is:#x}, not {right:#x}");
        }
        self.at += Self::MANY;
        Ok(())
    }

    /// Everything as it is to be at the point, and one more connection, to be
    /// let go of after it.
    async fn begin(connector: Connector) -> anyhow::Result<(Self, Stream)> {
        let mut asked = Self::answers(&connector).await?;
        let mut answer = 0;
        for word in 1..4 {
            answer = Self::ask(&mut asked, answer, word).await?;
        }
        let mut left = Self::answers(&connector).await?;
        Self::ask(&mut left, 0, 1).await?;
        let mut numbers = connector.connect(Self::PORT).await?;
        numbers.write_u64_le(Self::NUMBERS).await?;
        let mut talk = Self {
            connector,
            asked,
            answer,
            numbers,
            at_point: 0,
            at: 0,
            since: None,
        };
        // The guest is answering and sending as the point is taken.
        talk.count().await?;
        talk.count().await?;
        talk.at_point = talk.at;
        talk.asked.write_u64_le(4).await?;
        talk.answer = Self::chain(answer, 4);
        Ok((talk, left))
    }

    /// Reads the answer of the point once more and asks anew: how long after
    /// the machine ran it had answered both.
    async fn again(&mut self, word: u64) -> anyhow::Result<Duration> {
        let start = Instant::now();
        let answer = self.asked.read_u64_le().await?;
        let right = self.answer;
        ensure!(
            answer == right,
            "the point's answer is {answer:#x}, not {right:#x}"
        );
        Self::ask(&mut self.asked, answer, word).await?;
        Ok(start.elapsed())
    }

    /// The rest, which gives the guest much to do of its own and is not timed
    /// with it: the numbers from the point on, the end of the connection that
    /// was opened since, and another one.
    async fn rest(&mut self, word: u64) -> anyhow::Result<()> {
        self.at = self.at_point;
        self.count().await?;
        self.count().await?;
        if let Some(mut since) = self.since.take() {
            let end = since.read_u64_le().await;
            ensure!(
                end.as_ref()
                    .is_err_and(|end| end.kind() == std::io::ErrorKind::ConnectionReset),
                "a connection opened after the point is not reset: {end:?}"
            );
        }
        let mut since = Self::answers(&self.connector).await?;
        Self::ask(&mut since, 0, word).await?;
        self.since = Some(since);
        Ok(())
    }

    /// `again` beside whatever else is done, and given back with what it saw.
    fn beside(mut self, word: u64) -> tokio::task::JoinHandle<(Self, anyhow::Result<Duration>)> {
        tokio::spawn(async move {
            let talked = tokio::time::timeout(HANG, self.again(word)).await;
            let talked = talked.unwrap_or_else(|_| Err(anyhow::anyhow!("no answer")));
            (self, talked)
        })
    }
}

/// Every page of the machine's memory that is not the point's, in the
/// module's view of it and in the vmm's.
fn differing(
    control: &Control,
    region: &RegionName,
    guest: &GuestMemoryMmap,
    point: &[u8],
) -> Vec<String> {
    let part = point
        .len()
        .div_ceil(std::thread::available_parallelism().map_or(1, usize::from))
        .next_multiple_of(PIECE);
    std::thread::scope(|scope| {
        let parts: Vec<_> = point
            .chunks(part)
            .enumerate()
            .map(|(index, right)| {
                scope.spawn(move || {
                    let mut wrong = Vec::new();
                    let mut seen = vec![0u8; PIECE];
                    for (piece, right) in right.chunks(PIECE).enumerate() {
                        let at = index * part + piece * PIECE;
                        read(control, region, at as u64, &mut seen);
                        tell(&mut wrong, "module", at, right, &seen);
                        guest
                            .read_slice(&mut seen, GuestAddress(at as u64))
                            .unwrap();
                        tell(&mut wrong, "vmm", at, right, &seen);
                    }
                    wrong
                })
            })
            .collect();
        parts
            .into_iter()
            .flat_map(|part| part.join().unwrap())
            .collect()
    })
}

fn tell(wrong: &mut Vec<String>, view: &str, at: usize, right: &[u8], seen: &[u8]) {
    if right == seen {
        return;
    }
    let page = PAGE as usize;
    for (index, (right, seen)) in right.chunks(page).zip(seen.chunks(page)).enumerate() {
        let mut bytes = right.iter().zip(seen).enumerate();
        if let Some((first, (old, new))) = bytes.find(|(_, (old, new))| old != new) {
            let more = bytes.filter(|(_, (old, new))| old != new).count();
            wrong.push(format!(
                "{view} page {:#x} byte {first:#x} {old:#x} -> {new:#x} and {more} more",
                at + index * page
            ));
        }
    }
}

/// The next pause of up to 12 ms before a round.
fn pause(random: &mut u64) -> Duration {
    *random = random
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    Duration::from_micros((*random >> 40) % 12_000)
}

fn rounds(name: &str, otherwise: usize) -> usize {
    std::env::var(name).map_or(otherwise, |count| count.parse().unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires x86 KVM, the host module and a Linux guest"]
async fn rewind_linux() -> anyhow::Result<()> {
    let whole = rounds("VIRTAX_TRY_ROUNDS", 2_000);
    let slow = rounds("VIRTAX_TRY_SLOW", 100);
    let plain = rounds("VIRTAX_TRY_PLAIN", 500);
    let wiped = rounds("VIRTAX_TRY_WIPED", 100);
    let mut linux = Linux::boot("")?;
    linux.stops = watch_host();
    let at = linux.up();
    let start = Instant::now();
    let begun =
        |mail: Mail| mail.count >= 50 && mail.writer >= 3 && (mail.pairs >= 3 || processors() == 1);
    while !begun(linux.mail(at)) {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the guest is slow"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    let (mut talk, left) = Talk::begin(linux.session.connector()).await?;
    let own = linux.layer(1);
    let mut disk = vec![0; DISK as usize];
    let mut now_on_disk = disk.clone();
    linux.session.capture_with(own, |vm| {
        Linux::work(vm, &mut disk);
        Ok(())
    })?;
    let mut point = vec![0; SIZE as usize];
    let reference = linux
        .control
        .create(Bytes(SIZE), &[linux.layer(0)], &linux.layer(2))??;
    read(&linux.control, &reference.name, 0, &mut point);
    linux.control.remove(&reference.name)??;
    let then = Mail::of(&point[at as usize..][..PAGE as usize]);
    println!("the point: {then:?}");
    linux.gets_on(at, &then, 0);
    // The host lets go of this one after the point: the guest sees it end now
    // and after every rewind.
    drop(left);
    let (back, talked) = talk.beside(0).await?;
    talk = back;
    talked.context("over vsock after the point")?;
    tokio::time::timeout(HANG, talk.rest(0)).await??;
    linux.hung(at, &then, 0);
    {
        let state = &linux.session.last().unwrap().state;
        assert!(
            !shows_hyper_v(state),
            "the guest can read the Hyper-V clocks"
        );
        for device in &state.devices {
            println!("the point: {} {:?}", device.name, device.transport);
        }
    }
    let mut trace = Trace::armed();
    let baseline = resources();
    let printed = linux.console.lock().unwrap().len();
    let mut lags = Vec::with_capacity(whole);
    let mut in_flight = 0;
    let mut late = Vec::new();
    let mut written = 0;
    let mut random = KEY;
    let begin = Instant::now();
    for round in 1..=whole + wiped + slow + plain {
        let phase = match round {
            _ if round <= whole => "whole",
            _ if round <= whole + wiped => "wiped",
            _ if round <= whole + wiped + slow => "slow",
            _ => "plain",
        };
        let hold = if phase == "slow" { 2_000 } else { 0 };
        super::super::virtio::block::LATE.store(hold, Ordering::Relaxed);
        // From at once to several of the guest's rounds after it.
        std::thread::sleep(pause(&mut random));
        if phase == "wiped" {
            linux.wiped(at);
        }
        // Three compared rounds of four have a write on the disk to drop, and
        // the fourth is met wherever it is.
        let must_write = phase == "wiped" || (phase != "plain" && round % 4 != 0);
        if must_write && phase != "wiped" {
            linux.wrote(at, &then);
        }
        if phase != "plain" {
            Linux::work(&linux.session.vm, &mut now_on_disk);
            let differs = now_on_disk != disk;
            assert!(differs || !must_write, "nothing on the disk to drop");
            written += usize::from(differs);
            if phase == "wiped" {
                let superblock = &now_on_disk[1024..2048];
                assert!(superblock.iter().all(|byte| *byte == 0), "not wiped");
            }
        }
        // The guest sends more as it is taken back.
        tokio::time::timeout(HANG, talk.count())
            .await
            .map_err(anyhow::Error::from)
            .flatten()
            .with_context(|| format!("over vsock before round {round}"))?;
        assert_eq!(linux.mail(at).hung, then.hung + 1, "connections ended");
        let mode = match random >> 63 {
            0 => Mode::Exact,
            _ => Mode::Fresh,
        };
        let (control, region) = (&linux.control, &linux.region);
        let mut lag = 0;
        let times = linux.session.checked(mode, |vm, saved| {
            if phase == "plain" {
                return Ok(());
            }
            // The state first: the ACPI timer runs on while the memory is read.
            let state = vm.save()?;
            let mut wrong = differing(control, region, &vm.maker.guest, &point);
            let count = wrong.len();
            wrong.truncate(16);
            assert!(
                wrong.is_empty(),
                "{count} pages differ in round {round}:\n{}",
                wrong.join("\n")
            );
            lag = compare(&saved.state, state, round).clock;
            Linux::work(vm, &mut now_on_disk);
            let mut sectors = disk.chunks(512).zip(now_on_disk.chunks(512));
            if let Some(first) = sectors.position(|(then, now)| then != now) {
                let more = sectors.filter(|(then, now)| then != now).count();
                panic!("the disk differs in round {round}: sector {first} and {more} more");
            }
            Ok(())
        })?;
        if phase == "slow" && times.pause >= Duration::from_micros(500) {
            in_flight += 1;
        }
        let since = begin.elapsed();
        if let Some(trace) = &mut trace {
            trace.mark(&format!("round {round} runs"));
        }
        let beside = talk.beside(random);
        let (after, now) = linux.gets_on(at, &then, round);
        let (back, talked) = beside.await?;
        talk = back;
        let rest = Instant::now();
        let talked = match talked {
            Ok(answered) => tokio::time::timeout(HANG, talk.rest(random))
                .await
                .map_err(anyhow::Error::from)
                .flatten()
                .map(|()| answered),
            failed => failed,
        };
        let answered = talked.unwrap_or_else(|error| {
            linux.autopsy(at);
            panic!("over vsock in round {round}: {error:#}");
        });
        linux.hung(at, &then, round);
        println!(
            "talk_ns {round} {phase} {} {}",
            answered.as_nanos(),
            rest.elapsed().as_nanos()
        );
        if after > SLOW
            && let Some(trace) = &mut trace
        {
            trace.mark(&format!("round {round} got on"));
            trace.keep(round);
        }
        if after.max(answered) > PATIENCE {
            late.push((round, after, answered));
        }
        linux.clocks(&then, &now, after, round);
        assert!(times.pages > 0, "the guest wrote nothing");
        if phase == "whole" {
            lags.push(lag);
        }
        println!(
            "linux_ns {round} {phase} {} {} {} {} {} {} {} {} {lag} {}",
            u8::from(mode == Mode::Fresh),
            times.pages,
            times.pause.as_nanos(),
            times.memory.as_nanos(),
            times.devices.as_nanos(),
            times.processors.as_nanos(),
            times.resume.as_nanos(),
            after.as_nanos(),
            since.as_nanos(),
        );
    }
    super::super::virtio::block::LATE.store(0, Ordering::Relaxed);
    if lags.len() >= 2 {
        no_trend(lags);
    }
    println!("the disk had been written before {written} rewinds");
    println!("stops of the host's processors: {:?}", {
        let stops = linux.stops.lock().unwrap();
        (stops.len(), stops.iter().map(|(.., long)| *long).max())
    });
    // The same guest left alone, met at the same pace and told of in the same
    // way: what it takes to get on with no rewind before it.
    for window in 0..rounds("VIRTAX_TRY_ALONE", 500) {
        std::thread::sleep(pause(&mut random));
        let from = linux.mail(at);
        let since = begin.elapsed();
        let (after, _) = linux.gets_on(at, &from, 0);
        println!(
            "alone_ns {window} {} {}",
            after.as_nanos(),
            since.as_nanos()
        );
    }
    if let Ok(directory) = std::env::var("VIRTAX_TRY_OUT") {
        std::fs::write(format!("{directory}/point.img"), &disk)?;
        std::fs::write(format!("{directory}/back.img"), &now_on_disk)?;
    }
    drop(talk);
    println!("in flight at the rewind: {in_flight} of {slow}");
    assert!(in_flight * 2 >= slow, "too few rewinds met a request");
    assert_eq!(resources(), baseline, "fd/thread counts");
    let console = linux.console.lock().unwrap();
    println!(
        "console: {printed} bytes at the first rewind, {} at the last",
        console.len()
    );
    assert!(
        console.len() > printed + whole,
        "what the guest printed after the point is not kept"
    );
    let said = String::from_utf8_lossy(&console).into_owned();
    for line in said.lines().filter(|line| {
        ["late", "watch slept", "  /proc/", "hrtimer"]
            .iter()
            .any(|word| line.contains(word))
    }) {
        println!("said {line}");
    }
    let first = String::from_utf8_lossy(&console).into_owned();
    drop(console);
    println!("{}", &first[..first.len().min(20_000)]);
    linux.end()?;
    assert!(late.is_empty(), "late after a rewind: {late:?}");
    Ok(())
}

/// What the machine was at a point, read as it was taken.
struct Taken {
    memory: Vec<u8>,
    disk: Vec<u8>,
    mail: Mail,
}

impl Taken {
    /// Takes the next point of the machine as it runs. Its memory is read
    /// through another region over the same layers, not through the machine.
    fn next(linux: &mut Linux, at: u64, taken: &[Self]) -> anyhow::Result<Self> {
        let number = u32::try_from(taken.len())?;
        let own = linux.layer(number + 1);
        let mut disk = vec![0; DISK as usize];
        linux.session.capture_with(own, |vm| {
            Linux::work(vm, &mut disk);
            Ok(())
        })?;
        let under: Vec<_> = (0..=number).map(|n| linux.layer(n)).collect();
        let reference = linux
            .control
            .create(Bytes(SIZE), &under, &linux.layer(99))??;
        let mut memory = vec![0; SIZE as usize];
        read(&linux.control, &reference.name, 0, &mut memory);
        linux.control.remove(&reference.name)??;
        let mail = Mail::of(&memory[at as usize..][..PAGE as usize]);
        println!("point {number}: {mail:?}");
        Ok(Self { memory, disk, mail })
    }
}

/// One machine goes to any of its points, an earlier or a later one than it
/// came from, and is that point's in every page, sector and register each
/// time. The points after the first are taken after jumps, so the layers of
/// each hold a way back as well as what the guest did.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires x86 KVM, the host module and a Linux guest"]
async fn jumps_between_points() -> anyhow::Result<()> {
    const POINTS: usize = 5;
    /// Jumps between two points taken.
    const APART: usize = 10;
    let jumps = rounds("VIRTAX_TRY_ROUNDS", 2_000);
    let mut linux = Linux::boot("")?;
    linux.stops = watch_host();
    let at = linux.up();
    let start = Instant::now();
    while linux.mail(at).count < 50 || linux.mail(at).writer < 3 {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the guest is slow"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut taken = vec![Taken::next(&mut linux, at, &[])?];
    // The point the guest runs on from.
    let mut from = 0;
    let mut baseline = resources();
    let mut now_on_disk = vec![0; DISK as usize];
    let mut random = KEY;
    let (mut earlier, mut later) = (0, 0);
    let mut late = Vec::new();
    for jump in 1..=jumps {
        std::thread::sleep(pause(&mut random));
        // Three of four have a write on the disk to drop.
        if jump % 4 != 0 {
            linux.wrote(at, &taken[from].mail);
        }
        if taken.len() < POINTS && jump > APART && jump % APART == 1 {
            let point = Taken::next(&mut linux, at, &taken)?;
            for (index, before) in taken.iter().enumerate() {
                assert!(before.memory != point.memory, "the point {index} again");
            }
            assert!(taken[from].disk != point.disk, "the same disk again");
            from = taken.len();
            linux.gets_on(at, &point.mail, jump);
            taken.push(point);
            baseline = resources();
        }
        let to = usize::try_from((random >> 33) % taken.len() as u64)?;
        let mode = match random >> 63 {
            0 => Mode::Exact,
            _ => Mode::Fresh,
        };
        let point = &taken[to];
        let (control, region) = (&linux.control, &linux.region);
        let times = linux.session.checked_to(to, mode, |vm, saved| {
            // The state first: the ACPI timer runs on while the memory is read.
            let state = vm.save()?;
            let mut wrong = differing(control, region, &vm.maker.guest, &point.memory);
            let count = wrong.len();
            wrong.truncate(16);
            assert!(
                wrong.is_empty(),
                "{count} pages differ in jump {jump} from {from} to {to}:\n{}",
                wrong.join("\n")
            );
            compare(&saved.state, state, jump);
            Linux::work(vm, &mut now_on_disk);
            let mut sectors = point.disk.chunks(512).zip(now_on_disk.chunks(512));
            if let Some(first) = sectors.position(|(then, now)| then != now) {
                let more = sectors.filter(|(then, now)| then != now).count();
                panic!(
                    "the disk differs in jump {jump} from {from} to {to}: \
                     sector {first} and {more} more"
                );
            }
            Ok(())
        })?;
        let (after, now) = linux.gets_on(at, &point.mail, jump);
        linux.clocks(&point.mail, &now, after, jump);
        if after > PATIENCE {
            late.push((jump, after));
        }
        assert!(times.pages > 0, "the guest wrote nothing");
        earlier += usize::from(to < from);
        later += usize::from(to > from);
        println!(
            "jump_ns {jump} {from} {to} {} {} {} {} {} {} {}",
            times.pages,
            times.pause.as_nanos(),
            times.memory.as_nanos(),
            times.devices.as_nanos(),
            times.processors.as_nanos(),
            times.resume.as_nanos(),
            after.as_nanos(),
        );
        from = to;
    }
    println!("jumps {jumps}: {earlier} to an earlier point, {later} to a later one");
    assert_eq!(resources(), baseline, "fd/thread counts");
    assert_eq!(taken.len(), POINTS, "too few jumps for every point");
    assert!(earlier * 5 > jumps && later * 5 > jumps, "jumps go one way");
    linux.end()?;
    assert!(late.is_empty(), "late after a jump: {late:?}");
    Ok(())
}

/// Has the guest at `at` of `guest` write `pages` pages and read its disk:
/// how long after `start` it had written, and had read.
fn worked(guest: &GuestMemoryMmap, at: u64, pages: u64, start: Instant) -> [Duration; 2] {
    let word = |index: u64| GuestAddress(at + index * 8);
    guest.write_obj(pages, word(15)).unwrap();
    [16, 17].map(|index| {
        while guest.read_obj::<u64>(word(index)).unwrap() != pages {
            assert!(start.elapsed() < Duration::from_secs(2), "no work is done");
            std::hint::spin_loop();
        }
        start.elapsed()
    })
}

/// The same guest taken to the same point in two ways: put back in place, and
/// a machine started from the point over a new layer, as a whole and with all
/// but its state built beforehand. Every time runs from the call until the
/// guest has written its pages, and then until its disk has answered it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires x86 KVM, the host module and a Linux guest"]
async fn rewinds_against_starts() -> anyhow::Result<()> {
    let count = rounds("VIRTAX_TRY_ROUNDS", 300);
    let mut linux = Linux::boot(" bench")?;
    let at = linux.up();
    // The guest has all its pages before the point, so that no way back is
    // timed with the guest still asking its kernel for memory.
    for pages in [8_192, 1] {
        worked(&linux.session.vm.maker.guest, at, pages, Instant::now());
    }
    let own = linux.layer(1);
    linux.session.capture(own)?;
    let mut next = 2;
    for part in 0..count.div_ceil(50) {
        for pages in [16u64, 512, 8_192] {
            // With the pages the guest writes each time kept, which are
            // learned anew in every part, and with every page given back.
            for (side, kept) in [
                ("rewind", kept::Kept::of(SIZE)),
                ("dropping", kept::Kept::at_most(0)),
            ] {
                linux.session.kept = kept;
                worked(&linux.session.vm.maker.guest, at, 1, Instant::now());
                for round in 0..50 {
                    let start = Instant::now();
                    let times = linux.session.rewind()?;
                    let total = start.elapsed();
                    let [wrote, read] = worked(&linux.session.vm.maker.guest, at, pages, start);
                    // The first drops what the round before this part wrote.
                    if round > 0 {
                        println!(
                            "rate_ns {side} {pages} {part} {} {} {} {} {} {} {} {} 0 {} {}",
                            total.as_nanos(),
                            wrote.as_nanos(),
                            read.as_nanos(),
                            times.pause.as_nanos(),
                            times.memory.as_nanos(),
                            times.devices.as_nanos(),
                            times.processors.as_nanos(),
                            times.resume.as_nanos(),
                            times.pages,
                            times.copied,
                        );
                    }
                }
            }
            // Held, the session's machine takes no processor from the others.
            assert!(linux.session.vm.pause() == vcpu::Paused::Whole);
            for round in 0..50 {
                next += 1;
                let (side, built) = [("start", false), ("prepared", true)][round % 2];
                let own = linux.layer(next);
                let name = MemoryName::try_from(own.to_string().as_str())?;
                let state = &linux.session.last().unwrap().state;
                let begun = Instant::now();
                let region = linux
                    .control
                    .create(Bytes(SIZE), &[linux.layer(0)], &own)??
                    .name;
                linux.control.map(&region, &name, Bytes(0))??;
                let backing = Backing::Module(name);
                let (out, _reader) = serial::output();
                let setup = linux.host.setup(&backing, out);
                let (start, vm) = if built {
                    let prepared = Vm::prepare(setup, Shape::of_state(state)?)?;
                    let start = Instant::now();
                    let vm = prepared
                        .restore(state, false)
                        .map_err(|error| match error {
                            super::super::NotRestored::Failed(error) => error,
                            super::super::NotRestored::NotAsBuilt(_) => {
                                anyhow::anyhow!("not as built")
                            }
                        })?;
                    (start, vm)
                } else {
                    (
                        begun,
                        Vm::start(setup, super::super::Beginning::Carry(state))?,
                    )
                };
                let total = start.elapsed();
                let [wrote, read] = worked(&vm.maker.guest, at, pages, start);
                let ending = Instant::now();
                drop(vm);
                linux.control.remove(&region)??;
                println!(
                    "rate_ns {side} {pages} {part} {} {} {} 0 0 0 0 0 {} 0 0",
                    total.as_nanos(),
                    wrote.as_nanos(),
                    read.as_nanos(),
                    ending.elapsed().as_nanos(),
                );
            }
            linux.session.rewind()?;
        }
    }
    linux.end()
}
