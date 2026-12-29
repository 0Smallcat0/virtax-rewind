use std::os::fd::{AsRawFd, FromRawFd};

use virtax_host_module::{PAGE, Pages};
use virtax_machine::{Block, BlockName, Blocks, By, Bytes, Machine, MachineId, Most, VolumeName};
use vm_memory::{Bytes as _, GuestAddress};
use zerocopy::{FromBytes, IntoBytes};

use super::*;
use crate::fitting::{Fittings, InterruptController};
use crate::storage::Storage;

const SIZE: u64 = 4 << 20;
const MAIL: u64 = 2 << 20;

pub(super) fn read(control: &Control, region: &RegionName, from: u64, bytes: &mut [u8]) {
    bytes.fill(0);
    let pages = Pages {
        from: Bytes(from),
        size: Bytes(bytes.len() as u64),
    };
    control.read(region, pages, bytes).unwrap().unwrap();
}

pub(super) fn word(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

fn wait(session: &Session, ready: bool) -> u64 {
    let mut data = [0u8; PAGE as usize];
    let start = Instant::now();
    loop {
        read(
            &session.source.control,
            &session.source.region,
            MAIL,
            &mut data,
        );
        if ready && word(&data, 0) == 1 {
            return 0;
        }
        if !ready && word(&data, 16) >= 10 {
            assert_eq!(lock(&session.vm.serial).save().scratch, 0x5a);
            assert_eq!(lock(&session.vm.root).address(), 0x80000800);
            assert_eq!(lock(&session.vm.clock).index(), 0x0b);
            assert_eq!(word(&data, 8), 1, "duplicate NMI");
            assert_eq!(word(&data, 24), 0, "CPU observed a stale counter");
            assert_eq!(word(&data, 40), 0, "TSC ran backwards");
            assert_eq!(word(&data, 48), 1, "a translation from after the point");
            assert_eq!(word(&data, 56), 2, "the guest mapped no other page");
            return word(&data, 32);
        }
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "guest stalled, ready={ready}"
        );
        std::thread::yield_now();
    }
}

pub(super) fn resources() -> (usize, usize) {
    let count = |path: &str| std::fs::read_dir(path).unwrap().count();
    (count("/proc/self/fd"), count("/proc/self/task"))
}

/// KVM works this register out of the machine's clock when it is read and
/// drops what the host writes, so it is a time and not a stored value.
const REFERENCE_TIME: u32 = 0x4000_0020;

/// KVM adds the processor time of the thread that asks to a number the host
/// puts back, so it has run on by the time a save reads it.
const RUN_TIME: u32 = 0x4000_0010;

/// Where an XSAVE area says which of its components are in use.
const XSTATE_BV: std::ops::Range<usize> = 0x200..0x208;

/// A kvm_sregs begins with the segments CS, DS, ES, FS, GS and SS.
const SEGMENT: usize = size_of::<kvm_bindings::kvm_segment>();
const TYPE: usize = std::mem::offset_of!(kvm_bindings::kvm_segment, type_);
const UNUSABLE: usize = std::mem::offset_of!(kvm_bindings::kvm_segment, unusable);

/// Both registers belong to KVM's Hyper-V interface. A guest whose CPUID does
/// not name that interface gets a fault when it reads them.
pub(super) fn shows_hyper_v(state: &saved::State) -> bool {
    let number =
        |entry: &[u8], at: usize| u32::from_le_bytes(entry[at..at + 4].try_into().unwrap());
    // The function is the first field of a kvm_cpuid_entry2, eax the fourth.
    state.processors[0]
        .cpuid
        .iter()
        .any(|entry| number(entry, 0) == 0x4000_0001 && number(entry, 12) == 0x3123_7648)
}

/// How far the two running clocks of a saved state stood from the point's.
pub(super) struct Lag {
    /// The machine's clock at the end of this save less the one of the point's.
    pub(super) clock: i64,
    /// From the read of the reference counter to the read of the clock.
    pub(super) reference: u64,
}

