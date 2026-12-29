//! The layers of a disk that its machine passed over when it went back to an
//! earlier point: once every point they were kept for is gone, nothing reads
//! them any more, and the record is told to take them out of every chain, as
//! it takes out one that holds nothing. What they hold of the pool is then
//! given back as that of any layer nothing names.
//!
//! The storage server knows which layers no read of the disk comes to, and
//! from which of the others each is still read. The record knows who names
//! those: a disk of a point or of a machine made from one stands on the layers
//! its topmost one here is read from. Only what neither needs goes.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{Cluster, Processes, Shared, Worker, fresh, lock};
use crate::link::{Order, PassedLayers};
use crate::names::*;
use crate::state::{State, Volume};

/// How long an answer that said there may be more, or that never came, is let
/// stand before it is asked for again.
#[cfg(not(test))]
const ASKED_AGAIN: Duration = Duration::from_secs(10);
#[cfg(test)]
const ASKED_AGAIN: Duration = Duration::from_millis(200);

/// Holds a machine as going back from before its point is looked up until the
/// way ends: a layer the point needs is then not found free for want of a
/// point that was removed meanwhile.
pub(super) struct GoingBack<C, P> {
    shared: Arc<Shared<C, P>>,
    id: MachineId,
}

impl<C, P> GoingBack<C, P> {
    pub(super) fn begun(shared: &Arc<Shared<C, P>>, id: &MachineId) -> Self {
        lock(&shared.going_back).insert(id.clone());
        Self {
            shared: Arc::clone(shared),
            id: id.clone(),
        }
    }
}

impl<C, P> Drop for GoingBack<C, P> {
    fn drop(&mut self) {
        lock(&self.shared.going_back).remove(&self.id);
    }
}

/// Whether some volume of the record but `volume` is read from `layer`, which
/// `volume`, with the frozen layers `chain`, is not: its topmost layer among
/// them is one of `read_from`.
fn needed(
    volumes: &BTreeMap<VolumeName, Volume>,
    volume: &VolumeName,
    chain: &[LayerName],
    layer: &LayerName,
    read_from: &BTreeSet<LayerName>,
) -> bool {
    volumes
        .iter()
        .filter(|(name, other)| *name != volume && other.frozen.contains(layer))
        .any(|(_, other)| {
            (other.frozen.iter().rev())
                .find(|theirs| chain.contains(theirs))
                .is_none_or(|top| read_from.contains(top))
        })
}

impl<C: Cluster, P: Processes> Worker<C, P> {
    /// From the tenth rules: asks the storage server which layers the disks
    /// here passed over, once a conversation and after every way back, and has
    /// the record take out those that nothing needs.
    pub(super) fn take_out_what_was_passed_over(&self, state: &State) {
        let cluster = self.shared.parts.cluster.as_ref();
        let link = &self.shared.parts.link;
        if cluster.rules() < 10 || !link.heard.read(|heard| heard.rewinds) {
            return;
        }
        for (id, machine) in &state.machines {
            let taking = |point: &crate::state::Point| {
                point.of == *id && point.taken.is_none() && !point.failed
            };
            if machine.moving.is_some()
                || lock(&self.shared.going_back).contains(id)
                || lock(&self.shared.arriving).contains(id)
                || state.points.values().any(taking)
            {
                continue;
            }
            for disk in &machine.disks {
                let volume = &disk.volume;
                let Some(known) = state.volumes.get(volume) else {
                    continue;
                };
                let of = |order: &Order| matches!(order, Order::Rewind { volume: of, .. } if of == volume);
                let (open, passed) = link.heard.read(|heard| {
                    (
                        heard.warm.contains(volume) && !heard.dropped.contains(volume),
                        heard.passed.get(volume).cloned(),
                    )
                });
                if !open || !link.heard.unanswered(&of).is_empty() {
                    continue;
                }
                let stands = |passed: &PassedLayers| {
                    passed.told.is_some() && !passed.more_later
                        || passed.since.elapsed() < ASKED_AGAIN
                };
                if !passed.as_ref().is_some_and(stands) {
                    self.ask_what_was_passed_over(volume);
                }
                let told = passed.and_then(|passed| passed.told).unwrap_or_default();
                for (layer, read_from) in told {
                    let whole = (state.layers.get(&layer)).is_some_and(|known| known.is_whole());
                    if whole
                        && known.frozen.contains(&layer)
                        && !state.images.contains(&layer)
                        && !needed(&state.volumes, volume, &known.frozen, &layer, &read_from)
                    {
                        link.heard.passed_over(cluster, volume, layer);
                    }
                }
            }
        }
    }

    fn ask_what_was_passed_over(&self, volume: &VolumeName) {
        let heard = &self.shared.parts.link.heard;
        let of =
            |order: &Order| matches!(order, Order::PassedOver { volume: of, .. } if of == volume);
        while heard.failure(&of).is_some() {}
        self.shared.parts.link.order(Order::PassedOver {
            volume: volume.clone(),
            asked: fresh(&volume.0),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The disk of a point, or of a machine made from one, needs what its
    /// topmost layer of the chain is read from and no more.
    #[test]
    fn a_layer_is_needed_by_who_stands_on_one_it_is_read_from() {
        let layers = |names: &[&str]| -> Vec<LayerName> {
            names.iter().map(|name| LayerName::from(*name)).collect()
        };
        // The machine wrote 1, went back to 0 and wrote 2: 1 is read from
        // itself alone.
        let chain = layers(&["0", "1", "2"]);
        let read_from: BTreeSet<LayerName> = layers(&["1"]).into_iter().collect();
        let needed_by = |frozen: &[&str]| {
            let volume = |frozen: &[&str], live: &str| Volume {
                size: 1,
                frozen: layers(frozen),
                live: Some(live.into()),
                open: None,
                held: None,
                lost: None,
                left: None,
            };
            let volumes = BTreeMap::from([
                (VolumeName::from("m"), volume(&["0", "1", "2"], "3")),
                (VolumeName::from("other"), volume(frozen, "own-live")),
            ]);
            needed(&volumes, &"m".into(), &chain, &"1".into(), &read_from)
        };
        assert!(needed_by(&["0", "1"]), "the point it was left at");
        assert!(needed_by(&["0", "1", "own"]), "a machine made from it");
        assert!(!needed_by(&["0", "1", "2"]), "a later point");
        assert!(!needed_by(&["0", "1", "2", "own"]), "one made from that");
        assert!(!needed_by(&["0"]), "an earlier point");
    }
}
