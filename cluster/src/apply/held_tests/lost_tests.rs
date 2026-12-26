//! From the twelfth rules a worker's word that its local store lost a disk
//! it still holds marks the disk lost and lets it go in the same change: the
//! disk can be removed, and is never a block, a copy's source or part of a
//! capture again, nor is a machine that has it started or woken. Any other
//! word of it changes nothing, and below the twelfth the word is read as a
//! build before it reads it.

use super::*;

/// A cluster at `rules`, its worker w1 applying every rules this build does.
fn at(rules: u32) -> State {
    let mut state = State::from(proto::State {
        rules,
        ..Default::default()
    });
    done::<proto::Member>(apply(
        &mut state,
        change(Change::Join(proto::JoinNode {
            name: String::from("w1"),
            at: String::from("10.0.0.1"),
            kind: proto::NodeKind::Worker as i32,
            applies: Some(crate::APPLIES),
            has: Some(virtax_machine::proto::Has {
                architecture: virtax_machine::proto::Architecture::X8664 as i32,
                interrupt_controllers: Vec::new(),
            }),
        })),
    ));
    done::<model::Network>(apply(
        &mut state,
        change(Change::CreateNetwork(proto::CreateNetwork {
            id: String::from("n1"),
            ..Default::default()
        })),
    ));
    state
}

fn block(machine: &str, disk: &str) -> proto::Change {
    change(Change::PlugDevice(proto::PlugDevice {
        machine: String::from(machine),
        device: Some(proto::NewDevice {
            kind: Some(proto::new_device::Kind::Block(model::BlockDevice {
                name: String::from("data"),
                disk: String::from(disk),
                mount_at: None,
            })),
        }),
    }))
}

fn unplug() -> proto::Change {
    change(Change::UnplugDevice(proto::UnplugDevice {
        machine: String::from("m1"),
        name: String::from("data"),
    }))
}

