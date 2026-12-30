//! The TCP connections of a machine that goes back to a point. What passes on
//! them is watched on its taps from its first kept point on, and as long as it
//! can go to one in place (`worker/network/src/tcp.rs`). Those not used since
//! the point live on. Of the others both ends are told that they are over: the
//! callers by its vmm, as from the machine, and the machine as soon as it runs.
//! It always runs on, whether they can be told or not.

use std::collections::BTreeSet;
use std::sync::Arc;

use virtax_network::{TapName, TcpResets, send_to_machine};
use virtax_vmm as vmm;

use crate::names::*;
use crate::state::{Kept, Machine, State};
use crate::work::{Cluster, Hand, HeldRegion, Processes, Shared, blocking, lock};

/// What this worker keeps of the connections of a machine that runs here.
#[derive(Debug, Default)]
pub(in crate::work) struct Tcp {
    /// What was last kept known; none when that is not known, as after a
    /// start of this worker.
    watched: Option<Watched>,
    /// What the ends of the connections that a way back ended are still to be
    /// told, once the machine runs.
    pub(in crate::work) untold: Untold,
}

#[derive(Debug, PartialEq, Eq)]
struct Watched {
    taps: Vec<TapName>,
    /// The machine's own points it can go to; none when it can go to no point
    /// at all.
    points: Option<Vec<String>>,
}

#[derive(Debug, Default)]
pub(in crate::work) struct Untold {
    pub(in crate::work) machine: String,
    pub(in crate::work) callers: Vec<vmm::TapFrame>,
    pub(in crate::work) inside: Vec<TcpResets>,
}

/// Has the vmm behind `orders` let its machine run on, and those in `untold`
/// told. A vmm that answers and refuses it so is asked once more with nothing to tell: a
/// caller learns that its connection is over as it next sends something, and
/// the machine is held still for none of them.
pub(in crate::work) async fn run_on(
    orders: &mut crate::vmm::Orders,
    untold: &mut Untold,
) -> Result<vmm::Busy, tonic::Status> {
    let mut resumed = orders
        .resume(vmm::ResumeRequest {
            call_off: false,
            send: untold.callers.clone(),
        })
        .await;
    if let Err(status) = &resumed
        && status.code() != tonic::Code::Unavailable
        && !untold.callers.is_empty()
    {
        tracing::warn!(
            id = untold.machine,
            callers = untold.callers.len(),
            "the machine does not run on with its callers told that their connections are over, and is let run on without: {}",
            status.message()
        );
        resumed = orders.resume(vmm::ResumeRequest::default()).await;
    }
    let busy = resumed?.into_inner();
    let Untold {
        machine, inside, ..
    } = std::mem::take(untold);
    if !inside.is_empty() {
        tokio::task::spawn_blocking(move || {
            for resets in inside {
                match send_to_machine(resets.tap, &resets.machine) {
                    Ok(0) => {}
                    Ok(unsent) => {
                        tracing::warn!(
                            id = machine,
                            unsent,
                            of = resets.machine.len(),
                            "the machine is not told of every connection that is over: it learns of the rest as it uses them"
                        );
                    }
                    Err(error) => {
                        tracing::warn!(id = machine, %error, "the machine is not told which connections are over: it learns that as it uses them");
                    }
                }
            }
        });
    }
    Ok(busy)
}

/// The machine's taps, as `found` has its nets.
fn taps<C, P>(shared: &Shared<C, P>, id: &MachineId, found: &Machine) -> Vec<TapName> {
    let prefix = &shared.parts.paths.taps;
    (found.shape.nets.iter())
        .filter_map(|net| {
            crate::vmm::tap_name(prefix, &id.0, &net.name.0)
                .parse()
                .ok()
        })
        .collect()
}

/// Notes on each tap of `id`, which is held still, that `point` is taken now.
pub(in crate::work) async fn point_taken<C, P>(
    shared: &Shared<C, P>,
    id: &MachineId,
    found: &Machine,
    point: &PointId,
) {
    let Some(network) = shared.parts.network.clone() else {
        return;
    };
    let (taps, id, point) = (taps(shared, id, found), id.clone(), point.clone());
    blocking(move || {
        let mut network = network.lock().expect("the network is not poisoned");
        for tap in taps {
            if let Err(error) = network.tcp_point_taken(&tap, &point.0) {
                tracing::warn!(%id, %point, %tap, "a way back to this point will end every connection: when it was taken is not noted: {error:#}", error = anyhow::Error::from(error));
            }
        }
    })
    .await;
}

