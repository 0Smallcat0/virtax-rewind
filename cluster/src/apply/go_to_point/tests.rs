#![allow(deprecated, reason = "tests build agreed states whole")]

use super::super::*;
use super::{go_to_point_refused, rests};
use crate::state::Images;

const GIB: u64 = 1 << 30;

fn at(rules: u32) -> State {
    let mut state = State::from(proto::State {
        rules,
        ..Default::default()
    });
    let joined = apply_to(
        &mut state,
        proto::Change {
            change: Some(Change::Join(proto::JoinNode {
                name: String::from("w1"),
                at: String::from("10.0.0.1"),
                kind: proto::NodeKind::Worker as i32,
                applies: Some(crate::APPLIES),
                has: Some(model::Has {
                    architecture: model::Architecture::X8664 as i32,
                    interrupt_controllers: Vec::new(),
                }),
            })),
        },
    );
    assert!(matches!(joined, Outcome::Done(_)), "{joined:?}");
    state
}

/// The disk `id`, its volume standing on `frozen` and written to `live`.
fn disk(state: &mut State, id: &str, size: u64, frozen: &[&str], live: &str) {
    let chain: Vec<_> = (frozen.iter().map(|layer| chain_layer(layer, Is::Frozen)))
        .chain([chain_layer(live, Is::Live)])
        .collect();
    new_disk(
        state,
        model::Disk {
            id: String::from(id),
            size,
            ready: true,
            ..Default::default()
        },
        model::Described::default(),
        chain,
    );
}

fn shape(disk: &str, cpus: u32) -> model::Shape {
    model::Shape {
        cpus,
        memory: GIB,
        most: Some(model::Most {
            cpus: 4,
            memory: GIB,
        }),
        kind: Kind::Efi as i32,
        devices: vec![model::Device {
            kind: Some(model::device::Kind::Block(model::BlockDevice {
                name: String::from(BOOT_BLOCK),
                disk: String::from(disk),
                mount_at: None,
            })),
        }],
    }
}

/// The machine `id` over the disk `disk`, stopped.
fn stopped(state: &mut State, id: &str, disk: &str) {
    let Ok(_) = state.put::<Machines>(proto::Placed {
        id: String::from(id),
        shape: Some(shape(disk, 4)),
        phase: Phase::Stopped as i32,
        wanted: Phase::Stopped as i32,
        ended: Some(proto::placed::Ended::Code(1)),
        ..Default::default()
    });
}

/// The point `id` that `of` took with two processors, over its own disk.
fn point(state: &mut State, id: &str, of: &str, own: &str) {
    let Ok(_) = state.put::<Points>(model::Point {
        id: String::from(id),
        of: String::from(of),
        shape: Some(shape("whatever", 2)),
        disks: vec![model::PointDisk {
            name: String::from(BOOT_BLOCK),
            disk: String::from(own),
            ..Default::default()
        }],
        ready: true,
        ..Default::default()
    });
}

/// The machine m1, stopped, whose disk went on past its point p1 and grew;
/// m2, made from p1, with a point of its own, p2; and m3, of another disk,
/// with its point p3.
fn tree(rules: u32) -> State {
    let mut state = at(rules);
    disk(&mut state, "d1", 2 * GIB, &["base", "f1", "f2"], "l1");
    disk(&mut state, "p1-d", GIB, &["base", "f1"], "p1-l");
    disk(&mut state, "d2", GIB, &["base", "f1", "g2"], "l2");
    disk(&mut state, "p2-d", GIB, &["base", "f1", "g2"], "p2-l");
    disk(&mut state, "d3", GIB, &["other", "h1"], "l3");
    disk(&mut state, "p3-d", GIB, &["other", "h1"], "p3-l");
    stopped(&mut state, "m1", "d1");
    stopped(&mut state, "m2", "d2");
    stopped(&mut state, "m3", "d3");
    point(&mut state, "p1", "m1", "p1-d");
    point(&mut state, "p2", "m2", "p2-d");
    point(&mut state, "p3", "m3", "p3-d");
    state
}