/// At `rules`: m1 running on w1 over d1, and d2 plugged into it and taken
/// out again, which w1 still holds.
fn unplugged_at(rules: u32) -> State {
    let mut state = at(rules);
    disk(&mut state, "d1");
    disk(&mut state, "d2");
    done::<proto::Placed>(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
    transition(&mut state, "m1", Phase::Running);
    done::<proto::Placed>(apply(&mut state, block("m1", "d2")));
    done::<proto::Placed>(apply(&mut state, unplug()));
    assert_eq!(held(&state, "d2").as_deref(), Some("w1"));
    state
}

/// `by`'s word, its `sequence`th, that its store lost `volume` at `live`.
fn lost(state: &mut State, by: &str, sequence: u64, volume: &str, live: &str) -> Outcome {
    apply(
        state,
        change(Change::Reported(proto::Reported {
            reported: Some(Reported::Lost(proto::reported::Lost {
                volume: String::from(volume),
                live: String::from(live),
            })),
            by: String::from(by),
            incarnation: 1,
            sequence,
            made_of: None,
        })),
    )
}

fn marks(state: &State, disk: &str) -> (Option<String>, Option<String>, Option<String>) {
    let volume = volume(state, disk).expect("the volume");
    let known = state
        .table::<Disks>()
        .get(&String::from(disk))
        .expect("the disk");
    (volume.held.clone(), volume.lost.clone(), known.lost.clone())
}

/// The rows of `disk` a word that it is lost could change.
fn rows(state: &State, disk: &str) -> (Option<proto::Volume>, Option<model::Disk>) {
    (
        volume(state, disk).cloned(),
        state.table::<Disks>().get(&String::from(disk)).cloned(),
    )
}

fn refused_lost(outcome: Outcome, disk: &str) {
    match outcome {
        Outcome::Refused(refusal) => assert_eq!(
            refusal.decode::<model::DiskLost>().ok(),
            Some(model::DiskLost {
                disk: String::from(disk),
                worker: String::from("w1"),
            }),
            "{refusal:?}"
        ),
        Outcome::Done(_) => panic!("applied over a lost disk"),
    }
}

#[test]
fn from_the_twelfth_rules_a_disk_its_worker_lost_is_marked_let_go_and_removed() {
    let mut state = unplugged_at(12);
    done::<proto::Noted>(lost(&mut state, "w1", 1, "d2", "d2-live"));
    let w1 = Some(String::from("w1"));
    assert_eq!(marks(&state, "d2"), (None, w1.clone(), w1));
    refused_lost(apply(&mut state, block("m1", "d2")), "d2");
    refused_lost(
        apply(
            &mut state,
            change(Change::CopyDisk(proto::CopyDisk {
                id: String::from("c1"),
                disk: String::from("d2"),
                live: String::from("c1-live"),
                source_live: String::from("d2-live-after-c1"),
                ..Default::default()
            })),
        ),
        "d2",
    );
    refused_lost(apply(&mut state, efi_machine("m2", "d2", "10.1.0.3")), "d2");
    done::<proto::Removed>(apply(
        &mut state,
        change(Change::RemoveDisk(proto::RemoveDisk {
            disk: String::from("d2"),
        })),
    ));
}

#[test]
fn from_the_twelfth_rules_a_machine_with_a_lost_disk_is_not_started_woken_or_captured() {
    let mut state = at(12);
    disk(&mut state, "d1");
    done::<proto::Placed>(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
    transition(&mut state, "m1", Phase::Running);
    done::<proto::Wanted>(apply(
        &mut state,
        change(Change::HibernateMachine(proto::HibernateMachine {
            machine: String::from("m1"),
        })),
    ));
    transition(&mut state, "m1", Phase::Hibernated);
    done::<proto::Noted>(lost(&mut state, "w1", 1, "d1", "d1-live"));
    assert_eq!(marks(&state, "d1").1.as_deref(), Some("w1"));
    refused_lost(
        apply(
            &mut state,
            change(Change::WakeMachine(proto::WakeMachine {
                machine: String::from("m1"),
                on: String::new(),
            })),
        ),
        "d1",
    );
    refused_lost(
        apply(
            &mut state,
            change(Change::CaptureMachine(proto::CaptureMachine {
                machine: String::from("m1"),
                point: String::from("p1"),
                made: None,
                described: None,
                disks: vec![proto::CapturedDisk {
                    name: String::from("boot"),
                    disk: String::from("p1-boot"),
                    live: String::from("p1-boot-live"),
                }],
            })),
        ),
        "d1",
    );
    done::<proto::Wanted>(apply(
        &mut state,
        change(Change::StopMachine(proto::StopMachine {
            machine: String::from("m1"),
            force: true,
            grace: 0,
        })),
    ));
    refused_lost(
        apply(
            &mut state,
            change(Change::StartMachine(proto::StartMachine {
                machine: String::from("m1"),
                on: String::new(),
            })),
        ),
        "d1",
    );
    done::<proto::Removed>(apply(
        &mut state,
        change(Change::RemoveMachine(proto::RemoveMachine {
            machine: String::from("m1"),
        })),
    ));
}

/// A word of another worker, of a disk open again, of another live layer, or
/// said again of a disk marked lost, changes nothing.
#[test]
fn a_word_that_a_disk_is_lost_changes_nothing_unless_its_worker_holds_it_closed_at_that_layer() {
    let w1 = Some(String::from("w1"));
    let mut state = unplugged_at(12);
    for (sequence, (by, live)) in (1..).zip([("w2", "d2-live"), ("w1", "d2-base"), ("w1", "")]) {
        let before = rows(&state, "d2");
        done::<proto::Noted>(lost(&mut state, by, sequence, "d2", live));
        assert_eq!(rows(&state, "d2"), before, "{by} at {live:?}");
    }
    done::<proto::Noted>(lost(&mut state, "w1", 5, "d2", "d2-live"));
    let marked = rows(&state, "d2");
    assert_eq!(marks(&state, "d2"), (None, w1.clone(), w1));
    done::<proto::Noted>(lost(&mut state, "w1", 6, "d2", "d2-live"));
    assert_eq!(rows(&state, "d2"), marked, "said again of a lost disk");
}

/// Below the twelfth the word is one a build before them does not know: it
/// is refused as such, and nothing changes.
#[test]
fn below_the_twelfth_rules_a_word_that_a_disk_is_lost_is_refused_and_changes_nothing() {
    let mut state = unplugged_at(11);
    let before = rows(&state, "d2");
    assert!(matches!(
        lost(&mut state, "w1", 1, "d2", "d2-live"),
        Outcome::Refused(_)
    ));
    assert_eq!(rows(&state, "d2"), before);
    assert_eq!(held(&state, "d2").as_deref(), Some("w1"));
}

/// A word of a disk its worker has open, a block of a machine that runs
/// there, changes nothing: the disk is in use.
#[test]
fn a_word_that_a_disk_in_use_is_lost_changes_nothing() {
    let mut state = at(12);
    disk(&mut state, "d1");
    disk(&mut state, "d2");
    done::<proto::Placed>(apply(&mut state, efi_machine("m1", "d1", "10.1.0.2")));
    transition(&mut state, "m1", Phase::Running);
    done::<proto::Placed>(apply(&mut state, block("m1", "d2")));
    let before = rows(&state, "d2");
    done::<proto::Noted>(lost(&mut state, "w1", 1, "d2", "d2-live"));
    assert_eq!(rows(&state, "d2"), before);
    assert_eq!(marks(&state, "d2"), (Some(String::from("w1")), None, None));
}
