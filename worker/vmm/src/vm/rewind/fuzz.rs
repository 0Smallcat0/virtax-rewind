//! Runs one input after another in a guest that waits for them, and brings it
//! back between them in one of three ways: by a rewind in place, by another
//! machine started from the same point, or not at all.
//!
//! The guest and the host share a few pages: the host writes the input and
//! the number of its turn, the guest answers with a report and the counters
//! the compiler put on the edges of the target, and rings a doorbell. The
//! doorbell is a port KVM turns into an event itself, so that neither the
//! guest nor this side goes through the VMM's processor thread for it.
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};
use kvm_ioctls::{IoEventAddress, NoDatamatch};
use virtax_host_module::{Control, MemoryLayerName, MemoryName, PAGE, RegionName};
use virtax_machine::{
    Block, BlockName, Blocks, By, Bytes, HostFile, Machine, MachineId, Most, VolumeName,
};
use vm_memory::{Bytes as _, GuestAddress};
use vmm_sys_util::eventfd::{EFD_NONBLOCK, EventFd};

use super::{Mode, Session, Times};
use crate::fitting::{Boot, Fittings, InterruptController};
use crate::storage::Storage;
use crate::vm::kept::Kept;
use crate::vm::{Backing, Beginning, Setup, Vm, serial, vcpu};

const MAGIC: u64 = 0x317a_7a75_6678_7600;
const DOORBELL: u64 = 0x5f0;
/// Where the input starts in the page of the order: after the turn, the
/// length and room for more.
const INPUT: u64 = 64;
const WORDS: usize = 64;
const DEPTH: usize = 16;
/// Where the report says how many pages of the target's data were written, in
/// words of 8 bytes.
const WROTE: usize = 8 + DEPTH + WORDS / 8;
/// How long to look for the doorbell without sleeping. A thread that sleeps
/// wakes late, and most inputs are done sooner than this.
const AWAKE: Duration = Duration::from_millis(5);
/// A started machine is given so many times the patience: it takes a fault on
/// every page it touches, and slow is not hung.
const STARTED: u32 = 5;
/// A guest without an operating system boots in milliseconds, Linux in seconds.
const READY_WITHIN: Duration = Duration::from_secs(60);

/// Where a guest puts its `mail`, whatever it is.
const MAIL: u64 = 2 << 20;

/// What is booted. The guest's side is `rewind-ci/fuzz/kit.c` for a target
/// that runs without an operating system, and `rewind-ci/fuzz/linux/fuzz.c`
/// for one inside the Linux kernel.
pub struct Guest {
    pub kernel: HostFile,
    pub command_line: String,
    /// The bytes of its memory.
    pub memory: u64,
    /// Whether an input leaves the same memory behind every time it is run.
    /// Not so with an operating system, which keeps the time.
    pub exact: bool,
}

/// How the guest comes back to the point before an input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// The same machine, rewound in place.
    Rewind,
    /// The same machine, rewound in place only once an input has written to
    /// the target's data: the guest looks at the dirty bits of its own page
    /// table after each input, and wipes the stack the input used.
    Lazy,
    /// Another machine started from the point over the shared memory, as
    /// virtax starts one, in this process. The process, its orders and its
    /// disks are left out, so it costs less than virtax's own way. To take it
    /// down again is virtax's code too, which waits 5 ms for its processor.
    Start,
    /// Not at all: the guest goes on with whatever the last input left.
    Keep,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Crash {
    /// The processor's exception, or 256 when the target gave up itself.
    pub vector: u64,
    pub error: u64,
    pub rip: u64,
    /// The address a page fault was at.
    pub address: u64,
    /// The return addresses of the callers, innermost first.
    pub trace: Vec<u64>,
    pub words: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    Done,
    Crash(Crash),
    /// The doorbell did not ring in time.
    Hang,
}

/// What one input took, in parts that follow each other: to bring the guest
/// back with the input in its place, to run it until the doorbell, to read the
/// answer and the counters, and to clear a started machine away.
#[derive(Debug, Default)]
pub struct Took {
    pub back: Duration,
    pub run: Duration,
    pub read: Duration,
    pub clear: Duration,
    /// The parts of a rewind and the pages it gave back.
    pub rewind: Option<Times>,
}

