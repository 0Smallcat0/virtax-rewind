//! A machine that goes, in place, to a point of another machine begun from the
//! same one: what is got ready while it runs, what the vmm and the storage
//! server are asked, what sends it the other way, and how a way that was cut
//! off is finished.

use super::alter::did_of;
use super::rewound::{
    asked_back, at_the_point, captured, disks_back, left_halfway_to, rewound, runs_now,
    sleeps_and_wakes, vmm_until,
};
use super::*;
use crate::work::rewind::{NotBack, Rewound};

async fn bench() -> Bench {
    Bench::prepared(Silences::default(), |_, _, here| {
        let mut here = here.lock().unwrap();
        here.rewinds = true;
        here.rewinds_like = true;
    })
    .await
}

/// `one` runs with the points p-base and p-late, and `other` was started from
/// the first of them.
async fn two_of_a_kind(bench: &Bench, one: &str, other: &str) {
    bench.create(one, "10.64.0.3").await;
    want(&bench.local, phase_of(one, Phase::Running)).await;
    captured(bench, one, "p-base").await;
    want(
        &bench.local,
        Want::CarryOn {
            point: "p-base".into(),
            machine: other.into(),
        },
    )
    .await;
    want(&bench.local, phase_of(other, Phase::Running)).await;
    captured(bench, one, "p-late").await;
}

/// The layers a point's memory and its only disk are made of, as the cluster
/// records them.
fn made_of(bench: &Bench, point: &str) -> (Vec<MemoryLayerName>, Vec<String>) {
    let state = bench.local.state();
    let taken = (state.points[&PointId::from(point)].taken.as_ref()).expect("it is taken");
    let disk = &state.volumes[&taken.disks[0].volume];
    (
        taken.memory[0].layers.clone(),
        disk.frozen.iter().map(|layer| layer.0.clone()).collect(),
    )
}

/// What the vmm of `machine` was asked to take from another point, and whether
/// that was only to look.
fn asked_across(bench: &Bench, machine: &str) -> Vec<(bool, Vec<String>, Option<vmm::Across>)> {
    did_of(&bench.processes, machine)
        .into_iter()
        .filter_map(|did| match did {
            Did::AskedBack {
                only_check,
                layers,
                across,
                ..
            } => Some((only_check, layers, across)),
            _ => None,
        })
        .collect()
}

fn elsewhere(answer: Result<Rewound, NotBack>) -> String {
    match answer {
        Err(NotBack::Elsewhere(why)) => why,
        other => panic!("not sent the other way: {other:?}"),
    }
}

/// How many regions are mapped into a memory made only to copy from.
fn made_beside(bench: &Bench) -> usize {
    let module = bench.memory.0.lock().unwrap();
    (module.mapped.iter())
        .filter(|(region, memory)| {
            memory.starts_with("virtax-across") && module.regions.contains_key(*region)
        })
        .count()
}

/// The point a vmm was last told to go to, and whether across.
fn last_went(vmm: &Mutex<Held>) -> Option<(String, bool)> {
    (vmm.lock().unwrap().did.iter().rev()).find_map(|did| match did {
        Did::AskedBack {
            point,
            only_check: false,
            across,
            ..
        } => Some((point.clone(), across.is_some())),
        _ => None,
    })
}

/// Nothing of `machine` was held still, ordered or made.
fn nothing_was_done(bench: &Bench, machine: &str) {
    assert_eq!(asked_back(bench, machine).len(), 0, "its vmm was asked");
    assert_eq!(disks_back(bench), vec![], "a disk was ordered back");
    assert_eq!(bench.phase(machine), Phase::Running);
}

