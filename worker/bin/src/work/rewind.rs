//! A machine taken back, in place, to the last point its caller took of it:
//! the machine stays, with its id, its addresses, its ports and its vmm; what
//! it holds in memory, in its processors and devices and on its disks is what
//! it held at the point.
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
//! refused the first disk with nothing changed. From there on nothing is
//! refused any more: a machine that did not go back whole, or of which that is
//! not known, is ended and says so, as its memory may not be the memory of its
//! disks.
//!
//! The vmm keeps that too, for this worker may end on the way: from the answer
//! in 1 until 3 is done it resumes the machine only when told that nothing of
//! it went back. The next worker that finds a machine so ends it
//! ([`Hand::look`]).

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use virtax_vmm as vmm;

use super::{
    After, Cluster, FREEZING, Given, Hand, Moment, Processes, alter, lock, phase, refused,
};
use crate::link::{Heard, Order};
use crate::names::*;
use crate::state::{Kept, Machine, Phase};

/// What a machine that runs here can be taken back to: the last point its
/// caller took of it, for as long as nothing else was saved of it.
#[derive(Debug, Clone)]
pub(super) struct Back {
    pub(super) point: PointId,
    /// The layer each region of its memory writes since the point.
    pub(super) regions: Vec<(RegionName, MemoryLayerName)>,
    pub(super) disks: Vec<BackDisk>,
    /// What its vmm held for it at the point.
    pub(super) has: alter::Has,
}

/// A disk at the point: the layer its writes go to since, and its size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BackDisk {
    pub(super) volume: VolumeName,
    pub(super) live: LayerName,
    pub(super) size: u64,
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
    /// Part of it had gone back: it was ended.
    Ended(String),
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

