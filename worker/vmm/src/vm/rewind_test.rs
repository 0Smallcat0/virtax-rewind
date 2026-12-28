use std::os::fd::{AsRawFd, FromRawFd};

use virtax_host_module::Pages;
use virtax_machine::{Block, BlockName, Blocks, By, Bytes, Machine, MachineId, Most, VolumeName};
use vm_memory::{Bytes as _, GuestAddress};
use zerocopy::{FromBytes, IntoBytes};

use super::*;
use crate::fitting::{Fittings, InterruptController};
use crate::storage::Storage;

const SIZE: u64 = 4 << 20;
const MAIL: u64 = 2 << 20;

fn read(control: &Control, region: &RegionName, from: u64, bytes: &mut [u8]) {
    bytes.fill(0);
    let pages = Pages {
        from: Bytes(from),
        size: Bytes(bytes.len() as u64),
    };
    control.read(region, pages, bytes).unwrap().unwrap();
}

fn word(bytes: &[u8], at: usize) -> u64 {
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
            return word(&data, 32);
        }
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "guest stalled, ready={ready}"
        );
        std::thread::yield_now();
    }
}

fn resources() -> (usize, usize) {
    let count = |path: &str| std::fs::read_dir(path).unwrap().count();
    (count("/proc/self/fd"), count("/proc/self/task"))
}

fn compare(expected: &saved::State, mut actual: saved::State, round: usize) {
    let first = &expected.processors[0];
    let cpu = &mut actual.processors[0];
    for (old, new) in first.msrs.iter().zip(&mut cpu.msrs) {
        assert_eq!(old.index, new.index);
        if old.index == 0x10 {
            let ticks = u64::from(first.tsc_khz) * 100;
            assert!(
                old.data.abs_diff(new.data) < ticks,
                "TSC drift in round {round}"
            );
            new.data = old.data;
        }
        assert_eq!(old.data, new.data, "MSR {:#x} in round {round}", old.index);
    }
    assert_eq!(cpu.regs, first.regs, "registers in round {round}");
    assert_eq!(cpu.events, first.events, "events in round {round}");
    assert_eq!(actual.devices, expected.devices, "virtio in round {round}");
    let before = expected.legacy.as_ref().unwrap();
    let legacy = actual.legacy.as_mut().unwrap();
    assert_eq!(legacy.serial, before.serial, "UART in round {round}");
    assert_eq!(
        legacy.pci_address, before.pci_address,
        "PCI in round {round}"
    );
    assert!(
        legacy.timer.wrapping_sub(before.timer) & 0xffffff < 357_955,
        "timer drift"
    );
    legacy.timer = before.timer;
    let old = &expected.chips.as_ref().unwrap().clock;
    let new = &mut actual.chips.as_mut().unwrap().clock;
    let then = kvm_bindings::kvm_clock_data::read_from_bytes(old).unwrap();
    let mut now = kvm_bindings::kvm_clock_data::read_from_bytes(new).unwrap();
    assert!(
        then.clock.abs_diff(now.clock) < 100_000_000,
        "KVM clock drift"
    );
    now.clock = then.clock;
    now.realtime = then.realtime;
    now.host_tsc = then.host_tsc;
    new.copy_from_slice(now.as_bytes());
    // Prost equality includes all remaining fields, MSR count, raw APIC,
    // XSAVE, debug/control registers, clock flags and all interrupt chips.
    if &actual != expected {
        let old = crate::saved::encode(expected);
        let new = crate::saved::encode(&actual);
        let at = old.iter().zip(&new).position(|(a, b)| a != b);
        for (field, a, b) in [
            ("sregs", &first.sregs, &actual.processors[0].sregs),
            ("xsave", &first.xsave, &actual.processors[0].xsave),
            ("xcrs", &first.xcrs, &actual.processors[0].xcrs),
            ("debug", &first.debug_regs, &actual.processors[0].debug_regs),
            ("lapic", &first.lapic, &actual.processors[0].lapic),
            ("mp_state", &first.mp_state, &actual.processors[0].mp_state),
        ] {
            if let Some(i) = a.iter().zip(b).position(|(x, y)| x != y) {
                panic!("round {round} {field}[{i}] {} -> {}", a[i], b[i]);
            }
        }
        assert_eq!(actual.chips, expected.chips, "chips in round {round}");
        panic!("round {round} saved state diverged at encoded byte {at:?}");
    }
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
    for round in 1..=10_000 {
        let times = session.checked(Mode::Exact, |vm, saved| {
            assert_eq!(std::sync::Arc::as_ptr(&vm.vm), identity);
            read(&control, &region.name, 0, &mut copy);
            assert!(copy == point, "module memory in round {round}");
            vm.maker.guest.read_slice(&mut view, GuestAddress(0))?;
            assert!(view == point, "VMM mapping in round {round}");
            compare(&saved.state, vm.save()?, round);
            Ok(())
        })?;
        let tsc = wait(&session, false);
        let khz = session.point.as_ref().unwrap().state.processors[0].tsc_khz;
        assert!(
            tsc.abs_diff(first) < u64::from(khz) * 100,
            "guest TSC drift"
        );
        assert!(times.pages >= 18, "guest omitted writes");
        println!(
            "rewind_ns {round} {} {} {} {} {} {}",
            times.pages,
            times.pause.as_nanos(),
            times.memory.as_nanos(),
            times.devices.as_nanos(),
            times.processors.as_nanos(),
            times.resume.as_nanos()
        );
    }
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