/// The points of its own that `id` can go to in place, its memory being
/// `now`; none when there is no point at all, of another machine neither, that
/// it shares a layer with.
fn reachable(state: &State, id: &MachineId, now: &[HeldRegion]) -> Option<Vec<String>> {
    let under: BTreeSet<&MemoryLayerName> = now.iter().flat_map(|region| &region.under).collect();
    if under.is_empty() {
        return None;
    }
    let any = (state.points.values())
        .filter(|point| point.kept == Kept::ForCallers && !point.failed)
        .filter_map(|point| point.taken.as_ref())
        .flat_map(|taken| &taken.memory)
        .any(|region| region.layers.iter().any(|layer| under.contains(layer)));
    any.then(|| super::can_still_go_to(state, id, now))
}

impl<C: Cluster, P: Processes> Hand<C, P> {
    /// Has the connections of `id` watched while there is a point it can go
    /// to, and what only points that are gone needed forgotten.
    pub(in crate::work) async fn watch_connections(
        &mut self,
        state: &State,
        id: &MachineId,
        found: &Machine,
    ) {
        let Some(network) = self.shared.parts.network.clone() else {
            return;
        };
        let regions = (lock(&self.held).0.get(id)).map(|held| held.regions.clone());
        let now = Watched {
            taps: taps(&self.shared, id, found),
            points: reachable(state, id, &regions.unwrap_or_default()),
        };
        let Some(running) = self.running.as_mut() else {
            return;
        };
        if running.tcp.watched.as_ref() == Some(&now) {
            return;
        }
        let (watched, failed) = blocking(move || {
            let mut network = network.lock().expect("the network is not poisoned");
            let failed = now.taps.iter().find_map(|tap| {
                match &now.points {
                    Some(points) => network.keep_tcp_points(tap, points),
                    None => network.unwatch_tcp(tap),
                }
                .err()
            });
            (now, failed)
        })
        .await;
        match failed {
            None => running.tcp.watched = Some(watched),
            Some(error) => {
                tracing::warn!(%id, "its connections are not watched for a way back to a point: {:#}", anyhow::Error::from(error));
            }
        }
    }

    /// Ends the connections of `id`, which is held still, that were used since
    /// `point`, where its memory is again: their ends are told once it runs.
    pub(in crate::work) async fn end_connections(
        &mut self,
        id: &MachineId,
        found: &Machine,
        point: &PointId,
    ) {
        let Some(network) = self.shared.parts.network.as_ref().map(Arc::clone) else {
            return;
        };
        let state = self.parts.cluster.state();
        let points: Vec<String> = (state.points.iter())
            .filter(|(_, point)| point.of == *id && point.kept == Kept::ForCallers && !point.failed)
            .map(|(name, _)| name.0.clone())
            .collect();
        let (taps, to) = (taps(&self.shared, id, found), point.clone());
        let ended = blocking(move || {
            let mut network = network.lock().expect("the network is not poisoned");
            let reset = |tap: TapName| {
                let resets = network.reset_tcp(&tap, &to.0, &points);
                (tap, resets)
            };
            taps.into_iter().map(reset).collect::<Vec<_>>()
        })
        .await;
        let Some(running) = self.running.as_mut() else {
            return;
        };
        let untold = &mut running.tcp.untold;
        untold.machine.clone_from(&id.0);
        for (tap, resets) in ended {
            match resets {
                Ok(mut resets) => {
                    let callers = std::mem::take(&mut resets.callers);
                    if !callers.is_empty() || !resets.machine.is_empty() {
                        tracing::info!(%id, %point, %tap, callers = callers.len(), inside = resets.machine.len(), "connections used since the point are ended");
                    }
                    untold
                        .callers
                        .extend(callers.into_iter().map(|frame| vmm::TapFrame {
                            tap: String::from(tap.as_str()),
                            frame,
                        }));
                    untold.inside.push(resets);
                }
                Err(error) => {
                    tracing::warn!(%id, %point, %tap, "connections used since the point are not ended: {:#}", anyhow::Error::from(error));
                }
            }
        }
    }
}
