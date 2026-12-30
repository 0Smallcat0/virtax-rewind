//! A machine taken back, in place, to a point its caller took of it: any one
//! that is still kept, an earlier or a later one than the machine came from
//! last. The machine stays, with its id, its addresses, its ports and its vmm;
//! what it holds in memory, in its processors and devices and on its disks is
//! what it held at the point. Every other point stays as it is, so that the
//! machine can go to any of them next. To a point of another machine begun
//! from the same one it goes the same way, once what the two do not share is
//! ready to be copied (`across`).
//!
//! The order is what makes it exact, and it is this one:
//!
//! 1. The vmm pauses the machine, and answers whether it can go back. From
//!    that answer until the machine is resumed no device of it reads or writes
//!    its memory or its disks: what was in flight has ended, the disks' queues
//!    included.
//! 2. The storage server takes every disk back, with a record in the log of
//!    its live layer. It refuses while a queue of the disk still runs, so no
//!    write from before can come after that record.
//! 3. The vmm takes the memory, the processors and the devices back.
//! 4. The machine is resumed.
//!
//! Whatever cannot be done is refused in 1, before anything has changed, and
//! the machine runs on. So it does when the storage server says that it
//! refused the first disk with nothing changed.
//!
//! From there on the machine is halfway: its disks may be at the point and its
//! memory is not. It is held still, and the way back is finished: every step
//! done a second time leaves what it left the first time, so all of them are
//! done again until none fails. The vmm keeps the point it is on its way to,
//! and resumes it only from there, for this worker may end on the way too: the
//! next one finds the machine so and finishes it ([`Hand::look`]). Only one
//! that cannot be finished, as its vmm failed on the way or something refuses
//! it for [`REFUSED_LASTS`], is ended and says so.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use virtax_vmm as vmm;

use across::Across;

use super::passed_over::GoingBack;
use super::{
    After, Cluster, FREEZING, Given, Hand, HeldRegion, Moment, Processes, Refused, TOLD_WARM,
    alter, fresh, lock, phase, refused, waiting,
};
use crate::link::{Heard, Order, STARTED_AGAIN};
use crate::names::*;
use crate::state::{Disk, Kept, Machine, Phase, Region, State};

mod across;

/// How long one try after another is made to finish a way back before what
/// holds it up is told, and the machine is looked at again later.
#[cfg(not(test))]
const FINISHING: Duration = Duration::from_secs(30);
#[cfg(test)]
const FINISHING: Duration = Duration::from_secs(10);

/// The pause between two of those tries.
const TRIED_AGAIN: Duration = Duration::from_millis(200);

/// How long nothing but refusals may answer those tries before the machine is
/// taken for one that cannot be finished.
#[cfg(not(test))]
const REFUSED_LASTS: Duration = Duration::from_secs(60);
#[cfg(test)]
const REFUSED_LASTS: Duration = Duration::from_secs(1);

/// Where a point is, for a machine that goes to it: what its vmm and its
/// storage server are asked for.
#[derive(Debug, Clone)]
struct Back {
    /// The last layer each region of its memory had at the point.
    layers: Vec<MemoryLayerName>,
    disks: Vec<BackDisk>,
    across: Option<Arc<Across>>,
}

/// What a point is, whatever became of its record since: the last layer each
/// region of the machine's memory had there, and the last each of its disks
/// had.
#[derive(Debug, Clone)]
struct Target {
    layers: Vec<MemoryLayerName>,
    disks: Vec<(VolumeName, Option<LayerName>)>,
    /// For a point the machine does not stand on: `layers` are then the last
    /// the two share, and what the disks go to is in here.
    across: Option<Arc<Across>>,
}

/// A disk on its way to a point.
#[derive(Debug, Clone)]
struct BackDisk {
    volume: VolumeName,
    /// The layer its writes go to now, which they go to after it too.
    live: LayerName,
    /// The last layer it had at the point; none of a disk that had none.
    to: Option<LayerName>,
    /// The layers of the point's disk, when that is not this one.
    like: Vec<LayerName>,
}

/// Per-point TCP flow snapshot kept on the worker so rewinds reset every
/// connection that moved on since the point while leaving idle ones alone.
#[derive(Debug, Default, Clone)]
pub(super) struct TcpPoint {
    captured_ns: u64,
    flows: HashMap<virtax_network::TcpFlowKey, virtax_network::TcpFlow>,
    dead_in_guest: HashMap<virtax_network::TcpFlowKey, (u32, Option<u32>)>,
}

/// A machine left on its way back to a point.
#[derive(Debug, Clone)]
pub(super) struct Halfway {
    point: PointId,
    /// What the point is, once this worker found it: the machine goes there
    /// also when its caller has removed the point meanwhile.
    target: Option<Target>,
    /// Since when nothing but refusals answered the tries to finish it.
    refused_since: Option<Instant>,
    /// Nothing of the machine went back and its caller was told so: it is to
    /// run on as it is, once its vmm lets it.
    called_off: bool,
}

impl Halfway {
    fn to(point: &PointId, target: Option<Target>) -> Self {
        Self {
            point: point.clone(),
            target,
            refused_since: None,
            called_off: false,
        }
    }

    /// Whether the machine goes to the point, and does not stay as it is.
    pub(super) fn goes(&self) -> bool {
        !self.called_off
    }
}

/// Why a point is not one a machine can go to.
enum Unaimed {
    /// It is not one of its points, or not any more.
    Never(String),
    /// What this worker has to know for it is not told yet.
    Yet(String),
}

fn no_way<T>(why: impl Into<String>) -> Result<T, Unaimed> {
    Err(Unaimed::Never(why.into()))
}

impl From<Unaimed> for NotBack {
    fn from(unaimed: Unaimed) -> Self {
        match unaimed {
            Unaimed::Never(why) | Unaimed::Yet(why) => no(why),
        }
    }
}

/// Why a way back that has begun is not done.
enum Unfinished {
    /// Its vmm failed on the way and stopped the machine.
    Ended(String),
    /// Something says that it cannot be done.
    Refused(String),
    /// Something it needs is not there now, or did not answer.
    Yet(String),
}

impl Unfinished {
    fn why(self) -> String {
        match self {
            Self::Ended(why) | Self::Refused(why) | Self::Yet(why) => why,
        }
    }
}

