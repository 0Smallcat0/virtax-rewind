//! A machine that has run goes back to any point of its own, and from there to
//! a later one again, in the vmm that runs it. [`Session`] is a local,
//! single-owner VM whose disks are kept here; its owner must also serialize
//! module control operations on its region. A worker's machine ([`Back`]) goes
//! back with the disks its storage server puts back: the worker holds the
//! machine, has both done and lets it run.
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use virtax_host_module::{Control, Memory, MemoryLayerName, MemoryName, PAGE, RegionName};
use virtax_machine::Machine;

use super::{
    Backing, Built, How, Setup, Shape, Vm, Wanted, arch, comeback, hotplug, kept, lock, memory,
    saved, serial, vcpu,
};
use crate::fitting::Boot;

pub mod fuzz;
mod other;

pub use other::Other;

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
    /// Which it is of the points whose disks are kept here, by the order they
    /// were taken; nothing looks at it for a worker's machine.
    index: usize,
    state: saved::State,
    clocks: arch::Still,
    /// What the machine was told on its registers and had not read, which a
    /// saved state leaves out.
    hotplug: hotplug::Noted,
    presence: Vec<u32>,
    /// Of each processor, left out as well.
    cache: Vec<arch::CacheRanges>,
}

/// Keeping the Vm private also excludes console input, changes of hardware
/// and a resume after a partially applied restore.
pub struct Session {
    vm: Vm,
    source: Source,
    /// Each with the memory's layer that has what was written last before it.
    points: Vec<(Point, MemoryLayerName)>,
    /// The layer the memory's writes are in now.
    own: MemoryLayerName,
    /// Of the last point.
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
            root.check_point(Disks::Here)?;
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
            points: Vec::new(),
            own: row.own,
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

    /// Takes a point, the next in their order, from 0. The caller chooses a new
    /// layer name for what the machine writes from now on. Refused while a
    /// device waits for its driver to reset it or is of a kind that cannot go
    /// back: the machine then runs on, and may be asked again.
    pub fn capture(&mut self, own: MemoryLayerName) -> anyhow::Result<()> {
        self.capture_with(own, |_| Ok(()))
    }

    fn capture_with(
        &mut self,
        own: MemoryLayerName,
        parked: impl FnOnce(&Vm) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        ensure!(!self.failed, "a failed session takes no point");
        self.failed = true;
        self.vm.park_for_rewind()?;
        let fit = self.vm.goes_back(Disks::Here);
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
        let cache = self.vm.cache_ranges()?;
        self.vm.continue_from(&clocks)?;
        let point = Point {
            index: self.points.len(),
            state,
            clocks,
            hotplug,
            presence,
            cache,
        };
        self.points
            .push((point, std::mem::replace(&mut self.own, own)));
        self.kept.forget();
        self.failed = false;
        Ok(())
    }

    /// Goes back to the last point.
    pub fn rewind(&mut self) -> anyhow::Result<Times> {
        self.rewind_as(Mode::default())
    }

    pub fn rewind_as(&mut self, mode: Mode) -> anyhow::Result<Times> {
        self.checked(mode, |_, _| Ok(()))
    }

    /// Goes to the point `to`, by the order they were taken, whichever the
    /// machine came from: every other point stays as it is.
    pub fn rewind_to(&mut self, to: usize, mode: Mode) -> anyhow::Result<Times> {
        self.checked_to(to, mode, |_, _| Ok(()))
    }

    fn last(&self) -> Option<&Point> {
        self.points.last().map(|(point, _)| point)
    }

    fn checked(
        &mut self,
        mode: Mode,
        verify: impl FnOnce(&Vm, &Point) -> anyhow::Result<()>,
    ) -> anyhow::Result<Times> {
        let last = self.points.len().checked_sub(1);
        self.checked_to(last.context("capture a point first")?, mode, verify)
    }

