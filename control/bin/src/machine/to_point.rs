//! A rewind to a point the machine cannot go to in place: it is stopped, its
//! record is put at the point, and it starts from there. It stays the machine
//! it is, with its id, its addresses and its ports, but it runs in a new vmm,
//! as after a stop and a start.

use std::time::{Duration, Instant};

use tonic::Status;
use virtax_cluster::apply::{go_to_point_refused, may_be_put_at, rests};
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
/// the cluster's record tells: it runs, it has as many processors and as much
/// memory as the point, and the point is its own or of a machine begun from the
/// same one.
pub(super) fn may_go_in_place(state: &State, machine: &Placed, point: &str) -> bool {
    let size = |shape: Option<&Shape>| shape.map(|shape| (shape.cpus, shape.memory));
    let runs = machine.phase() == Phase::Running && machine.wanted() == Phase::Running;
    runs && (state.table::<Points>().get(&String::from(point))).is_none_or(|point| {
        size(point.shape.as_ref()) == size(machine.shape.as_ref())
            && (point.of == machine.id || may_be_put_at(state, &machine.id, &point.id))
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
    let taken_now = state
        .taken_order::<Points>()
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

/// The disks of `machine`, each with a new live layer.
fn new_lives(state: &State, machine: &String) -> Result<Vec<NewLive>, Status> {
    (state.table::<Machines>().get(machine).into_iter())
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
        .collect()
}

/// What the wait for the machine to rest came to: none while it is on its way.
fn rested(state: &State, machine: &str) -> Option<Rest> {
    let Some(found) = state.table::<Machines>().get(&String::from(machine)) else {
        return Some(Rest::Removed);
    };
    match found.wanted() {
        Phase::Stopped => rests(state, machine).then_some(Rest::Rests),
        _ => Some(Rest::ToldOtherwise),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Rest {
    Rests,
    Removed,
    /// Another caller started it meanwhile.
    ToldOtherwise,
}

/// Whether the machine is stopped and is to stay so, as far as is agreed.
fn is_stopped(state: &State, machine: &str) -> bool {
    (state.table::<Machines>().get(&String::from(machine)))
        .is_some_and(|found| (found.phase(), found.wanted()) == (Phase::Stopped, Phase::Stopped))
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
            let needs = virtax_cluster::rules::FOURTEENTH;
            return Err(untouched(&format!(
                "{}: it takes rules {needs}, and vx cluster version says when the cluster has them",
                self.rules_not_agreed(&state, needs).message()
            )));
        }
        let id = String::from(machine);
        let found = (state.table::<Machines>().get(&id)).ok_or_else(|| no_such_machine(machine))?;
        // Its worker said the same: said once, whatever else keeps it here.
        if (state.table::<Points>().get(&String::from(point))).is_none() {
            let why = format!("no such point {point}");
            return Err(not_rewound(machine, point, Left::Untouched, &why));
        }
        if let Some(why) = not_now(&state, found) {
            return Err(untouched(&why));
        }
        if let Some(refusal) = go_to_point_refused(&state, machine, point) {
            return Err(untouched(&refusal.reason));
        }
        let ran = found.phase() != Phase::Stopped;
        let began = Instant::now();
        if ran {
            let why = elsewhere.as_ref().map(Status::message);
            tracing::info!(%machine, %point, why, "a machine is stopped, to start from a point it does not stand on");
            self.propose::<Wanted>(Change::StopMachine(StopMachine {
                machine: id.clone(),
                force: true,
                grace: 0,
            }))
            .await
            .map_err(|refused| not_there(machine, point, &refused, Before::Asked))?;
        }
        let repository = self.cluster.repository();
        let rest = repository.until(|state| rested(state, machine));
        match tokio::time::timeout(LET_GO, rest).await {
            Ok(Some(Rest::Rests)) => {}
            Ok(Some(Rest::Removed)) => return Err(no_such_machine(machine)),
            Ok(Some(Rest::ToldOtherwise)) => {
                return Err(not_rewound(
                    machine,
                    point,
                    if ran { Left::Unknown } else { Left::Untouched },
                    "the machine was told to run meanwhile, by another caller, with its disks as they were",
                ));
            }
            Ok(None) | Err(_) => {
                let (left, why) = match (ran, is_stopped(&self.state(), machine)) {
                    (false, _) => (
                        Left::Untouched,
                        "its worker has not let its disks go yet",
                    ),
                    (true, true) => (
                        Left::Ended,
                        "the machine is stopped, with its disks as they were, and its worker has not let them go yet: it can be sent to the point again",
                    ),
                    (true, false) => (
                        Left::Unknown,
                        "the machine was told to stop, and its worker has not said that it did: it can be sent to the point again",
                    ),
                };
                return Err(not_rewound(machine, point, left, why));
            }
        }
        // Its disks as they are now: one may have come or gone meanwhile.
        let disks = new_lives(&self.state(), &id)?;
        self.propose::<Wanted>(Change::GoToPoint(GoToPoint {
            machine: id.clone(),
            point: String::from(point),
            disks,
        }))
        .await
        .map_err(|refused| {
            let before = match (ran, is_stopped(&self.state(), machine)) {
                (false, _) => Before::Asked,
                (true, true) => Before::Stopped,
                (true, false) => Before::ToldOtherwise,
            };
            not_there(machine, point, &refused, before)
        })?;
        let runs = repository.until(|state| started(state, machine));
        match tokio::time::timeout(STARTED, runs).await {
            Ok(Some(Ok(()))) => Ok(began.elapsed()),
            Ok(Some(Err(why))) => Err(not_rewound(
                machine,
                point,
                Left::Ended,
                &format!("the machine is stopped, and its disks are at the point: {why}"),
            )),
            Ok(None) | Err(_) => {
                let waits = (self.state().table::<Machines>().get(&id))
                    .and_then(|found| found.waiting.clone())
                    .map_or_else(String::new, |why| format!(" ({why})"));
                Err(not_rewound(
                    machine,
                    point,
                    Left::Unknown,
                    &format!(
                        "the machine is on its way to the point, and does not run yet{waits}: it goes on by itself"
                    ),
                ))
            }
        }
    }
}

/// How far a rewind had come with the machine before a change it asked for was
/// refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Before {
    /// It had done nothing to it.
    Asked,
    /// It had stopped it, and it is stopped still.
    Stopped,
    /// It had stopped it, and another caller told it something else since.
    ToldOtherwise,
}

/// What a change of a rewind that did not go through leaves of the machine:
/// nothing changed, unless it is not known whether the cluster agreed.
fn not_there(machine: &str, point: &str, refused: &Status, before: Before) -> Status {
    let why = refused.message();
    let known = failure::detail_name(refused)
        .is_some_and(|name| name != "virtax.cluster.OutcomeUnknown");
    let (left, why) = match (known, before) {
        (true, Before::Asked) => (Left::Untouched, String::from(why)),
        (true, Before::Stopped) => (
            Left::Ended,
            format!("the machine is stopped, with its disks as they were: {why}"),
        ),
        (true, Before::ToldOtherwise) => (
            Left::Unknown,
            format!("the machine was stopped for it and told something else meanwhile: {why}"),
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