fn clock_of(state: &saved::State) -> kvm_bindings::kvm_clock_data {
    let chips = state.chips.as_ref().unwrap();
    kvm_bindings::kvm_clock_data::read_from_bytes(&chips.clock).unwrap()
}

/// A save reads the processor first and the clock after it, so the counter
/// (in units of 100 ns) can never be ahead of the clock of the same save.
fn reference_lag(state: &saved::State) -> Option<u64> {
    let counter = state.processors[0]
        .msrs
        .iter()
        .find(|msr| msr.index == REFERENCE_TIME)?;
    clock_of(state).clock.checked_sub(counter.data * 100)
}

/// Says every field that differs, not only the first.
pub(super) fn compare(expected: &saved::State, mut actual: saved::State, round: usize) -> Lag {
    let mut wrong: Vec<String> = Vec::new();
    let mut check = |right: bool, what: &str| {
        if !right {
            wrong.push(format!("{what} in round {round}"));
        }
    };
    let (then, mut now) = (clock_of(expected), clock_of(&actual));
    let clock = now.clock.cast_signed() - then.clock.cast_signed();
    check(clock.abs() < 100_000_000, "KVM clock drift");
    let reference = reference_lag(&actual);
    check(
        reference.is_some_and(|lag| lag < 100_000_000)
            && reference_lag(expected).is_some_and(|lag| lag < 100_000_000),
        "reference counter apart from the clock",
    );
    check(
        actual.processors.len() == expected.processors.len(),
        "processor count",
    );
    let processors = expected.processors.iter().zip(&mut actual.processors);
    for (id, (first, cpu)) in processors.enumerate() {
        let mut check = |right: bool, what: &str| match id {
            0 => check(right, what),
            _ => check(right, &format!("processor {id}: {what}")),
        };
        check(first.msrs.len() == cpu.msrs.len(), "MSR count");
        for (old, new) in first.msrs.iter().zip(&mut cpu.msrs) {
            check(old.index == new.index, "MSR order");
            if old.index == 0x10 {
                let ticks = u64::from(first.tsc_khz) * 100;
                check(old.data.abs_diff(new.data) < ticks, "TSC drift");
                new.data = old.data;
            }
            if old.index == REFERENCE_TIME {
                new.data = old.data;
            }
            if old.index == RUN_TIME {
                // In units of 100 ns. Less than was put back wraps, and fails.
                check(new.data.wrapping_sub(old.data) < 1_000_000, "run time");
                new.data = old.data;
            }
            let (index, old, new) = (old.index, old.data, new.data);
            check(old == new, &format!("MSR {index:#x} {old:#x} -> {new:#x}"));
        }
        // Which components the processor noted as in use. One it did not is
        // read with its first values (`__copy_xstate_to_uabi_buf` in Linux),
        // so the bytes compared below are all of the state, and one bit more
        // or less over the same bytes is the same state: a processor may set
        // it by itself, as an EPYC 7763 does for SSE.
        if cpu.xsave.len() == first.xsave.len() {
            cpu.xsave[XSTATE_BV].copy_from_slice(&first.xsave[XSTATE_BV]);
        }
        // KVM on Intel sets the accessed bit of every segment it is given
        // (`__vmx_set_segment`). A segment that holds nothing has no type
        // the machine could see, so there the bit says nothing.
        let segments = cpu
            .sregs
            .chunks_mut(SEGMENT)
            .zip(first.sregs.chunks(SEGMENT));
        for (new, old) in segments.take(6) {
            if new[UNUSABLE] == 1 && old[UNUSABLE] == 1 {
                new[TYPE] = new[TYPE] & !1 | old[TYPE] & 1;
            }
        }
        check(cpu.regs == first.regs, "registers");
        check(cpu.events == first.events, "events");
        for (field, a, b) in [
            ("sregs", &first.sregs, &cpu.sregs),
            ("xsave", &first.xsave, &cpu.xsave),
            ("xcrs", &first.xcrs, &cpu.xcrs),
            ("debug", &first.debug_regs, &cpu.debug_regs),
            ("lapic", &first.lapic, &cpu.lapic),
            ("mp_state", &first.mp_state, &cpu.mp_state),
        ] {
            check(a.len() == b.len(), &format!("{field} length"));
            for (i, (x, y)) in a.iter().zip(b).enumerate().filter(|(_, (x, y))| x != y) {
                check(false, &format!("{field}[{i:#x}] {x:#x} -> {y:#x}"));
            }
        }
    }
    check(
        actual.devices.len() == expected.devices.len(),
        "device count",
    );
    for (old, new) in expected.devices.iter().zip(&actual.devices) {
        let name = &old.name;
        check(
            old.transport == new.transport,
            &format!(
                "transport of {name} {:?} -> {:?}",
                old.transport, new.transport
            ),
        );
        check(
            old.msix == new.msix,
            &format!("MSI-X of {name} {:?} -> {:?}", old.msix, new.msix),
        );
        check(
            old.config == new.config,
            &format!("configuration space of {name}"),
        );
        check(old == new, &format!("device {name}"));
    }
    let before = expected.legacy.as_ref().unwrap();
    let legacy = actual.legacy.as_mut().unwrap();
    check(legacy.serial == before.serial, "UART");
    check(legacy.pci_address == before.pci_address, "PCI");
    check(
        legacy.timer.wrapping_sub(before.timer) & 0xff_ffff < 357_955,
        "timer drift",
    );
    legacy.timer = before.timer;
    now.clock = then.clock;
    now.realtime = then.realtime;
    now.host_tsc = then.host_tsc;
    let chips = actual.chips.as_mut().unwrap();
    chips.clock.copy_from_slice(now.as_bytes());
    check(actual.chips == expected.chips, "interrupt chips");
    // Prost equality includes every field that is not named above.
    check(&actual == expected, "saved state");
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    Lag {
        clock,
        reference: reference.unwrap_or_default(),
    }
}