    fn checked_to(
        &mut self,
        to: usize,
        mode: Mode,
        verify: impl FnOnce(&Vm, &Point) -> anyhow::Result<()>,
    ) -> anyhow::Result<Times> {
        ensure!(!self.failed, "a failed session cannot resume");
        let (point, layer) = self.points.get(to).context("no such point")?;
        // What the machine wrote since the last point, and only that, is in
        // its own layer: that way back has less to do.
        let earlier = (to + 1 < self.points.len()).then_some(layer);
        self.failed = true;
        let times = self.vm.rewind(
            &self.source,
            point,
            &self.own,
            earlier,
            &mut self.kept,
            mode,
            verify,
        )?;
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

    /// Whether the held machine is one that goes back: each of its devices is,
    /// and none of its processors is set up to run a machine within.
    fn goes_back(&self, disks: Disks) -> anyhow::Result<()> {
        lock(&self.root).check_point(disks)?;
        self.runs_no_machine()
    }

    fn runs_no_machine(&self) -> anyhow::Result<()> {
        self.with_vcpus(|_, cpus| cpus.iter().try_for_each(|cpu| arch::runs_no_machine(cpu)))
    }

    fn cache_ranges(&self) -> anyhow::Result<Vec<arch::CacheRanges>> {
        self.with_vcpus(|_, cpus| cpus.iter().map(|cpu| arch::cache_ranges(cpu)).collect())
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

    /// `earlier`: the layer to go back to, for a point that is not the last.
    #[allow(clippy::too_many_arguments, reason = "all of it the session's")]
    fn rewind(
        &mut self,
        source: &Source,
        point: &Point,
        own: &MemoryLayerName,
        earlier: Option<&MemoryLayerName>,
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
        self.runs_no_machine()?;
        self.put_back(point, &source.out, &mut times, || {
            let held = source.check(own)?;
            let back = match earlier {
                Some(layer) => {
                    kept.forget();
                    kept::Back {
                        dropped: source.memory.back(layer)??,
                        copied: 0,
                    }
                }
                None => kept.back(
                    &source.control,
                    &source.region,
                    &source.memory,
                    &self.maker.guest,
                    held,
                )?,
            };
            source.check(own)?;
            Ok(back)
        })?;
        verify(self, point)?;
        let start = Instant::now();
        if mode == Mode::Fresh {
            self.tell_gone_back(&source.boot)?;
        }
        let clocks = lock(&self.still)
            .take()
            .context("restored clocks missing")?;
        self.continue_from(&clocks)?;
        times.resume = start.elapsed();
        Ok(times)
    }

    /// Tells a machine that went back that it did, as one started from a point
    /// is told: it takes new random numbers and puts its hour right.
    fn tell_gone_back(&self, boot: &Boot) -> anyhow::Result<()> {
        let guest = &self.maker.guest;
        comeback::carried(guest)?;
        arch::tell(&self.vm, &self.hotplug, boot, comeback::known(guest)?)
    }

    /// Puts the held machine back as it was at `point`, `memory` its memory;
    /// it stays held, its clocks those to run on from.
    fn put_back(
        &self,
        point: &Point,
        out: &serial::Output,
        times: &mut Times,
        memory: impl FnOnce() -> anyhow::Result<kept::Back>,
    ) -> anyhow::Result<()> {
        let state = &point.state;
        let legacy = state.legacy.as_ref().context("missing legacy state")?;
        let chips = state.chips.as_ref().context("missing IRQ chips")?;
        let start = Instant::now();
        // The machine has one such register, whichever processor is asked.
        self.with_vcpus(|_, cpus| arch::rewind_wall_clock(cpus[0], &state.processors[0]))?;
        let back = memory()?;
        times.pages = back.dropped + back.copied;
        times.copied = back.copied;
        times.memory = start.elapsed();

        let start = Instant::now();
        {
            let mut root = lock(&self.root);
            root.rewind(&state.devices, point.index)?;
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
            out.clone(),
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
            for (cpu, cache) in cpus.iter().zip(&point.cache) {
                arch::rewind_cache_ranges(cpu, cache)?;
            }
            arch::rewind_clock(vm, cpus, &point.clocks)
        })?;
        *lock(&self.still) = Some(clocks);
        times.processors = start.elapsed();
        Ok(())
    }
}

/// Who puts a machine's disks back.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Disks {
    /// The disks themselves, in this process.
    Here,
    /// Their storage server, at the word of the worker that has the machine
    /// go back: nothing of a disk is here but its queues.
    Served,
    /// The same, of a machine that is on its way back and was found held whole
    /// before: a storage server that ended since has nothing of it to answer,
    /// and its disks are joined again as the machine is resumed.
    ServedOnTheWay,
}

