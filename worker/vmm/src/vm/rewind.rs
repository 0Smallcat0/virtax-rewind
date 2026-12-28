//! A local, single-owner VM. The owner must also serialize module control
//! operations on its region. There is no cluster or storage-server API here.
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use virtax_host_module::{Control, Memory, MemoryLayerName, MemoryName, PAGE, RegionName};

use super::{
    Backing, Built, EventFd, How, Setup, Shape, Vm, Wanted, arch, comeback, lock, memory, saved,
    serial, vcpu,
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
    pub pages: u64,
}

struct Source {
    control: Control,
    name: MemoryName,
    region: RegionName,
    memory: std::sync::Arc<Memory>,
    interrupt: EventFd,
    out: serial::Output,
    boot: Boot,
}

struct Point {
    state: saved::State,
    clocks: arch::Still,
    own: MemoryLayerName,
    emitted: u64,
}

/// Keeping the Vm private also excludes console input, vsock connectors,
/// changes of hardware and a resume after a partially applied restore.
pub struct Session {
    vm: Vm,
    source: Source,
    point: Option<Point>,
    failed: bool,
}

impl Source {
    fn check(&self, own: &MemoryLayerName) -> anyhow::Result<()> {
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
        Ok(())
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
            shape.room.cpus == 1
                && shape.room.memory == 0
                && setup.machine.nets.is_empty()
                && setup.assets.is_none()
                && matches!(setup.fittings.boot, Boot::Kernel { .. }),
            "rewind needs one fixed CPU, fixed RAM, kernel boot, no assets or network"
        );
        let built = Built::boot(setup)?;
        lock(&built.root).check_rewind()?;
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
            interrupt: built.interrupt.try_clone()?,
            out: built.out.clone(),
            boot: built.fittings.boot.clone(),
        };
        source.check(&row.own)?;
        let vm = built.finish(Wanted::Run, How::Booted)?;
        Ok(Self {
            vm,
            source,
            point: None,
            failed: false,
        })
    }

    /// The caller chooses a new layer name. Exactly one point per session.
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
        parked(&self.vm)?;
        let state = self.vm.save()?;
        let clocks = lock(&self.vm.still).take().context("clock not held")?;
        let source = &self.source;
        source.control.freeze(&source.region, &own)??;
        source.check(&own)?;
        let emitted = source.out.emitted();
        self.vm.continue_from(&clocks)?;
        self.point = Some(Point {
            state,
            clocks,
            own,
            emitted,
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
        let times = self.vm.rewind(&self.source, point, mode, verify)?;
        self.failed = false;
        Ok(times)
    }
}

impl Vm {
    fn park_for_rewind(&self) -> anyhow::Result<()> {
        ensure!(self.pause() == vcpu::Paused::Whole, "CPU ended");
        ensure!(self.processors.settled(), "incomplete KVM exit");
        ensure!(lock(&self.still).is_some(), "cannot hold clocks");
        let mut root = lock(&self.root);
        root.check_rewind()?;
        root.quiesce()
    }

    fn continue_from(&self, clocks: &arch::Still) -> anyhow::Result<()> {
        self.with_vcpus(|vm, cpus| arch::run_on(vm, cpus, clocks))?;
        self.maker.joins.let_go();
        lock(&self.root).thaw();
        self.paused.send_replace(false);
        self.processors.resume();
        self.running.set(true);
        Ok(())
    }

    fn rewind(
        &mut self,
        source: &Source,
        point: &Point,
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
        ensure!(
            source.out.emitted() == point.emitted,
            "console output cannot be withdrawn"
        );
        let state = &point.state;
        let legacy = state.legacy.as_ref().context("missing legacy state")?;
        let chips = state.chips.as_ref().context("missing IRQ chips")?;
        let start = Instant::now();
        source.check(&point.own)?;
        times.pages = source.memory.release(0, self.size / PAGE)?;
        source.check(&point.own)?;
        times.memory = start.elapsed();

        let start = Instant::now();
        {
            let mut root = lock(&self.root);
            root.restore_owing(&state.devices, &state.owed)?;
            root.set_address(legacy.pci_address);
            root.check_rewind()?;
        }
        self.hotplug.clear_generation();
        arch::restore_chips(&self.vm, &self.irqchip, chips)?;
        lock(&self.clock).set_index(u8::try_from(legacy.clock_index)?);
        lock(&self.clock).set_setting(legacy.clock_setting);
        lock(&self.timer).set_count(legacy.timer);
        *lock(&self.serial) = serial::Port::restore(
            legacy.serial.as_ref().context("missing UART")?,
            source.interrupt.try_clone()?,
            source.out.clone(),
        )?;
        times.devices = start.elapsed();
        let start = Instant::now();
        let clocks = self.with_vcpus(|vm, cpus| {
            arch::rewind_processor(cpus[0], &state.processors[0])?;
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