#[derive(Debug, Clone, Copy)]
struct Mail {
    order: u64,
    most: u64,
    report: u64,
    counters: u64,
    counters_size: u64,
    places: u64,
    places_size: u64,
    watched: u64,
    watched_size: u64,
}

impl Mail {
    fn read(vm: &Vm, memory: u64) -> anyhow::Result<Option<Self>> {
        let guest = &vm.maker.guest;
        if guest.load::<u64>(GuestAddress(MAIL), Ordering::Acquire)? != MAGIC {
            return Ok(None);
        }
        let mut words = [0u64; 9];
        for (at, word) in (1u64..).zip(&mut words) {
            *word = guest.read_obj(GuestAddress(MAIL + at * 8))?;
        }
        let [
            order,
            most,
            report,
            counters,
            counters_size,
            places,
            places_size,
            watched,
            watched_size,
        ] = words;
        for (at, size) in [
            (order, INPUT + most),
            (report, (WROTE as u64 + 1) * 8),
            (counters, counters_size),
            (places, places_size),
            (watched, watched_size),
        ] {
            ensure!(
                at.checked_add(size).is_some_and(|end| end <= memory),
                "the guest names memory it does not have"
            );
        }
        Ok(Some(Self {
            order,
            most,
            report,
            counters,
            counters_size,
            places,
            places_size,
            watched,
            watched_size,
        }))
    }
}

/// The names in the host module of what one run of this process makes.
struct Names(String);

impl Names {
    fn layer(&self, which: &str) -> anyhow::Result<MemoryLayerName> {
        Ok(MemoryLayerName::try_from(format!("{}-{which}", self.0))?)
    }

    fn memory(&self, which: &str) -> anyhow::Result<MemoryName> {
        Ok(MemoryName::try_from(format!("{}-{which}", self.0))?)
    }
}

/// All a machine is made of but its memory.
struct Parts {
    machine: Machine,
    fittings: Fittings,
    storage: Storage,
    _disk: OwnedFd,
}

impl Parts {
    fn new(guest: &Guest, runtime: tokio::runtime::Handle) -> anyhow::Result<Self> {
        let disk = sealed_disk()?;
        let boot = BlockName::from("boot");
        let machine = Machine {
            id: MachineId::from("fuzz"),
            cpus: 1,
            most: Most {
                cpus: 1,
                memory: Bytes(guest.memory),
            },
            memory: Bytes(guest.memory),
            blocks: Blocks {
                first: Block {
                    name: boot.clone(),
                    volume: VolumeName::from("fuzz"),
                },
                rest: Vec::new(),
            },
            boot: virtax_machine::Boot {
                by: By::Kernel,
                block: boot.clone(),
            },
            nets: Vec::new(),
        };
        let fittings = Fittings {
            interrupt_controller: InterruptController::GicV3,
            boot: Boot::Kernel {
                kernel: guest.kernel.clone(),
                command_line: guest.command_line.clone(),
                initramfs: None,
            },
            taps: Default::default(),
            memory: None,
            files: [(boot, format!("/proc/self/fd/{}", disk.as_raw_fd()).into())].into(),
            state: None,
            seen: None,
            assets: None,
        };
        Ok(Self {
            machine,
            fittings,
            storage: Storage::new(std::path::Path::new("/no-storage.sock"), runtime),
            _disk: disk,
        })
    }

    fn setup<'a>(&'a self, memory: &'a Backing, out: serial::Output) -> Setup<'a> {
        let (endings, _) = tokio::sync::mpsc::unbounded_channel();
        Setup {
            machine: &self.machine,
            fittings: &self.fittings,
            memory,
            storage: &self.storage,
            assets: None,
            out,
            endings,
        }
    }
}

/// What the guest wrote to its serial port.
fn said(runtime: &tokio::runtime::Handle, written: &mut serial::Written) -> String {
    let mut all = Vec::new();
    let soon = Duration::from_millis(100);
    while let Ok(Some(bytes)) =
        runtime.block_on(async { tokio::time::timeout(soon, written.recv()).await })
    {
        all.extend(bytes);
    }
    String::from_utf8_lossy(&all).into_owned()
}

