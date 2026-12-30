//! The way of a machine, in place, to a point it does not stand on: one of
//! another machine begun from the same point as itself, or one of its own from
//! before it was started from another point. Also to one it stands on whose
//! state its vmm does not have, as after a hibernation: then nothing is copied.
//!
//! The two share layers, of the memory and of each disk, up to where they
//! parted. The machine goes back to the last of those, as it goes to a point
//! of its own, and what the other had written from there to its point is laid
//! over it: by the storage server into the disk's live layer, by the vmm into
//! the memory. So the machine keeps its own layers, and every point it could go
//! to before.
//!
//! What that needs is got ready while the machine still runs. The point's
//! memory is made beside it, out of the point's layers, for the vmm to copy
//! from, and the storage server reads ahead what the disks lack. Whatever does
//! not fit, or is too much to hold a machine still for, is found then, with
//! nothing of the machine changed.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::ensure;
use virtax_vmm as vmm;

use super::{BackDisk, Target, Unaimed, no_way};
use crate::names::*;
use crate::state::{Kept, Machine, Region, Saved};
use crate::work::{Cluster, Hand, HeldRegion, Processes, Shared, blocking, durable, fresh, lock};

/// The most memory copied while a machine is held still. One that needs more is
/// started from the point instead, which copies nothing.
const ACROSS_MOST: u64 = 512 << 20;

/// What a machine takes from a point it does not stand on, ready to be taken.
#[derive(Debug)]
pub(super) struct Across {
    state: Saved,
    beside: Beside,
    /// Where the point's memory may differ from the machine's once that is back
    /// at the last layers they share: from which byte, how many.
    runs: Vec<(u64, u64)>,
    /// The layers each disk had at the point.
    like: BTreeMap<VolumeName, Vec<LayerName>>,
}

impl Across {
    pub(super) fn like(&self, volume: &VolumeName) -> Vec<LayerName> {
        self.like.get(volume).cloned().unwrap_or_default()
    }

    pub(super) fn asked(&self) -> vmm::Across {
        vmm::Across {
            state: self.state.0.clone(),
            memory: self.beside.memory.clone(),
            runs: (self.runs.iter())
                .map(|(start, size)| vmm::Run {
                    start: *start,
                    size: *size,
                })
                .collect(),
        }
    }
}

/// A memory that reads as a point's, which nothing runs on: its regions are
/// kept as left over, and removed as those are once this is dropped.
#[derive(Debug)]
struct Beside {
    memory: String,
    regions: Vec<RegionName>,
    crossing: Arc<Mutex<BTreeSet<RegionName>>>,
}

impl Drop for Beside {
    fn drop(&mut self) {
        let mut crossing = lock(&self.crossing);
        for region in &self.regions {
            crossing.remove(region);
        }
    }
}

/// Where the machine and the point part.
#[derive(Debug)]
struct Parting {
    /// The regions of the point's memory.
    regions: Vec<Region>,
    /// The last layer of each that the machine's has too, and those over it.
    memory: Vec<(MemoryLayerName, Vec<MemoryLayerName>)>,
    like: BTreeMap<VolumeName, Vec<LayerName>>,
}

/// The last layer of `then` that `now` has too, and the ones over it.
fn parted<L: Clone + PartialEq>(now: &[L], then: &[L]) -> Option<(L, Vec<L>)> {
    let last = then.iter().rposition(|layer| now.contains(layer))?;
    Some((then[last].clone(), then[last + 1..].to_vec()))
}

/// `runs` in order, those that touch or overlap made one.
fn joined(mut runs: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    runs.sort_unstable();
    let mut joined: Vec<(u64, u64)> = Vec::new();
    for (from, bytes) in runs {
        match joined.last_mut() {
            Some((start, size)) if from <= *start + *size => {
                *size = (*size).max(from + bytes - *start);
            }
            _ => joined.push((from, bytes)),
        }
    }
    joined
}