/// A clock put back wrongly by a little in every round adds up: the middle
/// one of the last rounds stands where that of the first did.
pub(super) fn no_trend(mut lags: Vec<i64>) {
    let part = (lags.len() / 2).min(1_000);
    let last = lags.split_off(lags.len() - part);
    lags.truncate(part);
    let middle = |mut part: Vec<i64>| {
        part.sort_unstable();
        part[part.len() / 2]
    };
    let (first, last) = (middle(lags), middle(last));
    println!("clock_ns first {first} last {last}");
    assert!(
        (last - first).abs() < 1_000_000,
        "clock drift over the rounds"
    );
}

/// Sets the first processor up to run virtual machines as far as KVM keeps
/// that apart from its registers, or takes that away again: VMXON was run on
/// an Intel processor, interrupts are held off for a switch on an AMD one.
fn set_up_to_run_machines(vm: &Vm, wanted: bool) -> anyhow::Result<()> {
    const SVME: u64 = 1 << 12;
    vm.with_vcpus(|_, cpus| {
        let mut nested = kvm_ioctls::KvmNestedStateBuffer::empty();
        cpus[0].nested_state(&mut nested)?;
        if u32::from(nested.format) == kvm_bindings::KVM_STATE_NESTED_FORMAT_VMX {
            nested.hdr.vmx.vmxon_pa = if wanted { 0x1000 } else { u64::MAX };
        } else {
            let mut sregs = cpus[0].get_sregs()?;
            if wanted {
                sregs.efer |= SVME;
                cpus[0].set_sregs(&sregs)?;
            }
            nested.flags = if wanted { 0 } else { 1 << 8 };
            cpus[0].set_nested_state(&nested)?;
            if !wanted {
                sregs.efer &= !SVME;
                cpus[0].set_sregs(&sregs)?;
            }
            return Ok(());
        }
        Ok(cpus[0].set_nested_state(&nested)?)
    })
}

/// The same while the machine runs: it is held for it and runs on.
fn set_up_while_held(session: &Session, wanted: bool) -> anyhow::Result<()> {
    session.vm.park_for_rewind()?;
    set_up_to_run_machines(&session.vm, wanted)?;
    let clocks = lock(&session.vm.still).take().context("clock not held")?;
    session.vm.continue_from(&clocks)
}