/// Every machine has a boot disk. The guest never looks at this one, and a
/// rewind takes only a disk nothing can write to.
fn sealed_disk() -> anyhow::Result<OwnedFd> {
    let flags = libc::MFD_ALLOW_SEALING | libc::MFD_CLOEXEC;
    // SAFETY: the name is a static C string and the call returns a new descriptor.
    let fd = unsafe { libc::memfd_create(c"fuzz".as_ptr(), flags) };
    ensure!(fd >= 0, "cannot make the boot disk");
    // SAFETY: the descriptor is fresh and nothing else owns it.
    let disk = unsafe { std::fs::File::from_raw_fd(fd) };
    disk.set_len(16 << 20)?;
    let seals = libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK;
    // SAFETY: the descriptor is open and F_ADD_SEALS takes a mask.
    let sealed = unsafe { libc::fcntl(disk.as_raw_fd(), libc::F_ADD_SEALS, seals) };
    ensure!(sealed == 0, "cannot seal the boot disk");
    Ok(disk.into())
}

/// A region of the host module, which goes when this does: the module itself
/// would keep it after the process.
struct Laid {
    control: Arc<Control>,
    name: RegionName,
    /// The layer that stays when the region goes, because it was frozen.
    under: Option<MemoryLayerName>,
    gone: bool,
}

impl Laid {
    fn new(control: &Arc<Control>, name: RegionName, under: Option<MemoryLayerName>) -> Self {
        Self {
            control: control.clone(),
            name,
            under,
            gone: false,
        }
    }

    fn remove(mut self) -> anyhow::Result<()> {
        self.take_away()
    }

    fn take_away(&mut self) -> anyhow::Result<()> {
        if std::mem::replace(&mut self.gone, true) {
            return Ok(());
        }
        self.control.remove(&self.name)??;
        if let Some(under) = &self.under {
            self.control.forget(under)??;
        }
        Ok(())
    }
}

impl Drop for Laid {
    fn drop(&mut self) {
        if let Err(error) = self.take_away() {
            tracing::warn!(%error, "a region stays in the host module");
        }
    }
}

/// A machine started from the point, and what it stands on, which goes after it.
struct Started {
    vm: Vm,
    region: Laid,
}

/// How an input went in the two guests of `Rig::differ`.
pub struct Compared {
    /// Whether the guest took it without having been brought back for it.
    pub kept: bool,
    pub difference: Option<String>,
}

/// A guest at its point, and the means to run inputs from there.
pub struct Rig {
    // The machine goes before what it stands on.
    session: Session,
    guest: Guest,
    parts: Parts,
    control: Arc<Control>,
    names: Names,
    region: Laid,
    bell: EventFd,
    mail: Mail,
    /// The turn the guest was at when the point was taken, and is at now.
    point: u64,
    turn: u64,
    started: u64,
    /// Whether the guest can take another input without coming back first.
    waits: bool,
    /// Whether the target's data is still as it was at the point.
    clean: bool,
    /// The length of the last input, which lies in the guest's page.
    length: usize,
    patience: Duration,
    coverage: Vec<u8>,
}