impl<C: Cluster, P: Processes> Hand<C, P> {
    /// Gets ready what `id` needs to go to `point`, on which it does not stand,
    /// in place. The machine may run meanwhile, and nothing of it changes.
    pub(super) async fn across(
        &mut self,
        id: &MachineId,
        point: &PointId,
    ) -> Result<(Machine, Target), Unaimed> {
        let yet = |error: anyhow::Error| Unaimed::Yet(format!("{error:#}"));
        let started = Instant::now();
        let (sized, like) = (self.parts.link.heard).read(|heard| (heard.sized, heard.rewinds_like));
        if !sized {
            return Err(Unaimed::Yet(String::from(
                "the worker's storage server does not answer",
            )));
        }
        if !like {
            return no_way(
                "the worker's storage server is of a build that copies from no other disk",
            );
        }
        let (found, parting) = self.parting(id, point)?;
        let layers: BTreeSet<MemoryLayerName> = (parting.regions.iter())
            .flat_map(|region| region.layers.iter().cloned())
            .collect();
        let layers: Vec<MemoryLayerName> = layers.into_iter().collect();
        self.bring(None, &layers).await.map_err(yet)?;
        let state = self.fetch_whole(None, point).await.map_err(yet)?;
        let shared = Arc::clone(&self.shared);
        let of = id.clone();
        let (parting, laid) = blocking(move || {
            let laid = shared.beside(&of, &parting);
            (parting, laid)
        })
        .await;
        let (beside, runs) = laid.map_err(|error| Unaimed::Never(format!("{error:#}")))?;
        for (volume, like) in &parting.like {
            self.read_ahead(volume, like).await?;
        }
        let bytes: u64 = runs.iter().map(|(_, bytes)| bytes).sum();
        tracing::info!(%id, %point, bytes, runs = runs.len(), took_us = started.elapsed().as_micros(), "what the machine takes from a point it does not stand on is ready");
        Ok((
            found,
            Target {
                layers: (parting.memory.iter())
                    .map(|(last, _)| last.clone())
                    .collect(),
                disks: parting
                    .like
                    .keys()
                    .map(|volume| (volume.clone(), None))
                    .collect(),
                across: Some(Arc::new(Across {
                    state,
                    beside,
                    runs,
                    like: parting.like,
                })),
            },
        ))
    }

    /// Where the machine `id` as it is now and `point` part, as the cluster
    /// records both.
    fn parting(&self, id: &MachineId, point: &PointId) -> Result<(Machine, Parting), Unaimed> {
        let state = self.parts.cluster.state();
        let Some(found) = state.machines.get(id) else {
            return no_way(format!("no such machine {id}"));
        };
        let known = (state.points.get(point)).filter(|known| known.kept == Kept::ForCallers);
        let Some(taken) = known.and_then(|known| known.taken.as_ref()) else {
            return no_way(format!("no such point {point} is kept"));
        };
        let now = (lock(&self.held).0.get(id))
            .map(|held| held.regions.clone())
            .unwrap_or_default();
        if now.iter().any(|region| region.unsure) {
            return Err(Unaimed::Yet(String::from(
                "the worker does not know all the layers of the machine's memory",
            )));
        }
        let alike =
            |(now, then): (&HeldRegion, &Region)| (now.at, now.size) == (then.at, then.size);
        if now.is_empty()
            || now.len() != taken.memory.len()
            || !now.iter().zip(&taken.memory).all(alike)
        {
            return no_way("it has not the memory the point has");
        }
        let memory: Option<Vec<_>> = (now.iter().zip(&taken.memory))
            .map(|(now, then)| parted(&now.under, &then.layers))
            .collect();
        let Some(memory) = memory else {
            return no_way("its memory shares no layer with the point's");
        };
        if found.disks.len() != taken.disks.len() {
            return no_way("it has not the disks the point has");
        }
        let mut like = BTreeMap::new();
        for disk in &found.disks {
            let then = (taken.disks.iter())
                .find(|then| then.name == disk.name)
                .and_then(|then| state.volumes.get(&then.volume));
            let (Some(now), Some(then)) = (state.volumes.get(&disk.volume), then) else {
                return no_way("it has not the disks the point has");
            };
            if now.size != then.size {
                return no_way(format!(
                    "the disk {} is not of the size it has at the point",
                    disk.volume
                ));
            }
            // An image's layer is shared by every disk made from the image,
            // whatever machine has it.
            let shared = parted(&now.frozen, &then.frozen)
                .is_some_and(|(last, _)| !state.images.contains(&last));
            if !shared {
                return no_way(format!(
                    "the disk {} shares no layer with the point's",
                    disk.volume
                ));
            }
            like.insert(disk.volume.clone(), then.frozen.clone());
        }
        let regions = taken.memory.clone();
        Ok((
            found.clone(),
            Parting {
                regions,
                memory,
                like,
            },
        ))
    }