impl From<Unaimed> for Unfinished {
    fn from(unaimed: Unaimed) -> Self {
        match unaimed {
            Unaimed::Never(why) => Self::Refused(why),
            Unaimed::Yet(why) => Self::Yet(why),
        }
    }
}

/// What a vmm's answer to a rewind that has begun says of it.
impl From<tonic::Status> for Unfinished {
    fn from(status: tonic::Status) -> Self {
        let why = status.message().to_owned();
        match status.code() {
            tonic::Code::DataLoss => Self::Ended(why),
            tonic::Code::FailedPrecondition => Self::Refused(why),
            _ => Self::Yet(why),
        }
    }
}

/// What a disk that is not back says of the machine's way back. An order cut
/// off by a storage server that ended is no answer of it.
fn disk_unfinished(error: &anyhow::Error) -> Unfinished {
    let why = format!("{error:#}");
    match error.downcast_ref::<Refused>() {
        Some(refused) if refused.why != STARTED_AGAIN => Unfinished::Refused(why),
        _ => Unfinished::Yet(why),
    }
}

/// A machine went back: how long it was held still, and how long of that its
/// disks and its memory took, in microseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rewound {
    pub held_still_us: u64,
    pub disks_us: u64,
    pub memory_us: u64,
}

/// Why a machine did not go back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotBack {
    /// It runs on, untouched.
    Refused(String),
    /// It runs on, untouched, and does not stand on the point, or no longer:
    /// it can go there only by being started from it.
    Elsewhere(String),
    /// Part of it had gone back or may have, and the rest could not: it was
    /// ended.
    Ended(String),
    /// Part of it has gone back or may have: it is held still, and goes on to
    /// the point as soon as it can.
    Held(String),
    /// It is back at the point, and does not run on yet.
    Paused(String),
}

/// The layer the storage server writes `volume` to, as it last said.
pub(super) fn writes_to(heard: &Heard, volume: &VolumeName) -> Option<LayerName> {
    heard
        .frozen
        .get(volume)
        .or_else(|| heard.lives.get(volume))
        .cloned()
}

fn no(why: impl Into<String>) -> NotBack {
    NotBack::Refused(why.into())
}

fn asked(point: &PointId, back: &Back, only_check: bool) -> vmm::RewindRequest {
    vmm::RewindRequest {
        point: point.0.clone(),
        only_check,
        layers: back.layers.iter().map(|layer| layer.0.clone()).collect(),
        across: back.across.as_ref().map(|across| across.asked()),
    }
}

fn held_on_the_way(point: &PointId, why: &str) -> String {
    format!(
        "the machine is held still on its way back to the point {point}, and goes on there as soon as it can: {why}"
    )
}

/// The last layer each region of a memory had, as `then` has it, if the
/// machine whose regions are `now` still stands on all of them.
fn stands_on(now: &[HeldRegion], then: &[Region]) -> Result<Vec<MemoryLayerName>, &'static str> {
    if now.len() != then.len()
        || (now.iter().zip(then)).any(|(now, then)| (now.at, now.size) != (then.at, then.size))
    {
        return Err("it has not the memory it had there");
    }
    now.iter()
        .zip(then)
        .map(|(now, then)| {
            let last = then
                .layers
                .last()
                .ok_or("the point has no layer of its memory")?;
            match now.unsure || now.under.contains(last) {
                true => Ok(last.clone()),
                false => Err(
                    "it was moved, hibernated or started again since, or the memory of the point was merged with that of later ones",
                ),
            }
        })
        .collect()
}

/// The points of `id` it can still go to, its memory being `now`: those not
/// taken yet among them.
pub(super) fn can_still_go_to(state: &State, id: &MachineId, now: &[HeldRegion]) -> Vec<String> {
    state
        .points
        .iter()
        .filter(|(_, point)| point.of == *id && point.kept == Kept::ForCallers && !point.failed)
        .filter(|(_, point)| {
            (point.taken.as_ref()).is_none_or(|taken| stands_on(now, &taken.memory).is_ok())
        })
        .map(|(name, _)| name.0.clone())
        .collect()
}

/// The layers `volume`'s storage server, which writes `here`, has still to
/// freeze it into, in turn, to write what `state` has as its live layer: none
/// when it does. What was made from the disk since, as a copy of it, reads the
/// layer written now, so a rewind must not be written there. The layer that a
/// point still to be taken has as the disk's last is written on, until the
/// machine is held for that point.
fn still_to_freeze(state: &State, volume: &VolumeName, here: &LayerName) -> Vec<LayerName> {
    let found = state.volumes.get(volume);
    let Some((found, live)) = found.and_then(|found| Some((found, found.live.as_ref()?))) else {
        return Vec::new();
    };
    let mut steps = super::steps(&found.frozen, Some(here), live);
    match super::waiting_tops(state).get(volume) {
        None => {}
        Some(None) => steps.clear(),
        Some(Some(tops)) => {
            let written = std::iter::once(here).chain(&steps);
            let until = written.take_while(|layer| !tops.contains(*layer)).count();
            steps.truncate(until);
        }
    }
    steps
}

impl<C: Cluster, P: Processes> Hand<C, P> {
    /// What the vmm of `id` is asked to save its state with for no point of
    /// it, as when it moves: should it run on here after all, it can go to the
    /// points it could go to before.
    pub(super) fn saved_for_no_point(&self, id: &MachineId) -> vmm::SaveRequest {
        let held = lock(&self.held).0.get(id).cloned();
        let regions = held.map(|held| held.regions).unwrap_or_default();
        vmm::SaveRequest {
            point: None,
            points: can_still_go_to(&self.parts.cluster.state(), id, &regions),
        }
    }