/// Has every processor cache its memory otherwise than it does.
fn cache_otherwise(vm: &Vm) -> anyhow::Result<()> {
    let of = |index, data| kvm_bindings::kvm_msr_entry {
        index,
        data,
        ..Default::default()
    };
    // The last range is write-back, over its first page; no range is cached
    // but those named; the first fixed one is write-through.
    let others = [
        of(0x20e, 6),
        of(0x20f, 0xf_f000 | 1 << 11),
        of(0x250, 0x0404_0404_0404_0404),
        of(0x2ff, 0),
    ];
    let msrs = kvm_bindings::Msrs::from_entries(&others).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    vm.with_vcpus(|_, cpus| {
        for cpu in cpus {
            ensure!(cpu.set_msrs(&msrs)? == others.len(), "an MTRR is not taken");
        }
        Ok(())
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires x86 KVM, the host module and the counter ELF"]
async fn rewind_counter() -> anyhow::Result<()> {
    let control = Control::open()?;
    let prefix = format!("counter-{}", std::process::id());
    let layer = |n| MemoryLayerName::try_from(format!("{prefix}-{n}")).unwrap();
    let region = control.create(Bytes(SIZE), &[], &layer(0))??;
    let name = MemoryName::try_from(prefix.as_str())?;
    control.map(&region.name, &name, Bytes(0))??;
    // SAFETY: the kernel borrows a static C string and returns a new fd.
    let fd = unsafe { libc::memfd_create(c"counter".as_ptr(), libc::MFD_ALLOW_SEALING) };
    ensure!(fd >= 0, "cannot make boot disk");
    // SAFETY: fd is fresh and has exactly one owner.
    let disk = unsafe { std::fs::File::from_raw_fd(fd) };
    disk.set_len(16 << 20)?;
    let boot = BlockName::from("boot");
    let machine = Machine {
        id: MachineId::from("counter"),
        cpus: 1,
        most: Most {
            cpus: 1,
            memory: Bytes(SIZE),
        },
        memory: Bytes(SIZE),
        blocks: Blocks {
            first: Block {
                name: boot.clone(),
                volume: VolumeName::from("counter"),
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
            kernel: std::env::var("VIRTAX_TRY_KERNEL")?.into(),
            command_line: String::new(),
            initramfs: None,
        },
        taps: Default::default(),
        memory: None,
        files: [(boot, format!("/proc/self/fd/{fd}").into())].into(),
        state: None,
        seen: None,
        assets: None,
    };
    let storage = Storage::new(
        std::path::Path::new("/no-storage.sock"),
        tokio::runtime::Handle::current(),
    );
    let backing = Backing::Module(name);
    let start = || {
        let (out, _reader) = serial::output();
        let (endings, _ended) = tokio::sync::mpsc::unbounded_channel();
        Session::boot(Setup {
            machine: &machine,
            fittings: &fittings,
            memory: &backing,
            storage: &storage,
            assets: None,
            out,
            endings,
        })
    };
    let error = start().err().context("accepted a writable disk")?;
    ensure!(error.to_string().contains("immutable backing"), "{error:#}");
    let seals = libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK;
    // SAFETY: the descriptor belongs to disk and F_ADD_SEALS takes an int mask.
    ensure!(
        unsafe { libc::fcntl(disk.as_raw_fd(), libc::F_ADD_SEALS, seals) } == 0,
        "cannot seal disk"
    );
    let mut session = start()?;
    wait(&session, true);
    set_up_while_held(&session, true)?;
    let error = session
        .capture(layer(1))
        .err()
        .context("took a point of a machine set up to run others")?;
    let error = format!("{error:#}");
    ensure!(error.contains("virtual machines of its own"), "{error}");
    println!("refused: {error}");
    set_up_while_held(&session, false)?;
    session.capture_with(layer(1), |vm| {
        vm.with_vcpus(|_, cpus| {
            let mut events = cpus[0].get_vcpu_events()?;
            events.nmi.pending = 1;
            events.flags |= kvm_bindings::KVM_VCPUEVENT_VALID_NMI_PENDING;
            cpus[0].set_vcpu_events(&events)?;
            Ok(())
        })
    })?;
    let mut point = vec![0; SIZE as usize];
    let mut view = point.clone();
    let mut copy = point.clone();
    let first = wait(&session, false);
    let baseline = resources();
    let identity = std::sync::Arc::as_ptr(&session.vm.vm);
    // Independent reference: a second read-only-in-practice view of the
    // frozen parent, without ever constructing another KVM machine.
    let reference = control.create(Bytes(SIZE), &[layer(0)], &layer(2))??;
    read(&control, &reference.name, 0, &mut point);
    control.remove(&reference.name)??;
    assert_eq!(word(&point, MAIL as usize + 16), 0);
    assert_eq!(word(&point, MAIL as usize), 1);
    assert!(
        !shows_hyper_v(&session.point.as_ref().unwrap().0.state),
        "the guest can read the Hyper-V clocks, which are not put back"
    );
    let mut lags = Vec::with_capacity(10_000);
    // Rounds in which nothing was given back, so the page tables were copied
    // over and stayed where they were.
    let mut only_copied = 0;
    for round in 1..=10_000 {
        let mut lag = None;
        let times = session.checked(Mode::Exact, |vm, saved| {
            assert_eq!(std::sync::Arc::as_ptr(&vm.vm), identity);
            read(&control, &region.name, 0, &mut copy);
            assert!(copy == point, "module memory in round {round}");
            vm.maker.guest.read_slice(&mut view, GuestAddress(0))?;
            assert!(view == point, "VMM mapping in round {round}");
            lag = Some(compare(&saved.state, vm.save()?, round));
            assert_eq!(vm.cache_ranges()?, saved.cache, "MTRRs in round {round}");
            cache_otherwise(vm)?;
            assert_ne!(vm.cache_ranges()?, saved.cache, "MTRRs do not change");
            Ok(())
        })?;
        let tsc = wait(&session, false);
        let khz = session.point.as_ref().unwrap().0.state.processors[0].tsc_khz;
        assert!(
            tsc.abs_diff(first) < u64::from(khz) * 100,
            "guest TSC drift"
        );
        assert!(times.pages >= 18, "guest omitted writes");
        only_copied += usize::from(times.copied == times.pages);
        let lag = lag.context("nothing was compared")?;
        lags.push(lag.clock);
        println!(
            "rewind_ns {round} {} {} {} {} {} {} {} {}",
            times.pages,
            times.pause.as_nanos(),
            times.memory.as_nanos(),
            times.devices.as_nanos(),
            times.processors.as_nanos(),
            times.resume.as_nanos(),
            lag.clock,
            lag.reference
        );
    }
    no_trend(lags);
    println!("only copied {only_copied}");
    assert!(only_copied > 5_000, "few rounds without a page given back");
    let after = resources();
    assert_eq!(after, baseline, "fd/thread counts");
    println!("resources {baseline:?} -> {after:?}");
    let mut generation = [0u8; 16];
    let mut random = [0u8; 64];
    for _ in 0..2 {
        session.rewind()?;
        wait(&session, false);
        let mut id = [0u8; 16];
        session
            .vm
            .maker
            .guest
            .read_slice(&mut id, GuestAddress(arch::GENERATION))?;
        let page = comeback::read(&session.vm.maker.guest)?.unwrap();
        assert_ne!(generation, id);
        assert_ne!(random, page.random);
        generation = id;
        random = page.random;
    }
    set_up_while_held(&session, true)?;
    let error = format!("{:#}", session.rewind().unwrap_err());
    ensure!(error.contains("virtual machines of its own"), "{error}");
    set_up_to_run_machines(&session.vm, false)?;
    // Nothing of the machine had gone back.
    session.failed = false;
    session.rewind()?;
    wait(&session, false);
    control.freeze(&region.name, &layer(3))??;
    let error = session.rewind().unwrap_err();
    ensure!(error.to_string().contains("frozen again"), "{error:#}");
    println!("refused: {error}");
    drop(session);
    control.remove(&region.name)??;
    control.forget(&layer(1))??;
    control.forget(&layer(0))??;
    Ok(())
}