    /// Has the storage server read what `volume` lacks to be as the layers
    /// `like` are, and refuse it now if it is too much.
    async fn read_ahead(&self, volume: &VolumeName, like: &[LayerName]) -> Result<(), Unaimed> {
        let Some(live) = self.written_here(volume) else {
            return Err(Unaimed::Yet(format!(
                "its storage server has not said what it writes {volume} to"
            )));
        };
        let disk = BackDisk {
            volume: volume.clone(),
            live,
            to: None,
            like: like.to_vec(),
        };
        self.disk_ordered(&disk, true)
            .await
            .map_err(|(error, _)| Unaimed::Yet(format!("{error:#}")))
    }
}

impl<C: Cluster, P: Processes> Shared<C, P> {
    /// Makes a memory that reads as the point `parting` was found for, beside
    /// that of the machine `id`, and says where the two may differ once the
    /// machine's is back where they part.
    fn beside(
        &self,
        id: &MachineId,
        parting: &Parting,
    ) -> anyhow::Result<(Beside, Vec<(u64, u64)>)> {
        let mut runs = Vec::new();
        for (region, (_, over)) in parting.regions.iter().zip(&parting.memory) {
            for layer in over {
                let holds = self.parts.memory.holds(layer)?;
                runs.extend((holds.into_iter()).map(|(from, bytes)| (region.at + from, bytes)));
            }
        }
        let runs = joined(runs);
        let bytes: u64 = runs.iter().map(|(_, bytes)| bytes).sum();
        ensure!(
            bytes <= ACROSS_MOST,
            "its memory is {bytes} bytes from the point's: at most {ACROSS_MOST} are copied while a machine is held still"
        );
        let mut beside = Beside {
            memory: fresh("virtax-across"),
            regions: Vec::new(),
            crossing: Arc::clone(&self.crossing),
        };
        for region in &parting.regions {
            let own = MemoryLayerName::from(fresh(&id.0));
            let made = (self.parts.memory).create(region.size, &region.layers, &own)?;
            lock(&self.crossing).insert(made.name.clone());
            beside.regions.push(made.name.clone());
            let held = HeldRegion {
                name: made.name,
                at: region.at,
                size: region.size,
                under: made.under,
                own: made.own,
                unsure: false,
            };
            self.leave_over(id, &held, durable::Keeping::Synced);
            (self.parts.memory).map(&held.name, &beside.memory, region.at)?;
        }
        Ok((beside, runs))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_chains_part_at_the_last_layer_both_have() {
        let parted = |now: &[&'static str], then: &[&'static str]| parted(now, then);
        assert_eq!(
            parted(&["a", "b", "c"], &["a", "b", "x", "y"]),
            Some(("b", vec!["x", "y"]))
        );
        assert_eq!(parted(&["a", "b"], &["a"]), Some(("a", vec![])));
        assert_eq!(parted(&["a", "b"], &["x", "y"]), None);
        assert_eq!(parted(&[], &["x"]), None);
    }

    #[test]
    fn runs_that_touch_or_overlap_are_one() {
        assert_eq!(
            joined(vec![(40, 10), (0, 10), (10, 5), (12, 1), (60, 5), (45, 10)]),
            [(0, 15), (40, 15), (60, 5)]
        );
        assert!(joined(Vec::new()).is_empty());
    }
}