    /// What `point` is for the machine `id`, as the cluster records both.
    fn target(&self, id: &MachineId, point: &PointId) -> Result<(Machine, Target), Unaimed> {
        let never = |why: String| no_way(why);
        let state = self.parts.cluster.state();
        let Some(found) = state.machines.get(id) else {
            return never(format!("no such machine {id}"));
        };
        let known = (state.points.get(point)).filter(|known| known.kept == Kept::ForCallers);
        let Some(known) = known else {
            return never(format!("no such point {point}"));
        };
        if known.of != *id {
            return never(format!(
                "the point {point} is of the machine {}, not of this one: make a machine from it instead",
                known.of
            ));
        }
        let Some(taken) = &known.taken else {
            return never(format!("the point {point} is not taken"));
        };
        let stands = (lock(&self.held).0.get(id)).map_or(Err("it is not held here"), |held| {
            stands_on(&held.regions, &taken.memory)
        });
        let layers = match stands {
            Ok(layers) => layers,
            Err(why) => {
                return never(format!(
                    "the machine's memory no longer stands on the point {point}: {why}"
                ));
            }
        };
        let was = |disk: &Disk| {
            (known.blocks.iter())
                .find(|block| block.name == disk.name)
                .is_none_or(|block| block.volume == disk.volume)
        };
        if found.disks.len() != taken.disks.len() || !found.disks.iter().all(was) {
            return never(String::from("its disks are not those it had at the point"));
        }
        let mut disks = Vec::with_capacity(found.disks.len());
        for Disk { name, volume } in &found.disks {
            let then = (taken.disks.iter())
                .find(|disk| disk.name == *name)
                .and_then(|disk| state.volumes.get(&disk.volume));
            let (Some(now), Some(then)) = (state.volumes.get(volume), then) else {
                return never(String::from("its disks are not those it had at the point"));
            };
            if now.size != then.size {
                return never(format!(
                    "the disk {volume} is not of the size it had at the point"
                ));
            }
            let to = then.frozen.last().cloned();
            if to.as_ref().is_some_and(|to| !now.frozen.contains(to)) {
                return never(format!("the disk {volume} no longer stands on the point"));
            }
            disks.push((volume.clone(), to));
        }
        let target = Target {
            layers,
            disks,
            across: None,
        };
        Ok((found.clone(), target))
    }

    /// The layer the storage server writes `volume` to, if it has said so.
    fn written_here(&self, volume: &VolumeName) -> Option<LayerName> {
        self.parts.link.heard.read(|heard| {
            (heard.says_what_it_writes(volume))
                .then(|| writes_to(heard, volume))
                .flatten()
        })
    }

    /// How the machine goes to `target` now, as its storage server says it
    /// writes its disks.
    fn aim(&self, target: &Target) -> Result<Back, Unaimed> {
        let heard = &self.parts.link.heard;
        if !heard.read(|heard| heard.sized) {
            return Err(Unaimed::Yet(String::from(
                "the worker's storage server does not answer",
            )));
        }
        if !heard.read(|heard| heard.rewinds) {
            return Err(Unaimed::Never(String::from(
                "the worker's storage server is of a build that takes no disk back",
            )));
        }
        let state = self.parts.cluster.state();
        let mut disks = Vec::with_capacity(target.disks.len());
        for (volume, to) in &target.disks {
            let Some(live) = self.written_here(volume) else {
                return Err(Unaimed::Yet(format!(
                    "its storage server has not said what it writes {volume} to"
                )));
            };
            if !still_to_freeze(&state, volume, &live).is_empty() {
                return Err(Unaimed::Yet(format!(
                    "its storage server still writes {volume} to a layer that something else was made from since"
                )));
            }
            disks.push(BackDisk {
                volume: volume.clone(),
                live,
                to: to.clone(),
                like: (target.across.as_ref())
                    .map(|across| across.like(volume))
                    .unwrap_or_default(),
            });
        }
        Ok(Back {
            layers: target.layers.clone(),
            disks,
            across: target.across.clone(),
        })
    }

    /// Has the storage server freeze what the cluster already has frozen of
    /// the disks of `target`, and waits for it. The worker does so for every
    /// disk now and then, but not for one of a machine it is busy with, as it
    /// is with this one.
    async fn frozen_as_agreed(&self, target: &Target) -> anyhow::Result<()> {
        let state = self.parts.cluster.state();
        for (volume, _) in &target.disks {
            let Some(here) = self.written_here(volume) else {
                continue;
            };
            let steps = still_to_freeze(&state, volume, &here);
            let Some(last) = steps.last() else {
                continue;
            };
            tracing::info!(%volume, ?steps, "a disk that goes back is frozen first, as the cluster has it");
            let ours = |order: &Order| matches!(order, Order::Freeze { volume: of, live, .. } if of == volume && steps.contains(live));
            while self.parts.link.heard.failure(&ours).is_some() {}
            for live in &steps {
                self.parts.link.order(Order::Freeze {
                    volume: volume.clone(),
                    live: live.clone(),
                    if_written: false,
                });
            }
            self.until_heard(
                FREEZING,
                "its disk to be frozen as the cluster has it",
                ours,
                |heard| writes_to(heard, volume).as_ref() == Some(last),
            )
            .await?;
        }
        Ok(())
    }

    /// Whether `id` can be taken back to a point now, whatever point it is, as
    /// far as this worker knows. Its vmm and its storage server are asked after,
    /// once it is paused.
    fn can_go_back(&self, id: &MachineId) -> Result<(), NotBack> {
        if let Some(why) = self.parts.cluster.held() {
            return Err(no(format!(
                "its worker cannot follow the cluster, so no machine is held still on it: {why}"
            )));
        }
        if let Some(halfway) = (self.running.as_ref()).and_then(|running| running.halfway.as_ref())
        {
            return Err(no(match halfway.goes() {
                true => format!(
                    "the machine is still on its way back to the point {}, and runs on there once it is back",
                    halfway.point
                ),
                false => String::from("the machine is held still, and does not run on yet"),
            }));
        }
        let state = self.parts.cluster.state();
        let found = state
            .machines
            .get(id)
            .ok_or_else(|| no(format!("no such machine {id}")))?;
        if found.moving.is_some() || lock(&self.arriving).contains(id) {
            return Err(no("the machine is moving to another worker"));
        }
        let running = self
            .running
            .as_ref()
            .filter(|running| running.phase == Phase::Running && found.wanted == Phase::Running)
            .ok_or_else(|| no("the machine is not running"))?;
        if let Some((waiting, _)) = state.points.iter().find(|(_, other)| {
            other.of == *id
                && other.kept == Kept::ForCallers
                && other.taken.is_none()
                && !other.failed
        }) {
            return Err(no(format!(
                "a point of the machine, {waiting}, is being taken now"
            )));
        }
        if let Some(why) = alter::change_under_way(&running.has, running.phase, found) {
            return Err(no(why));
        }
        Ok(())
    }

