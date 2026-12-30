use tonic::Code;
use virtax_cluster::proto::{LastCalledOff, Placed};
use virtax_cluster::state::{Machines, Points, State};
use virtax_machine::proto::not_rewound::Left;
use virtax_machine::proto::{NotRewound, Phase, Point, Shape};

use super::{Before, Rest, may_go_in_place, not_now, not_there, rested, started};

fn shape(cpus: u32) -> Option<Shape> {
    Some(Shape {
        cpus,
        memory: 1 << 30,
        ..Default::default()
    })
}

fn runs() -> Placed {
    Placed {
        id: String::from("m1"),
        shape: shape(2),
        phase: Phase::Running.into(),
        wanted: Phase::Running.into(),
        ..Default::default()
    }
}

/// p1 of m1, and p2 of m2, both of the size m1 has; and p4, which m1 took
/// with four processors.
fn points() -> State {
    let mut state = State::default();
    for (id, of, cpus) in [("p1", "m1", 2), ("p2", "m2", 2), ("p4", "m1", 4)] {
        let Ok(_) = state.put::<Points>(Point {
            id: String::from(id),
            of: String::from(of),
            shape: shape(cpus),
            ready: true,
            ..Default::default()
        });
    }
    state
}

#[test]
fn only_a_running_machine_of_the_size_it_had_goes_to_a_point_in_place() {
    let state = points();
    assert!(may_go_in_place(&state, &runs(), "p1"));
    assert!(
        may_go_in_place(&state, &runs(), "p9"),
        "its worker says that there is no such point"
    );
    assert!(
        !may_go_in_place(&state, &runs(), "p2"),
        "of a machine it has nothing in common with"
    );
    assert!(!may_go_in_place(&state, &runs(), "p4"), "of another size");
    for phase in [Phase::Stopped, Phase::Paused, Phase::Hibernated] {
        let rests = Placed {
            phase: phase.into(),
            wanted: phase.into(),
            ..runs()
        };
        assert!(!may_go_in_place(&state, &rests, "p1"), "{phase:?}");
    }
}

#[test]
fn a_machine_that_moves_or_whose_point_is_not_kept_yet_is_not_stopped() {
    let mut state = points();
    assert_eq!(not_now(&state, &runs()), None);
    let moves = Placed {
        moving: Some(String::from("w2")),
        ..runs()
    };
    assert!(not_now(&state, &moves).unwrap().contains("moving"));
    let stops = Placed {
        wanted: Phase::Stopped.into(),
        ..runs()
    };
    assert!(not_now(&state, &stops).unwrap().contains("on its way"));
    state.update::<Points, _>(&String::from("p4"), |point| point.ready = false);
    assert!(not_now(&state, &runs()).unwrap().contains("p4"));
    state.update::<Points, _>(&String::from("p4"), |point| {
        point.failed = Some(String::from("why"));
    });
    assert_eq!(not_now(&state, &runs()), None, "a failed one never is");
}

#[test]
fn a_start_from_the_point_is_over_once_the_machine_runs_or_rests() {
    let mut state = State::default();
    assert!(started(&state, "m1").unwrap().is_err(), "it was removed");
    let mut with = |phase: Phase, wanted: Phase, from: Option<&str>| {
        let Ok(_) = state.put::<Machines>(Placed {
            phase: phase.into(),
            wanted: wanted.into(),
            from: from.map(String::from),
            called_off: Some(LastCalledOff {
                why: String::from("its point failed"),
                ..Default::default()
            }),
            ..runs()
        });
        started(&state, "m1")
    };
    assert_eq!(with(Phase::Stopped, Phase::Running, Some("p1")), None);
    assert_eq!(with(Phase::Running, Phase::Running, None), Some(Ok(())));
    assert_eq!(
        with(Phase::Stopped, Phase::Stopped, None),
        Some(Err(String::from("its point failed")))
    );
}

#[test]
fn the_wait_for_the_disks_ends_when_another_caller_starts_the_machine() {
    let mut state = State::default();
    assert_eq!(rested(&state, "m1"), Some(Rest::Removed));
    let mut with = |phase: Phase, wanted: Phase| {
        let Ok(_) = state.put::<Machines>(Placed {
            phase: phase.into(),
            wanted: wanted.into(),
            ..runs()
        });
        rested(&state, "m1")
    };
    assert_eq!(with(Phase::Running, Phase::Stopped), None);
    assert_eq!(with(Phase::Stopped, Phase::Stopped), Some(Rest::Rests));
    assert_eq!(
        with(Phase::Stopped, Phase::Running),
        Some(Rest::ToldOtherwise)
    );
}

#[test]
fn a_change_that_did_not_go_through_says_what_is_left_of_the_machine() {
    let refused = crate::failure::failure(
        Code::NotFound,
        "no such point",
        "virtax.machine.NoSuchPoint",
        &NotRewound::default(),
    );
    let unknown = crate::failure::outcome_unknown("cut off");
    for (status, before, left) in [
        (&refused, Before::Asked, Left::Untouched),
        (&refused, Before::Stopped, Left::Ended),
        (&refused, Before::ToldOtherwise, Left::Unknown),
        (&unknown, Before::Asked, Left::Unknown),
        (&unknown, Before::Stopped, Left::Unknown),
    ] {
        let said = not_there("m1", "p1", status, before);
        assert_eq!(said.code(), Code::FailedPrecondition);
        let detail: NotRewound =
            virtax_program::failure_detail(&said, "virtax.machine.NotRewound").unwrap();
        assert_eq!(detail.left(), left, "{said:?}");
    }
}
