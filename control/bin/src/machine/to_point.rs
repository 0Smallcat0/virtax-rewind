//! A rewind to a point the machine no longer stands on, or never did: it is
//! stopped, its record is put at the point, and it starts from there. It stays
//! the machine it is, with its id, its addresses and its ports, but it runs in
//! a new vmm, as after a stop and a start.

use std::time::{Duration, Instant};

use tonic::Status;
use virtax_cluster::apply::{go_to_point_refused, rests};
use virtax_cluster::proto::go_to_point::NewLive;
use virtax_cluster::proto::{GoToPoint, Placed, StopMachine, Wanted, change::Change};
use virtax_cluster::state::{Machines, Points, State};
use virtax_machine::proto::not_rewound::Left;
use virtax_machine::proto::{Phase, Shape, device};

use super::no_such_machine;
use crate::api::{Api, Kind, new_id};
use crate::failure;
use crate::reach::not_rewound;

/// How long a machine told to stop at once has until its worker has let its
/// disks go.
const LET_GO: Duration = Duration::from_secs(60);

/// How long the caller is kept until the machine runs from the point. It goes
/// on to start after that too.
const STARTED: Duration = Duration::from_secs(120);

/// Whether the worker of `machine` may take it to `point` in place, as far as
/// the cluster's record tells: it runs, the point is its own, and it has as
/// many processors and as much memory as it had there.
pub(super) fn may_go_in_place(state: &State, machine: &Placed, point: &str) -> bool {
    let size = |shape: Option<&Shape>| shape.map(|shape| (shape.cpus, shape.memory));
    let runs = machine.phase() == Phase::Running && machine.wanted() == Phase::Running;
    runs && (state.table::<Points>().get(&String::from(point))).is_none_or(|point| {
        point.of == machine.id && size(point.shape.as_ref()) == size(machine.shape.as_ref())
    })
}

/// Why `machine` is not stopped now to be put at a point, for what the change
/// itself cannot refuse, as it finds the machine stopped.
fn not_now(state: &State, machine: &Placed) -> Option<String> {
    if machine.moving.is_some() || machine.arriving.is_some() {
        return Some(String::from("the machine is moving to another worker"));
    }
    if machine.phase != machine.wanted {
        return Some(String::from(
            "the machine is on its way from one phase to another",
        ));
    }
    let taken_now = (state.table::<Points>().in_order())
        .find(|point| point.of == machine.id && !point.ready && point.failed.is_none())?;
    Some(format!(
        "a point of the machine, {}, is not kept yet",
        taken_now.id
    ))
}

/// How the start from the point went, once it is decided: none until then.
fn started(state: &State, machine: &str) -> Option<Result<(), String>> {
    let Some(found) = state.table::<Machines>().get(&String::from(machine)) else {
        return Some(Err(String::from("the machine was removed")));
    };
    match (found.phase(), found.wanted()) {
        (Phase::Running, _) if found.from.is_none() => Some(Ok(())),
        (_, Phase::Running | Phase::Paused) => None,
        _ => Some(Err(found.called_off.as_ref().map_or_else(
            || String::from("it was told to stop meanwhile"),
            |called_off| called_off.why.clone(),
        ))),
    }
}

impl Api {
    /// Stops `machine`, puts it at `point` and starts it there; answers how
    /// long it did not run, once it does. `elsewhere` is why its worker could
    /// not take it there in place, when it was asked.
    pub(super) async fn started_at(
        &self,
        machine: &str,
        point: &str,
        elsewhere: Option<Status>,
    ) -> Result<Duration, Status> {
        let untouched = |why: &str| {
            let why = match &elsewhere {
                Some(first) => format!(
                    "{}; and it cannot be started from there: {why}",
                    first.message()
                ),
                None => String::from(why),
            };
            not_rewound(machine, point, Left::Untouched, &why)
        };
        let state = self.state();
        if !virtax_cluster::rules::fourteenth(&state) {
            return Err(untouched(
                self.rules_not_agreed(&state, virtax_cluster::rules::FOURTEENTH)
                    .message(),
            ));
        }
        let id = String::from(machine);
        let found = (state.table::<Machines>().get(&id)).ok_or_else(|| no_such_machine(machine))?;
        if let Some(why) = not_now(&state, found) {
            return Err(untouched(&why));
        }
        if let Some(refusal) = go_to_point_refused(&state, machine, point) {
            return Err(untouched(&refusal.reason));
        }
        let ran = found.phase() != Phase::Stopped;
        let began = Instant::now();
        if ran {
            tracing::info!(%machine, %point, "a machine is stopped, to start from a point it does not stand on");
            self.propose::<Wanted>(Change::StopMachine(StopMachine {
                machine: id.clone(),
                force: true,
                grace: 0,
            }))
            .await
            .map_err(|refused| not_there(machine, point, &refused, false))?;
        }
        let repository = self.cluster.repository();
        let gone = |state: &State| {
            let there = state.table::<Machines>().get(&id).is_some();
            (!there || rests(state, machine)).then_some(there)
        };
        match tokio::time::timeout(LET_GO, repository.until(gone)).await {
            Ok(Some(true)) => {}
            Ok(Some(false)) => return Err(no_such_machine(machine)),
            Ok(None) | Err(_) => {
                let left = if ran { Left::Ended } else { Left::Untouched };
                return Err(not_rewound(
                    machine,
                    point,
                    left,
                    "the machine is stopped, with its disks as they were, and its worker has not let them go yet: it can be sent to the point again",
                ));
            }
        }
        let disks = (state.table::<Machines>().get(&id).into_iter())
            .flat_map(|found| found.shape.iter())
            .flat_map(|shape| &shape.devices)
            .filter_map(|device| match &device.kind {
                Some(device::Kind::Block(block)) => Some(block.disk.clone()),
                _ => None,
            })
            .map(|disk| {
                Ok(NewLive {
                    disk,
                    live: new_id(Kind::Layer)?,
                })
            })
            .collect::<Result<Vec<_>, Status>>()?;
        self.propose::<Wanted>(Change::GoToPoint(GoToPoint {
            machine: id.clone(),
            point: String::from(point),
            disks,
        }))
        .await
        .map_err(|refused| not_there(machine, point, &refused, ran))?;
        let runs = repository.until(|state| started(state, machine));
        match tokio::time::timeout(STARTED, runs).await {
            Ok(Some(Ok(()))) => Ok(began.elapsed()),
            Ok(Some(Err(why))) => Err(not_rewound(
                machine,
                point,
                Left::Ended,
                &format!("the machine is stopped, and its disks are at the point: {why}"),
            )),
            Ok(None) | Err(_) => Err(not_rewound(
                machine,
                point,
                Left::Unknown,
                "the machine is on its way to the point, and does not run yet: it goes on by itself",
            )),
        }
    }

}

/// What a change of a rewind that did not go through leaves of the machine:
/// nothing changed, unless it is not known whether the cluster agreed;
/// `stopped` says whether the machine was stopped before.
fn not_there(machine: &str, point: &str, refused: &Status, stopped: bool) -> Status {
    let why = refused.message();
    let known = failure::detail_name(refused)
        .is_some_and(|name| name != "virtax.cluster.OutcomeUnknown");
    let (left, why) = match (known, stopped) {
        (true, false) => (Left::Untouched, String::from(why)),
        (true, true) => (
            Left::Ended,
            format!("the machine is stopped, with its disks as they were: {why}"),
        ),
        (false, _) => (
            Left::Unknown,
            format!("whether the machine was sent to the point is not known: {why}"),
        ),
    };
    not_rewound(machine, point, left, &why)
}

#[cfg(test)]
mod tests;