    /// What `point` is for the machine `id`, which can go back now: one it
    /// stands on, or else one it can reach across, with what that needs ready.
    async fn point_for(
        &mut self,
        id: &MachineId,
        point: &PointId,
    ) -> Result<(Machine, Target), NotBack> {
        let why = match self.target(id, point) {
            Ok(stands) => return Ok(stands),
            Err(Unaimed::Never(why)) => why,
            Err(yet) => return Err(yet.into()),
        };
        self.or_across(id, point, why).await
    }

    /// What `point` is for the machine `id`, which `why` keeps from going
    /// there as to one it stands on: ready to be reached across, or `why`.
    async fn or_across(
        &mut self,
        id: &MachineId,
        point: &PointId,
        why: String,
    ) -> Result<(Machine, Target), NotBack> {
        match self.across(id, point).await {
            Ok(ready) => {
                // It ran on meanwhile, and may have been asked to do more.
                self.can_go_back(id)?;
                Ok(ready)
            }
            Err(Unaimed::Never(across) | Unaimed::Yet(across)) => {
                tracing::info!(%id, %point, "the machine does not go to the point in place: {across}");
                Err(NotBack::Elsewhere(why))
            }
        }
    }

    /// Takes `id` back to `point`, in place, and lets it run on.
    pub(super) async fn rewind(
        &mut self,
        id: &MachineId,
        point: &PointId,
    ) -> Result<Rewound, NotBack> {
        let _going = GoingBack::begun(&self.shared, id);
        self.can_go_back(id)?;
        let (found, target) = self.point_for(id, point).await?;
        let (stands, tried) = (target.across.is_none(), Instant::now());
        match self.go(id, point, &found, target).await {
            // Its layers are there, but its vmm began after the point was
            // taken, as one woken from hibernation did, and knows nothing of
            // it: it is given the state the point was saved with.
            Err(NotBack::Elsewhere(why)) if stands => {
                let first = micros(tried);
                let (found, target) = self.or_across(id, point, why).await?;
                let mut went = self.go(id, point, &found, target).await?;
                went.held_still_us += first;
                Ok(went)
            }
            went => went,
        }
    }

    /// Takes `id` to what `target` says `point` is, in place, and lets it run
    /// on.
    async fn go(
        &mut self,
        id: &MachineId,
        point: &PointId,
        found: &Machine,
        target: Target,
    ) -> Result<Rewound, NotBack> {
        (self.frozen_as_agreed(&target).await).map_err(|error| {
            no(format!(
                "its disks are not frozen yet as the cluster has them: {error:#}"
            ))
        })?;
        let back = self.aim(&target)?;
        if self.still.is_none() {
            let still = self.shared.gate.hold(id);
            self.still = Some(still.map_err(|error| no(format!("{error:#}")))?);
        }
        let held = Instant::now();
        let mut orders = self
            .running
            .as_ref()
            .map(|running| running.orders.clone())
            .ok_or_else(|| no("the machine has no vmm on its worker"))?;
        if let Err(status) = orders.pause(vmm::PauseRequest {}).await {
            return Err(no(format!("{:#}", refused("pause")(status))));
        }
        if let Err(status) = orders.rewind(asked(point, &back, true)).await {
            let why = status.message().to_owned();
            return Err(match self.runs_on(id, point, why).await {
                // It cannot go there as it is, whenever it is asked: what may
                // pass, its vmm refuses with another code.
                NotBack::Refused(why) if status.code() == tonic::Code::OutOfRange => {
                    NotBack::Elsewhere(why)
                }
                other => other,
            });
        }
        let disks = Instant::now();
        let gone = match self.disks_back(&back).await {
            Ok(()) => {
                let disks_us = micros(disks);
                (self.memory_back(id, found, point, &back).await)
                    .map(|memory_us| (disks_us, memory_us))
            }
            Err((error, true)) => {
                return Err(self.runs_on(id, point, format!("{error:#}")).await);
            }
            Err((error, false)) => Err(disk_unfinished(&error)),
        };
        let (disks_us, memory_us) = match gone {
            Ok(gone) => gone,
            Err(Unfinished::Ended(why)) => return Err(self.ended_between(id, why).await),
            Err(unfinished) => {
                let why = unfinished.why();
                tracing::warn!(%id, %point, "the machine is halfway back to the point and held still; the rest is done again: {why}");
                if let Some(running) = self.running.as_mut() {
                    running.phase = Phase::Paused;
                    running.halfway = Some(Halfway::to(point, Some(target)));
                }
                match self.finish_by(id, point, held + FINISHING).await {
                    Ok(memory_us) => (micros(disks).saturating_sub(memory_us), memory_us),
                    Err(Unfinished::Ended(why)) => return Err(self.ended_between(id, why).await),
                    Err(unfinished) => {
                        let why = held_on_the_way(point, &unfinished.why());
                        tracing::error!(%id, "{why}");
                        waiting::says(id, waiting::Source::Worker, why.clone());
                        self.report(id, Phase::Paused);
                        return Err(NotBack::Held(why));
                    }
                }
            }
        };
        let (send, guest_resets) = self.reset_tcp_for_rewind(id, point, &found);
        if let Err(status) = orders
            .resume(vmm::ResumeRequest {
                call_off: false,
                send,
            })
            .await
        {
            let error = refused("resume")(status);
            self.stays_paused(id, "taken back to a point", &error);
            return Err(NotBack::Paused(format!(
                "the machine is back at the point, and does not run on yet: {error:#}"
            )));
        }
        for (tap_index, frames) in &guest_resets {
            if let Err(error) = virtax_network::send_guest_frames(*tap_index, frames) {
                tracing::warn!(%id, tap_index, %error, "cannot send TCP resets into the machine");
            }
        }
        if let Some(running) = self.running.as_mut() {
            running.phase = Phase::Running;
        }
        let held_still_us = micros(held);
        self.tell(id, found);
        tracing::info!(%id, %point, held_still_us, disks_us, memory_us, "the machine is back at the point, in place");
        Ok(Rewound {
            held_still_us,
            disks_us,
            memory_us,
        })
    }