impl Rig {
    /// Boots `guest` and takes the point once the guest waits for its first
    /// input after those of `before`, which it runs one after the other: a
    /// point behind a handshake or a header is one with inputs before it.
    /// `gather`: see [`Kept::varied`].
    pub fn new(
        guest: Guest,
        gather: u32,
        before: &[Vec<u8>],
        patience: Duration,
        runtime: tokio::runtime::Handle,
    ) -> anyhow::Result<Self> {
        let parts = Parts::new(&guest, runtime.clone())?;
        let names = Names(format!("fuzz-{}", std::process::id()));
        let control = Arc::new(Control::open()?);
        let (base, memory) = (names.layer("base")?, names.memory("base")?);
        let region = control.create(Bytes(guest.memory), &[], &base)??;
        let region = Laid::new(&control, region.name, Some(base));
        control.map(&region.name, &memory, Bytes(0))??;
        let (out, mut written) = serial::output();
        let mut session = Session::boot(parts.setup(&Backing::Module(memory), out))?;
        session.kept = Kept::of(guest.memory).varied(gather);
        let bell = EventFd::new(EFD_NONBLOCK)?;
        listen(&session.vm, &bell)?;
        let began = Instant::now();
        let mail = loop {
            if let Some(mail) = Mail::read(&session.vm, guest.memory)? {
                break mail;
            }
            if began.elapsed() >= READY_WITHIN {
                bail!("the guest is not ready: {}", said(&runtime, &mut written));
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        let mut rig = Self {
            session,
            guest,
            parts,
            control,
            region,
            bell,
            mail,
            point: 0,
            turn: 0,
            started: 0,
            waits: true,
            clean: true,
            length: 0,
            patience,
            coverage: vec![0; usize::try_from(mail.counters_size)?],
            names,
        };
        for input in before {
            let (ended, _) = rig.keep(input)?;
            ensure!(
                ended == Ended::Done,
                "an input before the point ended the guest: {ended:?}"
            );
        }
        clear_counters(&rig.session.vm, &rig.mail)?;
        rig.place(&[])?;
        rig.session.capture(rig.names.layer("point")?)?;
        rig.point = rig.turn;
        rig.clean = true;
        Ok(rig)
    }

    /// The most bytes an input can have.
    pub fn most(&self) -> usize {
        usize::try_from(self.mail.most).unwrap_or(usize::MAX)
    }

    /// How often the last input took each edge of the target, modulo 256.
    pub fn coverage(&self) -> &[u8] {
        &self.coverage
    }

    /// The address in the target of each counter.
    pub fn places(&self) -> anyhow::Result<Vec<u64>> {
        let mut bytes = vec![0; usize::try_from(self.mail.places_size)?];
        let guest = &self.session.vm.maker.guest;
        guest.read_slice(&mut bytes, GuestAddress(self.mail.places))?;
        // Each place is its address and a word of flags.
        Ok(bytes
            .as_chunks::<16>()
            .0
            .iter()
            .filter_map(|place| place.first_chunk().copied().map(u64::from_le_bytes))
            .collect())
    }

    pub fn run(&mut self, way: Way, input: &[u8]) -> anyhow::Result<(Ended, Took)> {
        match way {
            Way::Rewind => self.rewind(input),
            Way::Lazy if self.waits && self.clean => self.keep(input),
            Way::Lazy => self.rewind(input),
            Way::Start => self.start(input),
            Way::Keep => {
                let first = match self.waits {
                    true => None,
                    false => Some(self.restart()?),
                };
                let (ended, mut took) = self.keep(input)?;
                if let Some((back, times)) = first {
                    took.back += back;
                    took.rewind = Some(times);
                }
                Ok((ended, took))
            }
        }
    }

    /// The next input meets the guest as it is at the point, with [`Way::Keep`]
    /// too.
    pub fn begin_again(&mut self) {
        self.waits = false;
    }

    /// Brings the guest back to the point without an input.
    fn restart(&mut self) -> anyhow::Result<(Duration, Times)> {
        let began = Instant::now();
        let bell = &self.bell;
        let times = self.session.checked(Mode::Exact, |_, _| silence(bell))?;
        self.turn = self.point;
        self.length = 0;
        self.waits = true;
        self.clean = true;
        Ok((began.elapsed(), times))
    }

    fn rewind(&mut self, input: &[u8]) -> anyhow::Result<(Ended, Took)> {
        self.waits = false;
        let (mail, turn) = (self.mail, self.point + 1);
        let began = Instant::now();
        let bell = &self.bell;
        let times = self.session.checked(Mode::Exact, |vm, _| {
            silence(bell)?;
            place(vm, &mail, input)?;
            hand_over(vm, &mail, turn)
        })?;
        let back = began.elapsed();
        let rang = self.listen_for(self.patience)?;
        let run = began.elapsed().saturating_sub(back);
        self.turn = turn;
        self.length = input.len();
        self.clean = true;
        let ended = self.hear(rang)?;
        let took = Took {
            back,
            run,
            read: began.elapsed().saturating_sub(back + run),
            clear: Duration::ZERO,
            rewind: Some(times),
        };
        Ok((ended, took))
    }

    fn keep(&mut self, input: &[u8]) -> anyhow::Result<(Ended, Took)> {
        let (mail, turn) = (self.mail, self.turn + 1);
        let began = Instant::now();
        clear_counters(&self.session.vm, &mail)?;
        self.place(input)?;
        let back = began.elapsed();
        hand_over(&self.session.vm, &mail, turn)?;
        let rang = self.listen_for(self.patience)?;
        let run = began.elapsed().saturating_sub(back);
        self.turn = turn;
        let ended = self.hear(rang)?;
        let took = Took {
            back,
            run,
            read: began.elapsed().saturating_sub(back + run),
            ..Took::default()
        };
        Ok((ended, took))
    }

    /// Puts `input` where the last one was, with nothing of that left.
    fn place(&mut self, input: &[u8]) -> anyhow::Result<()> {
        let vm = &self.session.vm;
        if let Some(rest) = self.length.checked_sub(input.len()) {
            let at = self.mail.order + INPUT + input.len() as u64;
            vm.maker
                .guest
                .write_slice(&vec![0; rest], GuestAddress(at))?;
        }
        place(vm, &self.mail, input)?;
        self.length = input.len();
        Ok(())
    }

    /// What the guest says of the input it ran, and of the state it is in.
    fn hear(&mut self, rang: bool) -> anyhow::Result<Ended> {
        let vm = &self.session.vm;
        let ended = answer(vm, &self.mail, rang, self.turn, &mut self.coverage)?;
        self.waits = ended == Ended::Done;
        let wrote = GuestAddress(self.mail.report + WROTE as u64 * 8);
        self.clean &= vm.maker.guest.read_obj::<u64>(wrote)? == 0;
        Ok(ended)
    }

    fn start(&mut self, input: &[u8]) -> anyhow::Result<(Ended, Took)> {
        self.hold()?;
        let began = Instant::now();
        let started = self.begin(input)?;
        let back = began.elapsed();
        let rang = self.listen_for(STARTED * self.patience)?;
        let run = began.elapsed().saturating_sub(back);
        let turn = self.point + 1;
        let ended = answer(&started.vm, &self.mail, rang, turn, &mut self.coverage)?;
        let read = began.elapsed().saturating_sub(back + run);
        let began = Instant::now();
        started.clear()?;
        let took = Took {
            back,
            run,
            read,
            clear: began.elapsed(),
            rewind: None,
        };
        Ok((ended, took))
    }

    /// Holds the machine of the point still: it waits in a loop, and must not
    /// take the processor from a machine started beside it.
    fn hold(&mut self) -> anyhow::Result<()> {
        self.waits = false;
        let vm = &self.session.vm;
        if !*vm.paused.borrow() {
            ensure!(
                vm.pause() == vcpu::Paused::Whole,
                "the machine of the point ended"
            );
        }
        Ok(())
    }

    /// Another machine from the point, let run with `input` placed.
    fn begin(&mut self, input: &[u8]) -> anyhow::Result<Started> {
        let point = self.session.last().context("no point")?;
        self.started += 1;
        let which = format!("s{}", self.started);
        let (own, memory) = (self.names.layer(&which)?, self.names.memory(&which)?);
        let base = self.names.layer("base")?;
        let region = self
            .control
            .create(Bytes(self.guest.memory), &[base], &own)??;
        let region = Laid::new(&self.control, region.name, None);
        self.control.map(&region.name, &memory, Bytes(0))??;
        let (out, _) = serial::output();
        let vm = Vm::start_paused(
            self.parts.setup(&Backing::Module(memory), out),
            Beginning::Carry(&point.state),
        )?;
        listen(&vm, &self.bell)?;
        place(&vm, &self.mail, input)?;
        hand_over(&vm, &self.mail, self.point + 1)?;
        silence(&self.bell)?;
        go_on(&vm)?;
        Ok(Started { vm, region })
    }

    /// Whether the doorbell rang within `patience`.
    fn listen_for(&self, patience: Duration) -> anyhow::Result<bool> {
        let began = Instant::now();
        while began.elapsed() < AWAKE {
            match self.bell.read() {
                Ok(_) => return Ok(true),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::hint::spin_loop();
                }
                Err(error) => return Err(error).context("cannot read the doorbell"),
            }
        }
        let until = began + patience;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let mut event = libc::pollfd {
                fd: self.bell.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let wait = i32::try_from(left.as_millis())?;
            // SAFETY: the pointer is to one pollfd, which lives through the call.
            match unsafe { libc::poll(&raw mut event, 1, wait) } {
                0 => return Ok(false),
                1 => {
                    self.bell.read()?;
                    return Ok(true);
                }
                _ => {
                    let error = std::io::Error::last_os_error();
                    if error.kind() != std::io::ErrorKind::Interrupted {
                        return Err(error).context("cannot wait for the doorbell");
                    }
                }
            }
        }
    }

    /// Runs `input` in `way` and in a machine started from the point, and says
    /// how the two differ, if they do: in how they ended, in a counter, or in
    /// any byte of memory but the two pages where virtax tells a started
    /// machine who it is now. When the guest was not rewound for the input,
    /// only the target's data is compared: the number of its turn and the
    /// marks in its page table are not those of the point.
    /// Two started machines are compared in their answers and counters only:
    /// the first is gone when the second runs. Both have the same patience, so
    /// that an input which hangs in one of them only is a difference.
    pub fn differ(&mut self, way: Way, input: &[u8]) -> anyhow::Result<Compared> {
        let patience = self.patience;
        if way != Way::Start {
            self.patience = STARTED * patience;
        }
        let ran = self.run(way, input);
        self.patience = patience;
        let (rewound, took) = ran?;
        let waits = self.waits;
        let compared = |difference| Compared {
            kept: way == Way::Lazy && took.rewind.is_none(),
            difference,
        };
        let counters = self.coverage.clone();
        let mut here = vec![0; usize::try_from(self.guest.memory)?];
        let guest = &self.session.vm.maker.guest;
        guest.read_slice(&mut here, GuestAddress(0))?;

        self.hold()?;
        let other = self.begin(input)?;
        let rang = self.listen_for(STARTED * self.patience)?;
        let turn = self.point + 1;
        let started = answer(&other.vm, &self.mail, rang, turn, &mut self.coverage)?;
        let mut there = vec![0; here.len()];
        let guest = &other.vm.maker.guest;
        guest.read_slice(&mut there, GuestAddress(0))?;
        other.clear()?;
        if way == Way::Lazy && waits {
            // It goes on, or no input after the first would be run without a rewind.
            go_on(&self.session.vm)?;
            self.waits = true;
        }

        if rewound != started {
            return Ok(compared(Some(format!("{rewound:?} and {started:?}"))));
        }
        if rewound == Ended::Hang {
            // How far it got is the clock's doing.
            return Ok(compared(None));
        }
        if let Some(at) = first_difference(&counters, &self.coverage) {
            let place = self.places()?.get(at).copied().unwrap_or(0);
            let edge = format!("counter {at}, of the edge at {place:#x}");
            return Ok(compared(Some(edge)));
        }
        if !self.guest.exact || way == Way::Start {
            return Ok(compared(None));
        }
        let page = usize::try_from(PAGE)?;
        let told = [super::arch::COMEBACK, super::arch::GENERATION].map(|at| at / PAGE);
        let watched = self.mail.watched..self.mail.watched + self.mail.watched_size;
        for (number, (a, b)) in here.chunks(page).zip(there.chunks(page)).enumerate() {
            let looked_at = match took.rewind {
                Some(_) => !told.contains(&(number as u64)),
                None => watched.contains(&(number as u64 * PAGE)),
            };
            if looked_at && let Some(at) = first_difference(a, b) {
                let byte = format!("memory at {:#x}", number * page + at);
                return Ok(compared(Some(byte)));
            }
        }
        Ok(compared(None))
    }

    /// Takes the machine and its memory away.
    pub fn close(self) -> anyhow::Result<()> {
        let Self {
            session, region, ..
        } = self;
        drop(session);
        region.remove()
    }
}

impl Started {
    fn clear(self) -> anyhow::Result<()> {
        drop(self.vm);
        // Its own layer, which nothing shares, goes with the region.
        self.region.remove()
    }
}

/// Lets a machine that is held still run.
fn go_on(vm: &Vm) -> anyhow::Result<()> {
    if let Err(lost) = vm.resume() {
        bail!("the machine lost {lost:?}");
    }
    Ok(())
}

/// Forgets a ring that came too late for its input. Only while no guest runs.
fn silence(bell: &EventFd) -> anyhow::Result<()> {
    match bell.read() {
        Err(error) if error.kind() != std::io::ErrorKind::WouldBlock => {
            Err(error).context("cannot read the doorbell")
        }
        _ => Ok(()),
    }
}

fn first_difference(a: &[u8], b: &[u8]) -> Option<usize> {
    if a == b {
        return None;
    }
    a.iter().zip(b).position(|(a, b)| a != b)
}

/// The doorbell of `vm` rings `bell`.
fn listen(vm: &Vm, bell: &EventFd) -> anyhow::Result<()> {
    vm.vm
        .register_ioevent(bell, &IoEventAddress::Pio(DOORBELL), NoDatamatch)
        .context("KVM takes no doorbell")
}

fn place(vm: &Vm, mail: &Mail, input: &[u8]) -> anyhow::Result<()> {
    ensure!(
        input.len() as u64 <= mail.most,
        "the input does not fit its page"
    );
    let guest = &vm.maker.guest;
    guest.write_slice(input, GuestAddress(mail.order + INPUT))?;
    guest.write_obj(input.len() as u64, GuestAddress(mail.order + 8))?;
    Ok(())
}

/// The guest goes on when it sees a new turn, so it is written last.
fn hand_over(vm: &Vm, mail: &Mail, turn: u64) -> anyhow::Result<()> {
    let guest = &vm.maker.guest;
    guest.store(turn, GuestAddress(mail.order), Ordering::Release)?;
    Ok(())
}

fn clear_counters(vm: &Vm, mail: &Mail) -> anyhow::Result<()> {
    let zeros = vec![0; usize::try_from(mail.counters_size)?];
    let guest = &vm.maker.guest;
    guest.write_slice(&zeros, GuestAddress(mail.counters))?;
    Ok(())
}

fn answer(
    vm: &Vm,
    mail: &Mail,
    rang: bool,
    turn: u64,
    coverage: &mut [u8],
) -> anyhow::Result<Ended> {
    let guest = &vm.maker.guest;
    guest.read_slice(coverage, GuestAddress(mail.counters))?;
    if !rang {
        return Ok(Ended::Hang);
    }
    let word = |at: usize| guest.read_obj::<u64>(GuestAddress(mail.report + at as u64 * 8));
    match word(0)? {
        1 => {
            ensure!(word(6)? == turn, "the guest answered another turn");
            Ok(Ended::Done)
        }
        2 => {
            let depth = usize::try_from(word(7)?)?.min(DEPTH);
            let mut words = [0; WORDS];
            guest.read_slice(
                &mut words,
                GuestAddress(mail.report + (8 + DEPTH) as u64 * 8),
            )?;
            let said = words.split(|byte| *byte == 0).next().unwrap_or_default();
            Ok(Ended::Crash(Crash {
                vector: word(1)?,
                error: word(2)?,
                rip: word(3)?,
                address: word(5)?,
                trace: (8..8 + depth).map(word).collect::<Result<_, _>>()?,
                words: String::from_utf8_lossy(said).into_owned(),
            }))
        }
        other => {
            // What it says and what it was told, now and when it had time to
            // say more: a ring that was not its own is told from one that was.
            let look = || {
                let said = (0..8).map(word).collect::<Result<Vec<_>, _>>()?;
                let told = guest.read_obj::<u64>(GuestAddress(mail.order))?;
                anyhow::Ok(format!("{said:x?} of {told}"))
            };
            let now = look()?;
            std::thread::sleep(Duration::from_secs(1));
            bail!(
                "the doorbell rang with the status {other} in turn {turn}: {now}, a second later {}",
                look()?
            )
        }
    }
}
