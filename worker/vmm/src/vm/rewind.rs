//! A local, single-owner VM. The owner must also serialize module control
//! operations on its region. There is no cluster or storage-server API here.
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use virtax_host_module::{Control, Memory, MemoryLayerName, MemoryName, PAGE, RegionName};

use super::{
    Backing, Built, How, Setup, Shape, Vm, Wanted, arch, comeback, hotplug, kept, lock, memory,
    saved, serial, vcpu,
};
use crate::fitting::Boot;

pub mod fuzz;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Fresh,
    /// Repeats guest entropy. Only for isolated, repeatable computations.
    Exact,
}

#[derive(Default, Debug)]
pub struct Times {
    pub pause: Duration,
    pub devices: Duration,
    pub memory: Duration,
    pub processors: Duration,
    pub resume: Duration,
    /// Pages the guest had written, that are the point's again.
    pub pages: u64,
    /// Those of them that were copied over and not given back (`kept`).
    pub copied: u64,
}

struct Source {
    control: Control,
    name: MemoryName,
    region: RegionName,
    memory: std::sync::Arc<Memory>,
    out: serial::Output,
    boot: Boot,
}

struct Point {
    state: saved::State,
    clocks: arch::Still,
    own: MemoryLayerName,
    /// What the machine was told on its registers and had not read, which a
    /// saved state leaves out.
    hotplug: hotplug::Noted,
    presence: Vec<u32>,
}

/// Keeping the Vm private also excludes console input, changes of hardware
/// and a resume after a partially applied restore.
pub struct Session {
    vm: Vm,
    source: Source,
    point: Option<Point>,
    kept: kept::Kept,
    failed: bool,
}

impl Source {
    /// How many pages its own layer has, if it can tell: not when some are
    /// put away.
    fn check(&self, own: &MemoryLayerName) -> anyhow::Result<Option<u64>> {
        let rows = self
            .control
            .regions()?
            .context("rewind requires module ABI 2")?;
        let mut mine = rows
            .iter()
            .filter(|r| r.memory.as_ref() == Some(&self.name));
        let row = mine.next().context("the rewind memory disappeared")?;
        ensure!(
            mine.next().is_none()
                && row.region == self.region
                && row.taken
                && row.mapped
                && row.size == self.memory.size()
                && &row.own == own,
            "memory changed or frozen again since the point"
        );
        Ok((row.away.0 == 0).then_some(row.held.0 / PAGE))
    }
}

impl Session {
    pub fn boot(setup: Setup<'_>) -> anyhow::Result<Self> {
        let Backing::Module(name) = setup.memory else {
            anyhow::bail!("rewind needs host module memory")
        };
        let name = name.clone();
        let shape = Shape::of_machine(setup.machine)?;
        ensure!(
            shape.room.cpus == shape.queues
                && shape.room.memory == 0
                && setup.machine.nets.is_empty()
                && setup.assets.is_none()
                && matches!(setup.fittings.boot, Boot::Kernel { .. }),
            "rewind needs fixed processors, fixed memory, kernel boot, no assets or network"
        );
        let built = Built::boot(setup)?;
        {
            let mut root = lock(&built.root);
            root.check_point()?;
            root.keep_writes()?;
        }
        let memory::Giver::Release(memory) = built.giver.as_ref() else {
            anyhow::bail!("rewind requires a releasable layer")
        };
        ensure!(memory.size().0 == shape.size, "unexpected memory capacity");
        let control = Control::open()?;
        let row = control
            .regions()?
            .context("rewind requires module ABI 2")?
            .into_iter()
            .find(|r| r.memory.as_ref() == Some(&name))
            .context("memory has no region")?;
        let source = Source {
            control,
            name,
            region: row.region,
            memory: memory.clone(),
            out: built.out.clone(),
            boot: built.fittings.boot.clone(),
        };
        source.check(&row.own)?;
        *lock(&built.serial) = serial::Port::new(raise(&built.vm), source.out.clone());
        let vm = built.finish(Wanted::Run, How::Booted)?;
        Ok(Self {
            vm,
            source,
            point: None,
            kept: kept::Kept::of(shape.size),
            failed: false,
        })
    }