    /// Finishes the way back of `id` to `point`, which a worker that ended or
    /// this one left unfinished: the machine is then paused, at the point, and
    /// is resumed as any paused one that is wanted running. An error while it
    /// is not finished: it stays held still, and is looked at again.
    pub(super) async fn finish_left(
        &mut self,
        id: &MachineId,
        point: &PointId,
    ) -> anyhow::Result<()> {
        let _going = GoingBack::begun(&self.shared, id);
        let state = self.parts.cluster.state();
        if (state.machines.get(id)).is_none_or(|machine| machine.wanted == Phase::Stopped) {
            // It is stopped as it is.
            return Ok(());
        }
        if self.still.is_none() {
            self.still = Some(self.shared.gate.hold(id)?);
        }
        if let Some(running) = self.running.as_mut() {
            let halfway = (running.halfway.as_ref()).filter(|halfway| halfway.point == *point);
            match halfway.map(Halfway::goes) {
                Some(true) => {}
                Some(false) => {
                    let untouched = vmm::ResumeRequest {
            call_off: true,
            send: Vec::new(),
        };
                    let resumed = running.orders.resume(untouched).await;
                    resumed.map_err(refused("resume"))?;
                    tracing::info!(%id, %point, "the machine of which nothing went back runs on");
                    running.phase = Phase::Running;
                    running.halfway = None;
                    return Ok(());
                }
                None => {
                    tracing::warn!(%id, %point, "the machine was left on its way back to the point: it is finished");
                    running.halfway = Some(Halfway::to(point, None));
                }
            }
        }
        let why = match self.finish_by(id, point, Instant::now() + FINISHING).await {
            Ok(_) => {
                tracing::info!(%id, %point, "the machine left on its way is back at the point, in place");
                return Ok(());
            }
            Err(Unfinished::Ended(why)) => {
                self.ended_between(id, why).await;
                match self.running.as_ref().map(|running| running.phase) {
                    Some(Phase::Stopped) | None => return Ok(()),
                    Some(_) => String::from("it cannot be finished, and its vmm does not stop it"),
                }
            }
            Err(unfinished) => unfinished.why(),
        };
        anyhow::bail!("{}", held_on_the_way(point, &why))
    }

    /// Tries to finish the way back of `id` to `point` until it is done, `until`
    /// has come, or the machine or this worker is to stop: the microseconds its
    /// memory took. What it answers `Ended` cannot be finished.
    async fn finish_by(
        &mut self,
        id: &MachineId,
        point: &PointId,
        until: Instant,
    ) -> Result<u64, Unfinished> {
        let stopping = self.stopping.clone();
        loop {
            let went = tokio::select! {
                biased;
                () = stopping.cancelled() => {
                    return Err(Unfinished::Yet(String::from("it is wanted stopped")));
                }
                went = tokio::time::timeout_at(until.into(), self.finish(id, point)) => went,
            };
            let went = went.unwrap_or_else(|_| {
                Err(Unfinished::Yet(String::from(
                    "a step of it takes longer than it is waited for",
                )))
            });
            let Some(running) = self.running.as_mut() else {
                return Err(Unfinished::Yet(String::from("it has no vmm here")));
            };
            let unfinished = match went {
                Ok(memory_us) => {
                    running.halfway = None;
                    return Ok(memory_us);
                }
                Err(unfinished) => unfinished,
            };
            if !crate::vmm::listened(&running.socket) {
                return Err(Unfinished::Ended(format!(
                    "its vmm is gone: {}",
                    unfinished.why()
                )));
            }
            let halfway = running
                .halfway
                .get_or_insert_with(|| Halfway::to(point, None));
            match unfinished {
                Unfinished::Ended(why) => return Err(Unfinished::Ended(why)),
                Unfinished::Refused(why) => {
                    let since = *halfway.refused_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= REFUSED_LASTS {
                        return Err(Unfinished::Ended(why));
                    }
                    if Instant::now() + TRIED_AGAIN >= until || self.shared.gate.closed() {
                        return Err(Unfinished::Refused(why));
                    }
                }
                Unfinished::Yet(why) => {
                    halfway.refused_since = None;
                    if Instant::now() + TRIED_AGAIN >= until || self.shared.gate.closed() {
                        return Err(Unfinished::Yet(why));
                    }
                }
            }
            tokio::time::sleep(TRIED_AGAIN).await;
        }
    }

    /// Every step of the way back of `id` to `point`, once: done before or
    /// not, it leaves the same.
    async fn finish(&mut self, id: &MachineId, point: &PointId) -> Result<u64, Unfinished> {
        self.disks_known(id)
            .await
            .map_err(|error| Unfinished::Yet(format!("{error:#}")))?;
        let state = self.parts.cluster.state();
        let halfway = (self.running.as_ref()).and_then(|running| running.halfway.as_ref());
        let known = halfway.and_then(|halfway| halfway.target.clone());
        let (found, mut target) = match (known, state.machines.get(id)) {
            (Some(target), Some(found)) => (found.clone(), target),
            _ => match self.target(id, point) {
                Err(Unaimed::Never(why)) => (self.across(id, point).await).map_err(|unaimed| {
                    match unaimed {
                        Unaimed::Never(across) => Unaimed::Never(format!("{why}; {across}")),
                        yet => yet,
                    }
                })?,
                known => known?,
            },
        };
        let back = loop {
            let halfway = (self.running.as_mut()).and_then(|running| running.halfway.as_mut());
            if let Some(halfway) = halfway {
                halfway.target = Some(target.clone());
            }
            (self.frozen_as_agreed(&target).await)
                .map_err(|error| Unfinished::Yet(format!("{error:#}")))?;
            let back = self.aim(&target)?;
            let mut orders = (self.running.as_ref())
                .map(|running| running.orders.clone())
                .ok_or_else(|| Unfinished::Yet(String::from("it has no vmm here")))?;
            match orders.rewind(asked(point, &back, true)).await {
                Ok(_) => break back,
                // A vmm that began after the point was taken, as in `rewind`.
                Err(status)
                    if status.code() == tonic::Code::OutOfRange && target.across.is_none() =>
                {
                    (_, target) = self.across(id, point).await?;
                }
                Err(status) => return Err(status.into()),
            }
        };
        self.disks_back(&back)
            .await
            .map_err(|(error, _)| disk_unfinished(&error))?;
        self.memory_back(id, &found, point, &back).await
    }