fn go(state: &mut State, machine: &str, point: &str, lives: &[(&str, &str)]) -> Outcome {
    apply_to(
        state,
        proto::Change {
            change: Some(Change::GoToPoint(proto::GoToPoint {
                machine: String::from(machine),
                point: String::from(point),
                disks: (lives.iter())
                    .map(|(disk, live)| proto::go_to_point::NewLive {
                        disk: String::from(*disk),
                        live: String::from(*live),
                    })
                    .collect(),
            })),
        },
    )
}

fn went(outcome: Outcome) {
    assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
}

fn refused(state: &mut State, machine: &str, point: &str, lives: &[(&str, &str)]) -> Refusal {
    let before = state.clone();
    let Outcome::Refused(refusal) = go(state, machine, point, lives) else {
        panic!("{machine} went to {point}");
    };
    assert_eq!(*state, before, "a refusal changes nothing");
    refusal
}

fn chain(state: &State, disk: &str) -> Vec<(String, bool)> {
    volume(state, disk)
        .unwrap()
        .chain
        .iter()
        .map(|layer| (layer.layer.clone(), layer.is() == Is::Live))
        .collect()
}

fn layers(names: &[&str], live: &str) -> Vec<(String, bool)> {
    (names.iter().map(|name| (String::from(*name), false)))
        .chain([(String::from(live), true)])
        .collect()
}

fn known(state: &State, layer: &str) -> bool {
    stored_layer(state, &disk_layer(layer)).is_some()
}

#[test]
fn a_stopped_machine_becomes_what_it_was_at_its_point_and_starts_from_there() {
    let mut state = tree(crate::rules::FOURTEENTH);
    let points = state.table::<Points>().in_order().cloned().collect::<Vec<_>>();
    went(go(&mut state, "m1", "p1", &[("d1", "l9")]));
    assert_eq!(chain(&state, "d1"), layers(&["base", "f1"], "l9"));
    let size = volume(&state, "d1").unwrap().size;
    assert_eq!((size, disk_at(&state, "d1").unwrap().size), (GIB, GIB));
    let machine = machine_at(&state, "m1").unwrap();
    assert_eq!(machine.from.as_deref(), Some("p1"));
    assert_eq!(machine.phase(), Phase::Stopped);
    assert_eq!(machine.wanted(), Phase::Running);
    assert_eq!(machine.on.as_deref(), Some("w1"));
    assert_eq!(machine.ended, None);
    assert_eq!(
        machine.shape,
        Some(shape("d1", 2)),
        "it keeps its own disk, and has the processors of the point"
    );
    assert!(!known(&state, "l1"), "what only it wrote since is let go");
    assert!(!known(&state, "f2"));
    assert!(known(&state, "f1") && known(&state, "l9"));
    assert_eq!(chain(&state, "p1-d"), layers(&["base", "f1"], "p1-l"));
    let after = state.table::<Points>().in_order().cloned().collect::<Vec<_>>();
    assert_eq!(after, points, "every point stays");
}

#[test]
fn a_machine_goes_to_a_point_of_another_machine_of_its_tree_and_back() {
    let mut state = tree(crate::rules::FOURTEENTH);
    assert_eq!(go_to_point_refused(&state, "m1", "p2"), None);
    went(go(&mut state, "m1", "p2", &[("d1", "l9")]));
    assert_eq!(chain(&state, "d1"), layers(&["base", "f1", "g2"], "l9"));
    assert_eq!(
        chain(&state, "d2"),
        layers(&["base", "f1", "g2"], "l2"),
        "the machine that took it is not touched"
    );
    assert_eq!(
        machine_at(&state, "m1").unwrap().from.as_deref(),
        Some("p2")
    );
    let stopped_again = |machine: &mut proto::Placed| {
        machine.from = None;
        machine.set_wanted(Phase::Stopped);
    };
    change_machine(&mut state, "m1", stopped_again).unwrap();
    went(go(&mut state, "m1", "p1", &[("d1", "l10")]));
    assert_eq!(chain(&state, "d1"), layers(&["base", "f1"], "l10"));
    assert!(known(&state, "g2"), "the layer the other point has is kept");
}