    /// Opens connections to the machine over vsock. They go back with it: one
    /// open at the point works on after every rewind, with what had not been
    /// read at the point to be read again and what was written since never
    /// sent. One opened since the point is reset, and one of the point let go
    /// of since ends anew for the machine after every rewind. Its user should
    /// be done reading and writing before a rewind, or cannot tell which time
    /// a byte belongs to.
    pub fn connector(&self) -> super::virtio::vsock::Connector {
        self.vm.connector()
    }

    /// The caller chooses a new layer name. Exactly one point per session.
    /// Refused while a device waits for its driver to reset it or is of a
    /// kind that cannot go back: the machine then runs on, and may be asked
    /// again.
    pub fn capture(&mut self, own: MemoryLayerName) -> anyhow::Result<()> {
        self.capture_with(own, |_| Ok(()))
    }

    fn capture_with(
        &mut self,
        own: MemoryLayerName,
        parked: impl FnOnce(&Vm) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        ensure!(
            !self.failed && self.point.is_none(),
            "session already held a point or failed"
        );
        self.failed = true;
        self.vm.park_for_rewind()?;
        let fit = lock(&self.vm.root).check_point();
        if let Err(refused) = fit {
            let clocks = lock(&self.vm.still).take().context("clock not held")?;
            self.vm.continue_from(&clocks)?;
            self.failed = false;
            return Err(refused.context("no point is taken"));
        }
        parked(&self.vm)?;
        lock(&self.vm.root).keep_point()?;
        let state = self.vm.save()?;
        let clocks = lock(&self.vm.still).take().context("clock not held")?;
        let source = &self.source;
        source.control.freeze(&source.region, &own)??;
        source.check(&own)?;
        let hotplug = self.vm.hotplug.noted();
        let presence = self.vm.presence.noted();
        self.vm.continue_from(&clocks)?;
        self.point = Some(Point {
            state,
            clocks,
            own,
            hotplug,
            presence,
        });
        self.failed = false;
        Ok(())
    }

    pub fn rewind(&mut self) -> anyhow::Result<Times> {
        self.rewind_as(Mode::default())
    }

    pub fn rewind_as(&mut self, mode: Mode) -> anyhow::Result<Times> {
        self.checked(mode, |_, _| Ok(()))
    }

    fn checked(
        &mut self,
        mode: Mode,
        verify: impl FnOnce(&Vm, &Point) -> anyhow::Result<()>,
    ) -> anyhow::Result<Times> {
        ensure!(!self.failed, "a failed session cannot resume");
        let point = self.point.as_ref().context("capture a point first")?;
        self.failed = true;
        let times = self
            .vm
            .rewind(&self.source, point, &mut self.kept, mode, verify)?;
        self.failed = false;
        Ok(times)
    }
}

fn raise(vm: &std::sync::Arc<kvm_ioctls::VmFd>) -> serial::Raise {
    serial::Raise::Line(vm.clone(), arch::SERIAL_INTERRUPT)
}

impl Vm {
    /// Holds the machine with nothing of it on its way: its processors out of
    /// KVM, each exit carried out; its clocks read; and every thread that
    /// serves a device joined, with what it was writing written. So a request
    /// in flight is either answered before the point (or before the rewind,
    /// which drops the answer with the memory) or still on its ring.
    fn park_for_rewind(&self) -> anyhow::Result<()> {
        ensure!(self.pause() == vcpu::Paused::Whole, "CPU ended");
        ensure!(self.processors.settled(), "incomplete KVM exit");
        ensure!(lock(&self.still).is_some(), "cannot hold clocks");
        let ending = {
            let mut root = lock(&self.root);
            root.quiesce()?;
            root.ending()
        };
        ending.end();
        Ok(())
    }