    /// Waits until the storage server has every disk of `id` open, and has
    /// said what it writes each to: one started again opens them anew.
    async fn disks_known(&self, id: &MachineId) -> anyhow::Result<()> {
        let state = self.parts.cluster.state();
        let disks = (state.machines.get(id)).map_or(&[][..], |machine| &machine.disks[..]);
        let known = |heard: &Heard| {
            heard.sized
                && disks.iter().all(|Disk { volume, .. }| {
                    heard.warm.contains(volume) && heard.says_what_it_writes(volume)
                })
        };
        if self.parts.link.heard.read(known) {
            return Ok(());
        }
        let opened = async {
            // What it said before it started again is not taken for its word:
            // no vmm asks for the disks of a machine that is held still.
            for Disk { volume, .. } in disks {
                self.parts.link.heard.open_only_if_said_here(volume);
            }
            self.warm(id, disks).await?;
            self.until_heard(
                TOLD_WARM,
                "its storage server to say what it writes its disks to",
                |_| false,
                known,
            )
            .await
        };
        (tokio::time::timeout(TOLD_WARM, opened).await)
            .unwrap_or_else(|_| anyhow::bail!("its storage server has not opened its disks"))
    }

    /// Has the storage server take every disk of `back` back. What failed,
    /// and whether every disk is as it was.
    async fn disks_back(&self, back: &Back) -> Result<(), (anyhow::Error, bool)> {
        for (at, disk) in back.disks.iter().enumerate() {
            (self.disk_ordered(disk, false).await)
                .map_err(|(error, untouched)| (error, at == 0 && untouched))?;
        }
        Ok(())
    }

    /// Has the storage server take one disk back, or only read `ahead` what it
    /// needs for it. What failed, and whether the server says that the disk is
    /// as it was.
    async fn disk_ordered(
        &self,
        disk: &BackDisk,
        ahead: bool,
    ) -> Result<(), (anyhow::Error, bool)> {
        let BackDisk {
            volume,
            live,
            to,
            like,
        } = disk;
        let heard = &self.parts.link.heard;
        let before =
            |order: &Order| matches!(order, Order::Rewind { volume: of, .. } if of == volume);
        while heard.failure(&before).is_some() {}
        // An order for the same disk that another worker, or this one, gave
        // before may be answered first: only the answer to this one says that
        // none is still to come.
        let this = fresh(&volume.0);
        self.parts.link.order(Order::Rewind {
            volume: volume.clone(),
            live: live.clone(),
            to: to.clone(),
            like: like.clone(),
            ahead,
            asked: this.clone(),
        });
        self.until_heard(
            FREEZING,
            "its disk to go back",
            |order| matches!(order, Order::Rewind { asked, .. } if *asked == this),
            |heard| heard.rewound.get(volume) == Some(&this),
        )
        .await
        .map_err(|error| {
            // Only the storage server knows whether the disk went back. It may
            // have, when it failed on the way, ended before it answered or gave
            // no answer at all.
            let refused = heard.read(|heard| heard.not_rewound.get(volume) == Some(&this));
            (error, refused)
        })
    }

    /// Has the vmm of `id` take its memory, processors and devices back, its
    /// disks being there: the microseconds it took.
    async fn memory_back(
        &mut self,
        id: &MachineId,
        found: &Machine,
        point: &PointId,
        back: &Back,
    ) -> Result<u64, Unfinished> {
        let started = Instant::now();
        let mut orders = (self.running.as_ref())
            .map(|running| running.orders.clone())
            .ok_or_else(|| Unfinished::Yet(String::from("it has no vmm here")))?;
        let busy = orders.rewind(asked(point, back, false)).await?.into_inner();
        let took = micros(started);
        self.told_anew(id, found, busy.boots);
        if let Some(running) = self.running.as_mut() {
            running.of_another |= back.across.is_some();
        }
        Ok(took)
    }

    /// Lets `id`, paused and with nothing of it changed, run on, and answers
    /// why it did not go back.
    async fn runs_on(&mut self, id: &MachineId, point: &PointId, why: String) -> NotBack {
        let Some(running) = self.running.as_mut() else {
            return no(why);
        };
        let untouched = vmm::ResumeRequest {
            call_off: true,
            send: Vec::new(),
        };
        if let Err(status) = running.orders.resume(untouched).await {
            let error = refused("resume")(status);
            running.halfway = Some(Halfway {
                called_off: true,
                ..Halfway::to(point, None)
            });
            self.stays_paused(id, "held still to go back to a point", &error);
            return NotBack::Paused(format!(
                "{why}; nothing of the machine went back, and it does not run on yet: {error:#}"
            ));
        }
        no(why)
    }

    /// Ends `id`, of which a part went back and a part did not, or may not
    /// have: it never runs on so. Each of its disks is at the point or as it
    /// was, and the storage server may still be at it. Its vmm says why it
    /// ended, and the machine does once it is stopped; a vmm that does not end
    /// it now does not resume it, and is asked again at the next look.
    async fn ended_between(&mut self, id: &MachineId, why: String) -> NotBack {
        let why = format!(
            "going back to a point failed after a part of the machine had gone back or may have, so it was ended: {why}"
        );
        tracing::error!(%id, "{why}");
        if let Some(running) = self.running.as_mut() {
            running.halfway = None;
            let ended = running
                .orders
                .stop(vmm::StopRequest {
                    grace: None,
                    why: Some(why.clone()),
                })
                .await;
            if let Err(status) = &ended {
                tracing::error!(%id, "the vmm of a machine that did not go back whole does not say it ended it; the machine is not resumed: {}", status.message());
            }
            let ended = ended.ok().map(tonic::Response::into_inner);
            running.phase = (ended.as_ref())
                .and_then(|busy| phase(busy.phase).ok())
                .unwrap_or(Phase::Paused);
            if let Some(busy) = ended {
                (self.why_ended, self.faulted) = (busy.why_ended, busy.faulted);
            }
        }
        NotBack::Ended(why)
    }