/// The disk is read ahead before the vmm is asked, both go to the last layers
/// the two share, what the other wrote since is copied over them, and the
/// cluster's record of the machine is what it was. It can do so again, and go
/// to a point of its own after.
#[tokio::test]
async fn it_goes_to_a_later_point_of_the_machine_it_came_from() {
    let bench = bench().await;
    two_of_a_kind(&bench, "m-a", "m-b").await;
    captured(&bench, "m-b", "p-own").await;
    let (memory, disk) = made_of(&bench, "p-late");
    let (shared, _) = at_the_point(&bench, "p-base");
    let late = memory.last().expect("a layer").clone();
    assert_ne!(
        shared,
        std::slice::from_ref(&late.0),
        "p-late has a layer of its own"
    );
    (bench.memory.0.lock().unwrap().layer_holds)
        .insert(late, vec![(8192, 4096), (0, 4096), (12288, 4096)]);
    let record = || {
        let state = bench.local.state();
        let machine = &state.machines[&MachineId::from("m-b")];
        let volume = &state.volumes[&machine.disks[0].volume];
        (machine.clone(), volume.clone())
    };
    let before = record();
    for times in 1..=2 {
        rewound(&bench, "m-b", "p-late")
            .await
            .unwrap_or_else(|error| panic!("time {times}: {error:?}"));
        let asked = asked_across(&bench, "m-b");
        assert_eq!(asked.len(), 2 * times);
        for (at, (only_check, layers, across)) in asked[2 * (times - 1)..].iter().enumerate() {
            assert_eq!((*only_check, layers), (at == 0, &shared));
            let across = across.as_ref().expect("it is told what to copy");
            assert!(!across.state.is_empty() && across.memory.starts_with("virtax-across"));
            let runs: Vec<_> = (across.runs.iter())
                .map(|run| (run.start, run.size))
                .collect();
            assert_eq!(runs, [(0, 4096), (8192, 8192)]);
        }
        let ordered = bench.here.lock().unwrap().rewound_like.clone();
        let like = |ahead| (String::from("m-b.root"), disk.clone(), ahead);
        assert_eq!(ordered.len(), 2 * times);
        assert_eq!(ordered[2 * (times - 1)..], [like(true), like(false)]);
        assert_eq!(bench.phase("m-b"), Phase::Running);
        assert_eq!(record(), before, "the record of it is as it was");
    }
    rewound(&bench, "m-b", "p-own")
        .await
        .expect("it still goes to a point of its own");
    let (_, layers, across) = asked_across(&bench, "m-b").pop().expect("it was asked");
    assert_eq!((layers, across), (at_the_point(&bench, "p-own").0, None));
    let since = Instant::now();
    while made_beside(&bench) > 0 {
        assert!(
            since.elapsed() < Duration::from_secs(20),
            "what was made to copy from is given back"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    bench.end().await;
}

/// More than the storage server takes: the machine runs on, never held still,
/// and its caller is told to start it from the point.
#[tokio::test]
async fn too_much_to_copy_is_found_before_the_machine_is_held_still() {
    let bench = bench().await;
    two_of_a_kind(&bench, "m-a", "m-b").await;
    (bench.here.lock().unwrap().refuses_ahead).insert(String::from("m-b.root"));
    elsewhere(rewound(&bench, "m-b", "p-late").await);
    nothing_was_done(&bench, "m-b");
    let (late, _) = made_of(&bench, "p-late");
    let much = vec![(0, (512 << 20) + 4096)];
    {
        let mut here = bench.here.lock().unwrap();
        here.refuses_ahead.clear();
        here.rewound_like.clear();
    }
    (bench.memory.0.lock().unwrap().layer_holds).insert(late.last().unwrap().clone(), much);
    elsewhere(rewound(&bench, "m-b", "p-late").await);
    nothing_was_done(&bench, "m-b");
    assert!(bench.here.lock().unwrap().rewound_like.is_empty());
    bench.end().await;
}

/// Two machines that share nothing, and a storage server of a build before.
#[tokio::test]
async fn what_shares_no_layer_or_no_build_goes_the_other_way() {
    let bench = bench().await;
    two_of_a_kind(&bench, "m-a", "m-b").await;
    bench.create("m-c", "10.64.0.9").await;
    want(&bench.local, phase_of("m-c", Phase::Running)).await;
    captured(&bench, "m-c", "p-c").await;
    elsewhere(rewound(&bench, "m-b", "p-c").await);
    elsewhere(rewound(&bench, "m-c", "p-late").await);
    for machine in ["m-b", "m-c"] {
        nothing_was_done(&bench, machine);
    }
    assert!(bench.here.lock().unwrap().rewound_like.is_empty());
    bench.end().await;

    let before = Bench::prepared(Silences::default(), |_, _, here| {
        here.lock().unwrap().rewinds = true;
    })
    .await;
    two_of_a_kind(&before, "m-a", "m-b").await;
    elsewhere(rewound(&before, "m-b", "p-late").await);
    nothing_was_done(&before, "m-b");
    before.end().await;
}

/// The worker is killed once the disk went and before the memory did: the one
/// started again gets ready anew what the machine takes from the other, and
/// takes it the rest of the way.
#[tokio::test]
async fn a_worker_started_again_finishes_a_way_across() {
    let left = left_halfway_to(("n", "q"), false, |_| {}).await;
    vmm_until(&left.vmm, "it runs again", runs_now).await;
    assert_eq!(last_went(&left.vmm), Some((String::from("q"), true)));
    left.end();
}

/// Its layers lie over the point's still, but the vmm it woke in has never
/// heard of the point: it is asked, says so, and is given the point's state
/// while the machine runs on. Nothing is copied. A point taken since is one its
/// vmm knows.
#[tokio::test]
async fn a_machine_that_slept_goes_to_its_points_from_before() {
    let bench = bench().await;
    bench.create("m-a", "10.64.0.3").await;
    want(&bench.local, phase_of("m-a", Phase::Running)).await;
    captured(&bench, "m-a", "p-before").await;
    sleeps_and_wakes(&bench.local, "m-a").await;
    let (last, _) = at_the_point(&bench, "p-before");
    rewound(&bench, "m-a", "p-before")
        .await
        .expect("it goes in place");
    let asked: Vec<_> = (asked_across(&bench, "m-a").into_iter())
        .map(|(only_check, layers, across)| (only_check, layers, across.map(|across| across.runs)))
        .collect();
    assert_eq!(
        asked,
        [
            (true, last.clone(), None),
            (true, last.clone(), Some(vec![])),
            (false, last, Some(vec![])),
        ]
    );
    assert_eq!(bench.phase("m-a"), Phase::Running);
    captured(&bench, "m-a", "p-since").await;
    rewound(&bench, "m-a", "p-since")
        .await
        .expect("it knows this one");
    let since = asked_across(&bench, "m-a").split_off(3);
    assert!(
        since.len() == 2 && since.iter().all(|(_, _, across)| across.is_none()),
        "{since:?}"
    );
    bench.end().await;
}

/// As above, with the worker killed once the disk went: the one started again
/// finds a machine held still whose vmm does not know the point.
#[tokio::test]
async fn a_worker_started_again_finishes_the_way_of_a_machine_that_slept() {
    let left = left_halfway_to(("m", "p"), true, |_| {}).await;
    vmm_until(&left.vmm, "it runs again", runs_now).await;
    assert_eq!(last_went(&left.vmm), Some((String::from("p"), true)));
    left.end();
}