    fn continue_from(&self, clocks: &arch::Still) -> anyhow::Result<()> {
        self.with_vcpus(|vm, cpus| arch::run_on(vm, cpus, clocks))?;
        self.maker.joins.let_go();
        {
            let mut root = lock(&self.root);
            root.thaw();
            let mut stopped = root.lost();
            stopped.extend(root.reset());
            ensure!(stopped.is_empty(), "devices do not go on: {stopped:?}");
        }
        self.paused.send_replace(false);
        self.processors.resume();
        self.running.set(true);
        Ok(())
    }

    fn rewind(
        &mut self,
        source: &Source,
        point: &Point,
        kept: &mut kept::Kept,
        mode: Mode,
        verify: impl FnOnce(&Vm, &Point) -> anyhow::Result<()>,
    ) -> anyhow::Result<Times> {
        let mut times = Times::default();
        let start = Instant::now();
        self.park_for_rewind()?;
        times.pause = start.elapsed();
        ensure!(
            *self.paused.borrow() && lock(&self.still).is_some(),
            "CPU not parked"
        );
        let state = &point.state;
        let legacy = state.legacy.as_ref().context("missing legacy state")?;
        let chips = state.chips.as_ref().context("missing IRQ chips")?;
        let start = Instant::now();
        // The machine has one such register, whichever processor is asked.
        self.with_vcpus(|_, cpus| arch::rewind_wall_clock(cpus[0], &state.processors[0]))?;
        let held = source.check(&point.own)?;
        let back = kept.back(
            &source.control,
            &source.region,
            &source.memory,
            &self.maker.guest,
            held,
        )?;
        times.pages = back.dropped + back.copied;
        times.copied = back.copied;
        source.check(&point.own)?;
        times.memory = start.elapsed();

        let start = Instant::now();
        {
            let mut root = lock(&self.root);
            root.rewind(&state.devices)?;
            root.set_address(legacy.pci_address);
        }
        self.hotplug.note_again(&point.hotplug);
        self.presence.note_again(&point.presence)?;
        // The port comes back before the interrupt controllers do: it raises
        // its line as it is made again, and what it raised at the point is in
        // their state already. What it printed since the point stays printed.
        *lock(&self.serial) = serial::Port::restore(
            legacy.serial.as_ref().context("missing UART")?,
            raise(&self.vm),
            source.out.clone(),
        )?;
        arch::restore_chips(&self.vm, &self.irqchip, chips)?;
        lock(&self.clock).set_index(u8::try_from(legacy.clock_index)?);
        lock(&self.clock).set_setting(legacy.clock_setting);
        lock(&self.timer).set_count(legacy.timer);
        times.devices = start.elapsed();
        let start = Instant::now();
        let clocks = self.with_vcpus(|vm, cpus| {
            ensure!(cpus.len() == state.processors.len(), "a processor is gone");
            for (cpu, saved) in cpus.iter().zip(&state.processors) {
                arch::rewind_processor(cpu, saved)?;
            }
            arch::rewind_clock(vm, cpus, &point.clocks)
        })?;
        *lock(&self.still) = Some(clocks);
        times.processors = start.elapsed();
        verify(self, point)?;
        let start = Instant::now();
        if mode == Mode::Fresh {
            let guest = &self.maker.guest;
            comeback::carried(guest)?;
            arch::tell(
                &self.vm,
                &self.hotplug,
                &source.boot,
                comeback::known(guest)?,
            )?;
        }
        let clocks = lock(&self.still)
            .take()
            .context("restored clocks missing")?;
        self.continue_from(&clocks)?;
        times.resume = start.elapsed();
        Ok(times)
    }
}

#[cfg(test)]
#[path = "rewind_test.rs"]
mod tests;

#[cfg(test)]
#[path = "rewind_linux_test.rs"]
mod linux_tests;