    /// What init was told since the point it never heard: it is told all of
    /// it again, and its guest services that they start from a point, as in a
    /// machine made from one.
    pub(super) fn told_anew(&mut self, id: &MachineId, found: &Machine, boots: u64) {
        use virtax_init_proto::init::Hook::AfterStartFromPoint;
        let holds = self
            .shared
            .guests
            .hear(found.begin.as_deref(), AfterStartFromPoint);
        let Some(running) = self.running.as_mut() else {
            return;
        };
        running.boots = boots;
        running.telling = None;
        running.begun = Arc::new(AtomicBool::new(true));
        running.told_begin = Arc::default();
        running.library_checked = Arc::default();
        running.ends = None;
        running.given = Given::default();
        running.after = After::default();
        if found.begin.is_some() {
            running.after.send_replace(Moment::Waiting {
                moment: AfterStartFromPoint,
                since: Instant::now(),
                holds,
            });
        }
        tracing::debug!(%id, "init is told again what it was told since the point");
    }

    /// Records the TCP flow snapshot of `id` at `point` while paused.
    pub(super) fn finish_tcp_point(
        &mut self,
        id: &MachineId,
        point: &PointId,
        found: &Machine,
        kept_points: &[String],
        captured_ns: u64,
    ) {
        let Some(network) = self.shared.parts.network.as_ref() else {
            return;
        };
        let mut flows = HashMap::new();
        {
            let mut network = network.lock().expect("the network is not poisoned");
            for net in &found.shape.nets {
                let tap_str =
                    crate::vmm::tap_name(&self.shared.parts.paths.taps, &id.0, &net.name.0);
                let Ok(tap_name) = tap_str.parse::<virtax_network::TapName>() else {
                    continue;
                };
                let Some(tap_index) = network.tap_index(&tap_name) else {
                    continue;
                };
                match network.tcp_flows(tap_index) {
                    Ok(found_flows) => {
                        for (key, flow) in found_flows {
                            flows.insert(key, flow);
                        }
                    }
                    Err(error) => {
                        tracing::warn!(%id, tap = %tap_name, %error, "cannot read TCP flows at capture");
                    }
                }
            }
        }
        if let Some(running) = self.running.as_mut() {
            running
                .tcp_points
                .retain(|kept, _| kept == point || kept_points.iter().any(|name| name == &kept.0));
            running.tcp_points.insert(
                point.clone(),
                TcpPoint {
                    captured_ns,
                    flows,
                    dead_in_guest: HashMap::new(),
                },
            );
        }
    }

    /// Builds active RST frames for every TCP connection of `id` that moved on
    /// since `point` (caller-bound frames to inject via the VMM on tap ingress,
    /// and guest-bound frames to send via AF_PACKET on tap egress) and marks
    /// those flows RESETTING in the BPF map so stale post-rewind guest packets
    /// are reflected back as RSTs.
    fn reset_tcp_for_rewind(
        &mut self,
        id: &MachineId,
        point: &PointId,
        found: &Machine,
    ) -> (Vec<vmm::TapFrame>, Vec<(u32, Vec<[u8; 54]>)>) {
        use virtax_network::{TcpFlowKey, hardware, tcp_flow, tcp_rst_frame};

        let Some(network) = self.shared.parts.network.as_ref().map(Arc::clone) else {
            return (Vec::new(), Vec::new());
        };
        let mut caller_frames = Vec::new();
        let mut guest_frames: Vec<(u32, Vec<[u8; 54]>)> = Vec::new();
        let mut to_mark: Vec<TcpFlowKey> = Vec::new();
        let mut newly_dead: Vec<(TcpFlowKey, (u32, Option<u32>), bool)> = Vec::new();

        let (gateway_mac, taps_live) = {
            let mut network = network.lock().expect("the network is not poisoned");
            let gw = hardware(network.gateway().octets());
            let mut per_tap = Vec::new();
            for net in &found.shape.nets {
                let tap_str =
                    crate::vmm::tap_name(&self.shared.parts.paths.taps, &id.0, &net.name.0);
                let Ok(tap_name) = tap_str.parse::<virtax_network::TapName>() else {
                    continue;
                };
                let Some(tap_index) = network.tap_index(&tap_name) else {
                    continue;
                };
                match network.tcp_flows(tap_index) {
                    Ok(live) => per_tap.push((tap_str, tap_index, live)),
                    Err(error) => {
                        tracing::warn!(%id, tap = %tap_name, %error, "cannot read TCP flows at rewind");
                    }
                }
            }
            (gw, per_tap)
        };

        let pt_snapshot = self
            .running
            .as_ref()
            .and_then(|running| running.tcp_points.get(point))
            .cloned();

        for (tap_str, tap_index, live) in taps_live {
            let mut tap_guest: Vec<[u8; 54]> = Vec::new();
            let mut guest_sent: HashSet<TcpFlowKey> = HashSet::new();

            for (key, flow) in live {
                let already_reset = flow.flags & tcp_flow::RESETTING != 0;
                match &pt_snapshot {
                    Some(pt) => {
                        let saved = pt.flows.get(&key);
                        let moved = match saved {
                            Some(s) => {
                                flow.moved_ns > pt.captured_ns
                                    || flow.m_seq != s.m_seq
                                    || flow.c_seq != s.c_seq
                                    || ((flow.flags ^ s.flags)
                                        & (tcp_flow::SAW_SYN | tcp_flow::SAW_RST))
                                        != 0
                            }
                            None => flow.moved_ns > pt.captured_ns,
                        };
                        if !moved {
                            continue;
                        }
                        if !already_reset {
                            let machine_mac = hardware(key.machine);
                            let (c1, c2) = caller_rst_seqs(&flow);
                            for seq in [c1, c2].into_iter().flatten() {
                                let frame = tcp_rst_frame(
                                    machine_mac,
                                    gateway_mac,
                                    key.machine,
                                    key.caller,
                                    key.machine_port,
                                    key.caller_port,
                                    seq,
                                );
                                caller_frames.push(vmm::TapFrame {
                                    tap: tap_str.clone(),
                                    frame: frame.to_vec(),
                                });
                            }
                        }
                        let guest_seqs = match saved {
                            Some(s) => guest_rst_seqs(s),
                            None if flow.flags & tcp_flow::SAW_SYN == 0 => {
                                Some((flow.first_c_seq, None))
                            }
                            None => None,
                        };
                        if let Some((g1, g2)) = guest_seqs {
                            let machine_mac = hardware(key.machine);
                            for seq in [Some(g1), g2].into_iter().flatten() {
                                tap_guest.push(tcp_rst_frame(
                                    gateway_mac,
                                    machine_mac,
                                    key.caller,
                                    key.machine,
                                    key.caller_port,
                                    key.machine_port,
                                    seq,
                                ));
                            }
                            guest_sent.insert(key);
                            let existed_before_tracking =
                                saved.is_none() && flow.flags & tcp_flow::SAW_SYN == 0;
                            newly_dead.push((key, (g1, g2), existed_before_tracking));
                        }
                        to_mark.push(key);
                    }
                    None => {
                        if flow.moved_ns == 0 && !already_reset {
                            continue;
                        }
                        let machine_mac = hardware(key.machine);
                        if !already_reset {
                            let (c1, c2) = caller_rst_seqs(&flow);
                            for seq in [c1, c2].into_iter().flatten() {
                                let frame = tcp_rst_frame(
                                    machine_mac,
                                    gateway_mac,
                                    key.machine,
                                    key.caller,
                                    key.machine_port,
                                    key.caller_port,
                                    seq,
                                );
                                caller_frames.push(vmm::TapFrame {
                                    tap: tap_str.clone(),
                                    frame: frame.to_vec(),
                                });
                            }
                        }
                        if flow.flags & tcp_flow::SAW_SYN == 0 {
                            let g1 = flow.first_c_seq;
                            let g2 = (flow.flags & tcp_flow::HAS_M_ACK != 0 && flow.m_ack != g1)
                                .then_some(flow.m_ack);
                            for seq in [Some(g1), g2].into_iter().flatten() {
                                tap_guest.push(tcp_rst_frame(
                                    gateway_mac,
                                    machine_mac,
                                    key.caller,
                                    key.machine,
                                    key.caller_port,
                                    key.machine_port,
                                    seq,
                                ));
                            }
                        }
                        to_mark.push(key);
                    }
                }
            }

            if let Some(pt) = &pt_snapshot {
                for (&key, &(g1, g2)) in &pt.dead_in_guest {
                    if key.tap != tap_index || guest_sent.contains(&key) {
                        continue;
                    }
                    let machine_mac = hardware(key.machine);
                    for seq in [Some(g1), g2].into_iter().flatten() {
                        tap_guest.push(tcp_rst_frame(
                            gateway_mac,
                            machine_mac,
                            key.caller,
                            key.machine,
                            key.caller_port,
                            key.machine_port,
                            seq,
                        ));
                    }
                    to_mark.push(key);
                }
            }

            if !tap_guest.is_empty() {
                guest_frames.push((tap_index, tap_guest));
            }
        }

        if let Some(running) = self.running.as_mut() {
            for (dead_key, seqs, existed_before_tracking) in newly_dead {
                for (other_id, other_pt) in &mut running.tcp_points {
                    if other_id == point {
                        other_pt.dead_in_guest.entry(dead_key).or_insert(seqs);
                    } else if let Some(other_saved) = other_pt.flows.get(&dead_key) {
                        if let Some(other_seqs) = guest_rst_seqs(other_saved) {
                            other_pt.dead_in_guest.entry(dead_key).or_insert(other_seqs);
                        }
                    } else if existed_before_tracking {
                        other_pt.dead_in_guest.entry(dead_key).or_insert(seqs);
                    }
                }
            }
        }

        if !to_mark.is_empty() {
            let mut network = network.lock().expect("the network is not poisoned");
            if let Err(error) = network.mark_tcp_resetting(&to_mark) {
                tracing::warn!(%id, %error, "cannot mark reset TCP flows in BPF map");
            }
        }

        tracing::debug!(
            %id,
            %point,
            caller_rsts = caller_frames.len(),
            guest_rsts = guest_frames.iter().map(|(_, f)| f.len()).sum::<usize>(),
            marked = to_mark.len(),
            "TCP resets prepared for rewind"
        );
        (caller_frames, guest_frames)
    }
}