/// A point taken of a worker's machine.
struct Kept {
    /// The point, or what speaks against going back to it.
    point: Result<Point, String>,
    /// What the machine had.
    had: Machine,
}

/// The points kept of a worker's machine, by their names.
type Points = BTreeMap<String, Kept>;

/// What a worker's machine goes back with.
pub struct Back {
    giver: Arc<memory::Giver>,
    out: serial::Output,
    points: Mutex<Points>,
}

impl Back {
    pub(super) fn of(giver: Arc<memory::Giver>, out: serial::Output) -> Self {
        Self {
            giver,
            out,
            points: Mutex::default(),
        }
    }

    fn points(&self) -> std::sync::MutexGuard<'_, Points> {
        self.points.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn memory(&self) -> anyhow::Result<&Memory> {
        match self.giver.as_ref() {
            memory::Giver::Release(memory) => Ok(memory),
            memory::Giver::Punch(_) => {
                anyhow::bail!("its memory is not the host module's")
            }
        }
    }
}

impl Vm {
    /// Has the held machine `had`, whose `state` was just taken, go back to
    /// what it is now when asked for `name`. A machine that cannot is captured
    /// all the same: why is said when it is asked. Its memory's layer is frozen
    /// by the worker before the machine runs.
    pub fn keep_point(&self, name: &str, state: &saved::State, had: &Machine) {
        let point = self
            .point_now(state)
            .map_err(|error| format!("{error:#}"))
            .inspect_err(
                |why| tracing::info!(point = %name, %why, "the machine cannot go back to this point"),
            );
        let had = had.clone();
        self.back
            .points()
            .insert(name.to_owned(), Kept { point, had });
    }

    /// Lets go of every point but those of `names`: the others are deleted, or
    /// the machine's memory is about to be taken elsewhere.
    pub fn keep_points(&self, names: &[String]) {
        self.back.points().retain(|name, _| names.contains(name));
    }

    fn point_now(&self, state: &saved::State) -> anyhow::Result<Point> {
        self.held_whole(Disks::Served)?;
        self.back.memory()?;
        ensure!(
            state.processors.len() == self.processors.vcpus().len(),
            "it has room for more processors than it runs"
        );
        let clocks = lock(&self.still)
            .clone()
            .context("its clocks are not held, as a machine's that boots by firmware")?;
        Ok(Point {
            index: 0,
            state: state.clone(),
            clocks,
            hotplug: self.hotplug.noted(),
            presence: self.presence.noted(),
            cache: self.cache_ranges()?,
        })
    }

    /// Has nothing of the paused machine on its way any more, and says
    /// whether each of its devices is one that goes back.
    fn held_whole(&self, disks: Disks) -> anyhow::Result<()> {
        ensure!(*self.paused.borrow(), "it is not held");
        ensure!(
            self.processors.settled(),
            "one of its processors is in the midst of what it asked of a device"
        );
        let ending = {
            let mut root = lock(&self.root);
            root.quiesce()?;
            root.ending()
        };
        ending.end();
        self.goes_back(disks)
    }