impl<C: Cluster, P: Processes> Hand<C, P> {
    /// Whether `id` can be taken back to `point`, as far as this worker
    /// knows, with what it needs for it. Its vmm and its storage server are
    /// asked after, once it is paused.
    fn can_go_back(&self, id: &MachineId, point: &PointId) -> Result<(Machine, Back), NotBack> {
        if let Some(why) = self.parts.cluster.held() {
            return Err(no(format!(
                "its worker cannot follow the cluster, so no machine is held still on it: {why}"
            )));
        }
        let state = self.parts.cluster.state();
        let found = state
            .machines
            .get(id)
            .ok_or_else(|| no(format!("no such machine {id}")))?;
        let known = state
            .points
            .get(point)
            .filter(|known| known.kept == Kept::ForCallers)
            .ok_or_else(|| no(format!("no such point {point}")))?;
        if known.of != *id {
            return Err(no(format!(
                "the point {point} is of the machine {}, not of this one: make a machine from it instead",
                known.of
            )));
        }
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
        }) && waiting != point
        {
            return Err(no(format!(
                "a point of the machine, {waiting}, is being taken now"
            )));
        }
        let back = running
            .back
            .as_ref()
            .filter(|back| back.point == *point)
            .ok_or_else(|| {
                no(format!(
                    "the machine's memory no longer stands on the point {point}: a machine goes back only to the last point taken of it, and only while it has not moved, hibernated or started again since, and its worker's program has not either"
                ))
            })?;
        if let Some(why) = alter::change_under_way(&running.has, running.phase, found) {
            return Err(no(why));
        }
        if running.has != back.has {
            return Err(no(
                "the machine's processors, memory, disks or nets are not those it had at the point",
            ));
        }
        for disk in &back.disks {
            let size = state.volumes.get(&disk.volume).map(|volume| volume.size);
            if size != Some(disk.size) {
                return Err(no(format!(
                    "the disk {} is not of the size it had at the point",
                    disk.volume
                )));
            }
        }
        let heard = &self.parts.link.heard;
        if !heard.read(|heard| heard.rewinds) {
            return Err(no(
                "the worker's storage server is of a build that takes no disk back",
            ));
        }
        // The cluster may have frozen a disk for a copy that its storage server
        // has still to freeze: the copy reads the layer written now, and that
        // layer must not go back.
        let agreed = |volume: &VolumeName| state.volumes.get(volume)?.live.as_ref();
        if let Some(disk) = back.disks.iter().find(|disk| {
            agreed(&disk.volume) != Some(&disk.live)
                || heard.read(|heard| writes_to(heard, &disk.volume)).as_ref() != Some(&disk.live)
        }) {
            return Err(no(format!(
                "the disk {} has been frozen since the point",
                disk.volume
            )));
        }
        let stands = lock(&self.held).0.get(id).is_some_and(|held| {
            held.regions.len() == back.regions.len()
                && held
                    .regions
                    .iter()
                    .zip(&back.regions)
                    .all(|(region, (name, own))| {
                        !region.unsure && region.name == *name && region.own == *own
                    })
        });
        if !stands {
            return Err(no("the machine's memory has been frozen since the point"));
        }
        Ok((found.clone(), back.clone()))
    }

    /// Takes `id` back to `point`, in place, and lets it run on.
    pub(super) async fn rewind(
        &mut self,
        id: &MachineId,
        point: &PointId,
    ) -> Result<Rewound, NotBack> {
        let (found, back) = self.can_go_back(id, point)?;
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
        let asked = |only_check| vmm::RewindRequest {
            point: point.0.clone(),
            only_check,
        };
        if let Err(status) = orders.rewind(asked(true)).await {
            return Err(self.runs_on(id, status.message().to_owned()).await);
        }
        let disks = Instant::now();
        if let Err((error, untouched)) = self.disks_back(&back).await {
            let why = format!("{error:#}");
            return Err(match untouched {
                true => self.runs_on(id, why).await,
                false => self.ended_between(id, why).await,
            });
        }
        let disks_us = micros(disks);
        let memory = Instant::now();
        let busy = match orders.rewind(asked(false)).await {
            Ok(busy) => busy.into_inner(),
            Err(status) => {
                return Err(self.ended_between(id, status.message().to_owned()).await);
            }
        };
        let memory_us = micros(memory);
        self.told_anew(id, &found, busy.boots);
        if let Err(status) = orders.resume(vmm::ResumeRequest::default()).await {
            let error = refused("resume")(status);
            self.stays_paused(id, "taken back to a point", &error);
            return Err(NotBack::Paused(format!(
                "the machine is back at the point, and does not run on yet: {error:#}"
            )));
        }
        let held_still_us = micros(held);
        self.tell(id, &found);
        tracing::info!(%id, %point, held_still_us, disks_us, memory_us, "the machine is back at the point, in place");
        Ok(Rewound {
            held_still_us,
            disks_us,
            memory_us,
        })
    }

    /// Has the storage server take every disk of `back` back. What failed,
    /// and whether every disk is as it was.
    async fn disks_back(&self, back: &Back) -> Result<(), (anyhow::Error, bool)> {
        let heard = &self.parts.link.heard;
        for (at, BackDisk { volume, live, .. }) in back.disks.iter().enumerate() {
            let this =
                |order: &Order| matches!(order, Order::Rewind { volume: of, .. } if of == volume);
            while heard.failure(&this).is_some() {}
            self.parts.link.order(Order::Rewind {
                volume: volume.clone(),
                live: live.clone(),
            });
            self.until_heard(FREEZING, "its disk to go back", this, |heard| {
                heard.rewound.get(volume) == Some(live)
            })
            .await
            .map_err(|error| {
                // Only the storage server knows whether the disk went back. It
                // may have, when it failed on the way, ended before it
                // answered or gave no answer at all.
                let untouched = at == 0 && heard.read(|heard| heard.not_rewound.contains(volume));
                (error, untouched)
            })?;
        }
        Ok(())
    }

    /// Lets `id`, paused and with nothing of it changed, run on, and answers
    /// why it did not go back.
    async fn runs_on(&mut self, id: &MachineId, why: String) -> NotBack {
        let Some(running) = self.running.as_mut() else {
            return no(why);
        };
        let untouched = vmm::ResumeRequest { call_off: true };
        if let Err(status) = running.orders.resume(untouched).await {
            let error = refused("resume")(status);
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
            running.back = None;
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
            running.phase = ended
                .ok()
                .and_then(|busy| phase(busy.into_inner().phase).ok())
                .unwrap_or(Phase::Paused);
        }
        NotBack::Ended(why)
    }

    /// What init was told since the point it never heard: it is told all of
    /// it again, and its guest services that they start from a point, as in a
    /// machine made from one.
    fn told_anew(&mut self, id: &MachineId, found: &Machine, boots: u64) {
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
}

fn micros(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_micros()).unwrap_or(u64::MAX)
}