/// Attaches TCP flow tracking to each tap of `id` once the machine is paused
/// for a kept point, and returns the monotonic timestamp of the hold.
pub(super) fn begin_tcp_point<C, P>(
    shared: &super::Shared<C, P>,
    id: &MachineId,
    found: &Machine,
) -> u64 {
    if let Some(network) = shared.parts.network.as_ref() {
        let mut network = network.lock().expect("the network is not poisoned");
        for net in &found.shape.nets {
            let tap_str = crate::vmm::tap_name(&shared.parts.paths.taps, &id.0, &net.name.0);
            let Ok(tap_name) = tap_str.parse::<virtax_network::TapName>() else {
                continue;
            };
            if let Err(error) = network.track_tcp(&tap_name) {
                tracing::warn!(%id, tap = %tap_name, %error, "cannot attach TCP rewind tracking to tap");
            }
        }
    }
    virtax_network::monotonic_ns()
}

fn caller_rst_seqs(flow: &virtax_network::TcpFlow) -> (Option<u32>, Option<u32>) {
    use virtax_network::tcp_flow;
    let primary = if flow.flags & tcp_flow::HAS_M != 0 {
        Some(flow.m_seq)
    } else if flow.flags & tcp_flow::HAS_C_ACK != 0 {
        Some(flow.c_ack)
    } else {
        None
    };
    let secondary = if flow.flags & tcp_flow::HAS_C_ACK != 0 && Some(flow.c_ack) != primary {
        Some(flow.c_ack)
    } else {
        None
    };
    (primary, secondary)
}

fn guest_rst_seqs(saved: &virtax_network::TcpFlow) -> Option<(u32, Option<u32>)> {
    use virtax_network::tcp_flow;
    let primary = if saved.flags & tcp_flow::HAS_M_ACK != 0 {
        Some(saved.m_ack)
    } else if saved.flags & tcp_flow::HAS_C != 0 {
        Some(saved.c_seq)
    } else if saved.flags & tcp_flow::SAW_SYN == 0 {
        Some(saved.first_c_seq)
    } else {
        None
    }?;
    let secondary = if saved.flags & tcp_flow::HAS_C != 0 && saved.c_seq != primary {
        Some(saved.c_seq)
    } else {
        None
    };
    Some((primary, secondary))
}

fn micros(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_micros()).unwrap_or(u64::MAX)
}