#[test]
fn a_point_of_a_machine_that_has_nothing_in_common_is_refused() {
    let mut state = tree(crate::rules::FOURTEENTH);
    let refusal = refused(&mut state, "m1", "p3", &[("d1", "l9")]);
    assert!(refusal.reason.contains("nothing in common"), "{refusal:?}");
    assert_eq!(refusal.detail_type, "virtax.machine.NotRewound");
    assert_eq!(go_to_point_refused(&state, "m1", "p3"), Some(refusal));

    // The layer an image has is under every machine of that image.
    let mut state = at(crate::rules::FOURTEENTH);
    disk(&mut state, "d1", GIB, &["image", "f1"], "l1");
    disk(&mut state, "p2-d", GIB, &["image", "g1"], "p2-l");
    let Ok(_) = state.put::<Images>(proto::ImageLayer {
        digest: String::from("sha256:1"),
        layer: String::from("image"),
        ..Default::default()
    });
    stopped(&mut state, "m1", "d1");
    point(&mut state, "p2", "m2", "p2-d");
    let refusal = refused(&mut state, "m1", "p2", &[("d1", "l9")]);
    assert!(refusal.reason.contains("nothing in common"), "{refusal:?}");
}

#[test]
fn a_machine_that_runs_or_whose_disk_is_not_let_go_is_not_put_anywhere() {
    let mut state = tree(crate::rules::FOURTEENTH);
    let run = |machine: &mut proto::Placed| {
        machine.set_phase(Phase::Running);
        machine.set_wanted(Phase::Running);
        machine.on = Some(String::from("w1"));
    };
    change_machine(&mut state, "m2", run).unwrap();
    let refusal = refused(&mut state, "m2", "p1", &[("d2", "l9")]);
    assert_eq!(refusal.detail_type, "virtax.machine.WrongPhase");

    assert!(rests(&state, "m1") && !rests(&state, "m2") && !rests(&state, "m9"));
    edit_volume(&mut state, "d1", |volume| {
        volume.held = Some(String::from("w1"));
    });
    let refusal = refused(&mut state, "m1", "p1", &[("d1", "l9")]);
    assert!(refusal.reason.contains("not let the disk d1 go"));
    assert!(!rests(&state, "m1"));
    assert_eq!(
        go_to_point_refused(&state, "m1", "p1"),
        None,
        "it can go once the disk is let go"
    );
}

#[test]
fn a_point_failed_or_not_ready_and_a_disk_without_a_new_layer_are_refused() {
    let mut state = tree(crate::rules::FOURTEENTH);
    let refusal = refused(&mut state, "m1", "p1", &[]);
    assert!(refusal.reason.contains("a new live layer for every disk"));
    assert_eq!(
        refused(&mut state, "m1", "p9", &[]).detail_type,
        "virtax.machine.NoSuchPoint"
    );
    state.update::<Points, _>(&String::from("p1"), |point| point.ready = false);
    assert_eq!(
        refused(&mut state, "m1", "p1", &[("d1", "l9")]).detail_type,
        "virtax.machine.NotReady"
    );
    state.update::<Points, _>(&String::from("p1"), |point| {
        point.failed = Some(String::from("why"));
    });
    assert_eq!(
        refused(&mut state, "m1", "p1", &[("d1", "l9")]).detail_type,
        "virtax.machine.PointFailed"
    );
}

#[test]
fn below_the_fourteenth_rules_nothing_is_put_at_a_point() {
    let mut state = tree(crate::rules::THIRTEENTH);
    let refusal = refused(&mut state, "m1", "p1", &[("d1", "l9")]);
    assert!(refusal.reason.contains("the change is empty"), "{refusal:?}");
}