    /// Whether the paused machine, which is `now`, can go back to the point of
    /// `name`, its memory to `layers`, one for each region of it: the last each
    /// had before the point. Nothing of the machine changes, and once this
    /// answers none of its devices reads or writes its memory or its disks
    /// until it is resumed: what a queue had taken up is done, and answered in
    /// memory. `on_the_way`: it answered so before, and is held since. `other`:
    /// the point is another machine's, and `layers` the last both have.
    pub fn check_rewind(
        &self,
        name: &str,
        layers: &[String],
        other: Option<&Other>,
        now: &Machine,
        on_the_way: bool,
    ) -> anyhow::Result<()> {
        let points = self.back.points();
        let then = match other {
            Some(other) => &other.state,
            None => {
                let (point, had) = Self::kept(&points, name)?;
                ensure!(
                    (had.cpus, had.memory, &had.blocks, &had.nets)
                        == (now.cpus, now.memory, &now.blocks, &now.nets),
                    "its processors, memory, disks or nets are not those it had at the point"
                );
                &point.state
            }
        };
        self.held_whole(match on_the_way {
            true => Disks::ServedOnTheWay,
            false => Disks::Served,
        })
        .context(super::NotAtRest)?;
        ensure!(
            lock(&self.root).is_as(&then.devices),
            "its devices are not those it had at the point"
        );
        let present: Vec<u32> = (0u32..)
            .zip(self.processors.present())
            .filter_map(|(id, present)| present.then_some(id))
            .collect();
        ensure!(
            present == then.present,
            "its processors are not those it had at the point"
        );
        if let Some(other) = other {
            self.fits(other)?;
        }
        let memory = self.back.memory()?;
        for layer in Self::layers(layers)? {
            memory.can_go_back(&layer)?.ok().with_context(|| {
                format!(
                    "its memory's layer {} is not there on its own any more: it was \
                     merged with those over it",
                    layer.as_str()
                )
            })?;
        }
        Ok(())
    }

    fn kept<'a>(points: &'a Points, name: &str) -> anyhow::Result<(&'a Point, &'a Machine)> {
        let kept = points
            .get(name)
            .context("this point was not taken of it since it last started, woke or moved")?;
        let point = kept
            .point
            .as_ref()
            .map_err(|why| anyhow::anyhow!("it cannot go back to this point: {why}"))?;
        Ok((point, &kept.had))
    }

    fn layers(names: &[String]) -> anyhow::Result<Vec<MemoryLayerName>> {
        ensure!(!names.is_empty(), "no layer of its memory is named");
        let layers = names.iter().map(String::as_str);
        Ok(layers
            .map(MemoryLayerName::try_from)
            .collect::<Result<_, _>>()?)
    }

    /// Takes the paused machine to the point of `name`, its disks aside, and
    /// leaves it paused; every point kept of it, those after this one too, it
    /// can still go to. A machine this fails on is part of the point and part
    /// not, and must not run again.
    pub fn go_back(
        &self,
        name: &str,
        layers: &[String],
        other: Option<&Other>,
        boot: &Boot,
    ) -> anyhow::Result<Times> {
        let points = self.back.points();
        let of_other = other.map(|other| self.point_of(other)).transpose()?;
        let point = match &of_other {
            Some(point) => point,
            None => Self::kept(&points, name)?.0,
        };
        let memory = self.back.memory()?;
        let layers = Self::layers(layers)?;
        let mut times = Times::default();
        self.put_back(point, &self.back.out, &mut times, || {
            let mut dropped = 0;
            for layer in &layers {
                dropped += memory.back(layer)??;
            }
            let copied = match other {
                Some(other) => other.lay(memory, &self.maker.guest)?,
                None => 0,
            };
            Ok(kept::Back { dropped, copied })
        })?;
        self.tell_gone_back(boot)?;
        Ok(times)
    }
}

#[cfg(test)]
#[path = "rewind_test.rs"]
mod tests;

#[cfg(test)]
#[path = "rewind_linux_test.rs"]
mod linux_tests;
