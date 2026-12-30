//! A machine taken back in place to a point its caller took of it: what the
//! worker orders and in which order, what it refuses, and how a way back that
//! was cut off is finished.

use super::alter::did_of;
use super::ended_starting::called_off;
use super::*;
use crate::work::rewind::{NotBack, Rewound};

async fn bench() -> Bench {
    Bench::prepared(Silences::default(), |_, _, here| {
        here.lock().unwrap().rewinds = true;
    })
    .await
}

async fn runs(bench: &Bench, machine: &str) {
    bench.create(machine, "10.64.0.3").await;
    want(&bench.local, phase_of(machine, Phase::Running)).await;
}

pub(super) async fn captured(bench: &Bench, machine: &str, point: &str) {
    want(
        &bench.local,
        Want::Capture {
            machine: machine.into(),
            point: point.into(),
        },
    )
    .await;
    want(
        &bench.local,
        Want::Wait {
            on: Awaited::Ready {
                point: point.into(),
            },
            seconds: 60,
        },
    )
    .await;
}

pub(super) async fn rewound(bench: &Bench, machine: &str, point: &str) -> Result<Rewound, NotBack> {
    rewound_at(bench, machine, point, 0).await
}

/// As [`rewound`], asked by one that has seen the cluster at `at`.
async fn rewound_at(
    bench: &Bench,
    machine: &str,
    point: &str,
    at: u64,
) -> Result<Rewound, NotBack> {
    let (back, went) = tokio::sync::oneshot::channel();
    let (answer, _) = tokio::sync::oneshot::channel();
    bench
        .asking
        .send(crate::peers::Asking {
            asked: crate::peers::Asked::Rewind {
                machine: machine.into(),
                point: point.into(),
                at,
                back,
            },
            answer,
            since: Instant::now(),
        })
        .await
        .expect("the worker takes what it is asked");
    tokio::time::timeout(Duration::from_secs(30), went)
        .await
        .expect("a rewind is answered")
        .expect("a rewind is answered")
}

fn why(answer: Result<Rewound, NotBack>) -> String {
    match answer {
        Err(NotBack::Refused(why) | NotBack::Elsewhere(why)) => why,
        other => panic!("not refused: {other:?}"),
    }
}

fn live(bench: &Bench, machine: &str) -> String {
    let volume = VolumeName::from(format!("{machine}.root").as_str());
    bench.local.state().volumes[&volume]
        .live
        .clone()
        .expect("a live layer")
        .0
}

/// When the vmm of `machine` was asked whether it can go back, and to go.
pub(super) fn asked_back(bench: &Bench, machine: &str) -> Vec<(bool, std::time::Instant)> {
    did_of(&bench.processes, machine)
        .into_iter()
        .filter_map(|did| match did {
            Did::AskedBack {
                only_check, since, ..
            } => Some((only_check, since)),
            _ => None,
        })
        .collect()
}

pub(super) type DiskBack = (String, String, Option<String>, std::time::Instant);

pub(super) fn disks_back(bench: &Bench) -> Vec<DiskBack> {
    bench.here.lock().unwrap().rewound.clone()
}

/// The last layer each region of a machine's memory had at `point`, and the
/// last its only disk had, as the cluster records them.
pub(super) fn at_the_point(bench: &Bench, point: &str) -> (Vec<String>, Option<String>) {
    let state = bench.local.state();
    let taken = (state.points[&PointId::from(point)].taken.as_ref()).expect("it is taken");
    let last = |region: &crate::state::Region| region.layers.last().expect("a layer").0.clone();
    let disk = &state.volumes[&taken.disks[0].volume];
    (
        taken.memory.iter().map(last).collect(),
        disk.frozen.last().map(|layer| layer.0.clone()),
    )
}

/// Waits until `done` holds of what the vmm keeps.
pub(super) async fn vmm_until(vmm: &Mutex<Held>, what: &str, done: impl Fn(&Held) -> bool) {
    let since = Instant::now();
    while !done(&vmm.lock().unwrap()) {
        assert!(since.elapsed() < Duration::from_secs(40), "{what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

pub(super) fn runs_now(held: &Held) -> bool {
    let running = i32::from(machine::Phase::Running);
    (held.holding.as_ref()).is_some_and(|(_, phase)| *phase == running)
}

/// The point whose memory the machine last went back to, if it went.
pub(super) fn memory_of(held: &Held) -> Option<String> {
    held.did.iter().rev().find_map(|did| match did {
        Did::AskedBack {
            point,
            only_check: false,
            ..
        } => Some(point.clone()),
        _ => None,
    })
}

/// The vmm says it can before the disk goes back, the disk goes back before
/// the memory does, and the machine runs again: once, and as often as asked,
/// with the cluster's record of it the same throughout.
#[tokio::test]
async fn a_machine_goes_back_disks_between_the_vmm_s_check_and_its_memory_as_often_as_asked() {
    let bench = bench().await;
    runs(&bench, "m-back").await;
    captured(&bench, "m-back", "p-back").await;
    let id = MachineId::from("m-back");
    let before = bench.local.state().machines[&id].clone();
    let live = live(&bench, "m-back");
    for round in 1..=3 {
        rewound(&bench, "m-back", "p-back")
            .await
            .unwrap_or_else(|error| panic!("round {round}: {error:?}"));
        let (asked, disks) = (asked_back(&bench, "m-back"), disks_back(&bench));
        assert_eq!((asked.len(), disks.len()), (2 * round, round));
        let [(true, check), (false, memory)] = asked[2 * round - 2..] else {
            panic!("a check and then the way back: {asked:?}");
        };
        let (volume, layer, _, disk) = &disks[round - 1];
        assert_eq!((volume.as_str(), layer), ("m-back.root", &live));
        assert!(
            check < *disk && *disk < memory,
            "the check, the disk, the memory"
        );
        assert_eq!(bench.phase("m-back"), Phase::Running);
    }
    let state = bench.local.state();
    let after = &state.machines[&id];
    assert_eq!(
        (&after.regions, &after.disks, &after.on),
        (&before.regions, &before.disks, &before.on)
    );
    bench.end().await;
}

/// Any point still kept, earlier or later than the one it came from last: the
/// vmm and the storage server are each told the layers that point had, and no
/// later point is let go of.
#[tokio::test]
async fn a_machine_goes_to_any_point_kept_of_it_an_earlier_or_a_later_one() {
    let bench = bench().await;
    runs(&bench, "m-any").await;
    let vmm = vmm_of(&bench.processes, "m-any");
    let points = ["p-1", "p-2", "p-3"];
    for point in points {
        captured(&bench, "m-any", point).await;
    }
    let mut had: Vec<_> = points.iter().map(|at| at_the_point(&bench, at)).collect();
    assert!(
        had[0].0 != had[1].0 && had[1].0 != had[2].0,
        "each point has a layer of its own: {had:?}"
    );
    for at in [0, 2, 1, 1, 0, 2] {
        rewound(&bench, "m-any", points[at])
            .await
            .unwrap_or_else(|error| panic!("to {}: {error:?}", points[at]));
        let asked = did_of(&bench.processes, "m-any").into_iter().rev();
        let mut asked = asked.filter_map(|did| match did {
            Did::AskedBack { point, layers, .. } => Some((point, layers)),
            _ => None,
        });
        let told = (points[at].to_owned(), had[at].0.clone());
        assert_eq!(
            (asked.next(), asked.next()),
            (Some(told.clone()), Some(told))
        );
        let disks = disks_back(&bench);
        assert_eq!(disks.last().expect("a disk went back").2, had[at].1);
        assert_eq!(bench.phase("m-any"), Phase::Running);
    }
    // One taken after going back is one more of them, and one its caller
    // removed is none.
    rewound(&bench, "m-any", "p-1").await.expect("it goes back");
    (bench.local)
        .change(|state| state.points.remove(&PointId::from("p-2")))
        .unwrap();
    captured(&bench, "m-any", "p-4").await;
    let kept: Vec<String> = vmm.lock().unwrap().points.iter().cloned().collect();
    assert_eq!(kept, ["p-1", "p-3", "p-4"]);
    had.push(at_the_point(&bench, "p-4"));
    for (at, point) in [(2, "p-3"), (3, "p-4"), (0, "p-1")] {
        rewound(&bench, "m-any", point)
            .await
            .unwrap_or_else(|error| panic!("to {point}: {error:?}"));
        assert_eq!(disks_back(&bench).last().unwrap().2, had[at].1);
    }
    let words = why(rewound(&bench, "m-any", "p-2").await);
    assert!(words.contains("no such point"), "{words}");
    bench.end().await;
}

/// A layer the disk passed over on its way back stays while a point kept
/// stands on it, and leaves the record and the disk's chain once that point is
/// gone; the machine goes to the points left as before.
#[tokio::test]
async fn a_layer_passed_over_leaves_the_record_once_no_point_stands_on_it() {
    let bench = bench().await;
    runs(&bench, "m-over").await;
    for point in ["p-1", "p-2", "p-3"] {
        captured(&bench, "m-over", point).await;
    }
    let root = VolumeName::from("m-over.root");
    let over = at_the_point(&bench, "p-2").1.expect("a frozen layer");
    let layer = LayerName::from(over.as_str());
    let told = (
        live(&bench, "m-over"),
        vec![(over.clone(), vec![over.clone()])],
    );
    (bench.here.lock().unwrap().passed_over).insert(root.0.clone(), told);
    (bench.local)
        .change(|state| {
            let known = state.layers.get_mut(&layer).expect("the point's layer");
            known.is = crate::state::LayerIs::Frozen { whole: true };
        })
        .unwrap();
    bench.local.at_the_tenth_rules();
    rewound(&bench, "m-over", "p-1")
        .await
        .expect("it goes back");
    let has = || (bench.local.state().volumes[&root].frozen).contains(&layer);
    let out = || {
        let done = bench.here.lock().unwrap().unchained.clone();
        done.contains(&(root.0.clone(), vec![over.clone()]))
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(has() && !out(), "a point kept stands on it");
    (bench.local)
        .change(|state| {
            let gone = state
                .points
                .remove(&PointId::from("p-2"))
                .expect("it is kept");
            for disk in gone.taken.expect("it is taken").disks {
                state.volumes.remove(&disk.volume);
            }
        })
        .unwrap();
    let since = Instant::now();
    while has() || !out() {
        assert!(since.elapsed() < Duration::from_secs(20), "it is taken out");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    for point in ["p-3", "p-1"] {
        rewound(&bench, "m-over", point)
            .await
            .unwrap_or_else(|error| panic!("to {point}: {error:?}"));
    }
    bench.end().await;
}

/// Refused before anything is asked of the vmm or the storage server.
#[tokio::test]
async fn a_point_the_machine_does_not_stand_on_is_refused_and_nothing_is_ordered() {
    let bench = bench().await;
    runs(&bench, "m-one").await;
    let words = why(rewound(&bench, "m-one", "p-none").await);
    assert!(words.contains("no such point"), "{words}");
    captured(&bench, "m-one", "p-second").await;
    bench
        .local
        .change(|state| {
            let mut merged = state.points[&PointId::from("p-second")].clone();
            let taken = merged.taken.as_mut().expect("it is taken");
            taken.memory[0].layers = vec!["a-layer-merged-since".into()];
            state.points.insert("p-merged".into(), merged);
            let mut other = state.points[&PointId::from("p-second")].clone();
            other.of = "m-other".into();
            state.points.insert("p-other".into(), other);
        })
        .unwrap();
    let words = why(rewound(&bench, "m-one", "p-other").await);
    assert!(words.contains("is of the machine m-other"), "{words}");
    let words = why(rewound(&bench, "m-one", "p-merged").await);
    assert!(words.contains("no longer stands on the point"), "{words}");
    let words = why(rewound(&bench, "m-none", "p-second").await);
    assert!(words.contains("no such machine"), "{words}");
    assert_eq!(
        (asked_back(&bench, "m-one").len(), disks_back(&bench)),
        (0, vec![])
    );
    rewound(&bench, "m-one", "p-second")
        .await
        .expect("it stands on this one");
    bench.end().await;
}

/// A machine stopped and started again has nothing of the point in memory.
#[tokio::test]
async fn a_machine_started_again_since_the_point_is_refused() {
    let bench = bench().await;
    runs(&bench, "m-again").await;
    captured(&bench, "m-again", "p-again").await;
    for (wanted, words) in [
        (Phase::Stopped, "not running"),
        (Phase::Running, "no longer stands on the point"),
    ] {
        want(
            &bench.local,
            Want::Want {
                machine: "m-again".into(),
                phase: wanted,
            },
        )
        .await;
        want(&bench.local, phase_of("m-again", wanted)).await;
        let answer = rewound(&bench, "m-again", "p-again").await;
        assert_eq!(
            matches!(answer, Err(NotBack::Elsewhere(_))),
            wanted == Phase::Running,
            "one that runs is told apart, as it can be started from the point: {answer:?}"
        );
        let said = why(answer);
        assert!(said.contains(words), "{said}");
    }
    assert_eq!(disks_back(&bench), vec![]);
    bench.end().await;
}

/// The vmm holds a device that does not go back: no disk is touched and the
/// machine runs on. Only one that never does is worth a start from the point:
/// what may pass is no reason to stop the machine.
#[tokio::test]
async fn a_vmm_that_cannot_is_asked_first_and_the_machine_runs_on() {
    let bench = bench().await;
    for (machine, never) in [("m-no-check", true), ("m-no-check-now", false)] {
        runs(&bench, machine).await;
        let point = format!("p-of-{machine}");
        captured(&bench, machine, &point).await;
        let answer = rewound(&bench, machine, &point).await;
        let elsewhere = matches!(answer, Err(NotBack::Elsewhere(_)));
        assert_eq!(elsewhere, never, "{machine}: {answer:?}");
        assert_eq!(why(answer), "a device of it does not go back");
        assert_eq!(disks_back(&bench), vec![]);
        assert_eq!(bench.phase(machine), Phase::Running);
        captured(&bench, machine, &format!("later-{machine}")).await;
    }
    bench.end().await;
}

/// The storage server refuses the only disk: nothing went back, and the
/// machine runs on; asked again once it can, it goes back.
#[tokio::test]
async fn a_disk_the_storage_server_refuses_leaves_the_machine_running() {
    let bench = bench().await;
    runs(&bench, "m-disk").await;
    captured(&bench, "m-disk", "p").await;
    let volume = String::from("m-disk.root");
    bench.here.lock().unwrap().refuses_rewind.insert(volume);
    let words = why(rewound(&bench, "m-disk", "p").await);
    assert!(words.contains("one of its queues still runs"), "{words}");
    let asked = asked_back(&bench, "m-disk");
    assert!(matches!(asked[..], [(true, _)]), "only checked: {asked:?}");
    assert_eq!(bench.phase("m-disk"), Phase::Running);
    bench.here.lock().unwrap().refuses_rewind.clear();
    rewound(&bench, "m-disk", "p").await.expect("it goes back");
    bench.end().await;
}

/// The disk went back and the memory did not: the machine is not run on with
/// a memory that is not its disk's, and the caller is told it was ended.
#[tokio::test]
async fn a_machine_whose_memory_did_not_go_back_after_its_disk_is_ended() {
    let bench = bench().await;
    runs(&bench, "m-no-memory").await;
    captured(&bench, "m-no-memory", "p").await;
    match rewound(&bench, "m-no-memory", "p").await {
        Err(NotBack::Ended(why)) => {
            assert!(why.contains("its memory did not go back"), "{why}");
        }
        other => panic!("not ended: {other:?}"),
    }
    assert_eq!(disks_back(&bench).len(), 1);
    let words = why(rewound(&bench, "m-no-memory", "p").await);
    assert!(
        words.contains("not running") || words.contains("no longer stands on the point"),
        "{words}"
    );
    bench.end().await;
}

/// A storage server of a build before does not know the order: it is not
/// given one.
#[tokio::test]
async fn a_storage_server_of_a_build_before_is_given_no_order() {
    let bench = Bench::new().await;
    runs(&bench, "m-old").await;
    captured(&bench, "m-old", "p").await;
    let words = why(rewound(&bench, "m-old", "p").await);
    assert!(words.contains("takes no disk back"), "{words}");
    assert_eq!(
        (asked_back(&bench, "m-old").len(), disks_back(&bench)),
        (0, vec![])
    );
    bench.end().await;
}

pub(super) async fn disk_went_back(here: &Mutex<Here>) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while here.lock().unwrap().rewound.is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the disk is ordered back");
}

/// What the vmm of `id` keeps, there after the worker let that vmm go too.
/// Whether it ran its machine is said from now on.
pub(super) fn vmm_of(processes: &FakeProcesses, id: &str) -> Arc<Mutex<Held>> {
    let running = processes.running.lock().unwrap();
    let kept = running.values().find_map(|(_, vmm)| {
        let mut held = vmm.0.lock().unwrap();
        held.holding.as_ref().filter(|(of, _)| of.id == id)?;
        held.ran = false;
        Some(Arc::clone(&vmm.0))
    });
    kept.expect("a vmm holds the machine")
}

/// Waits until the cluster has `id` as stopped: its vmm never ran it on, with
/// its memory of after the point over a disk that may be at the point.
async fn ends_and_never_ran(local: &Arc<Local>, vmm: &Mutex<Held>, id: &str) {
    let on = Awaited::Phase {
        machine: id.into(),
        phase: Phase::Stopped,
    };
    want(local, Want::Wait { on, seconds: 40 }).await;
    let held = vmm.lock().unwrap();
    assert!(!held.ran, "it ran on");
    assert!(
        !held.did.iter().any(|did| matches!(
            did,
            Did::AskedBack {
                only_check: false,
                ..
            }
        )),
        "its memory was never taken back"
    );
}

fn ended(answer: Result<Rewound, NotBack>) -> String {
    match answer {
        Err(NotBack::Ended(why)) => {
            assert!(why.contains("so it was ended"), "{why}");
            why
        }
        other => panic!("not ended: {other:?}"),
    }
}

/// Points are taken until the memory under the machine is merged: the oldest
/// ones it can no longer go to, and says why, and of the newest it can go to
/// any, with every one of them kept.
#[tokio::test]
async fn past_many_points_it_still_goes_to_the_newest_of_them() {
    let bench = bench().await;
    runs(&bench, "m-many").await;
    let most = super::super::MOST_LAYERS / 2 + 1;
    for n in 0..most {
        captured(&bench, "m-many", &format!("p-{n}")).await;
    }
    tokio::time::timeout(Duration::from_secs(20), async {
        let layers = || {
            bench.local.state().machines[&MachineId::from("m-many")].regions[0]
                .layers
                .len()
        };
        while bench.memory.0.lock().unwrap().merged == 0 || layers() > super::super::MOST_LAYERS / 2
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the oldest layers are merged");
    let words = why(rewound(&bench, "m-many", "p-0").await);
    assert!(words.contains("merged with that of later ones"), "{words}");
    let vmm = vmm_of(&bench.processes, "m-many");
    let oldest = most - super::super::POINTS_KEEP + 1;
    for n in [oldest, most - 1, oldest + 3] {
        let point = format!("p-{n}");
        rewound(&bench, "m-many", &point)
            .await
            .unwrap_or_else(|error| panic!("{point} of {most}: {error:?}"));
        assert_eq!(memory_of(&vmm.lock().unwrap()), Some(point));
    }
    bench.end().await;
}

/// A machine with a few points, whose memory gets many more layers after them
/// than it may have, as from the points the worker takes for itself: the
/// layers between and over the points are merged, and it goes to each of them.
#[tokio::test]
async fn however_many_layers_come_after_its_points_it_still_goes_to_them() {
    let bench = bench().await;
    runs(&bench, "m-deep").await;
    let layers = || {
        bench.local.state().machines[&MachineId::from("m-deep")].regions[0]
            .layers
            .len()
    };
    let half = super::super::MOST_LAYERS / 2;
    for n in 0..half + 4 {
        let point = format!("p-{n}");
        captured(&bench, "m-deep", &point).await;
        if ![0, 3, 9].contains(&n) {
            let own = PointId::from(point.as_str());
            bench
                .local
                .change(|state| {
                    let point = state.points.get_mut(&own).expect("it is taken");
                    point.kept = Kept::ForTheMachineAlone;
                })
                .expect("the stand-in keeps its state");
        }
    }
    tokio::time::timeout(Duration::from_secs(20), async {
        while bench.memory.0.lock().unwrap().merged == 0 || layers() > half {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the layers between are merged");
    let vmm = vmm_of(&bench.processes, "m-deep");
    for point in ["p-0", "p-9", "p-3", "p-0"] {
        rewound(&bench, "m-deep", point)
            .await
            .unwrap_or_else(|error| panic!("{point}: {error:?}"));
        assert_eq!(memory_of(&vmm.lock().unwrap()).as_deref(), Some(point));
    }
    bench.end().await;
}

/// The cluster has frozen the machine's disk, as for a copy just made of it,
/// and the storage server still writes the layer the copy reads: the machine
/// goes back only once that layer is frozen, in the one written after it.
#[tokio::test]
async fn a_disk_the_cluster_has_frozen_is_frozen_here_before_it_goes_back() {
    let bench = bench().await;
    runs(&bench, "m-copied").await;
    captured(&bench, "m-copied", "p").await;
    let before = live(&bench, "m-copied");
    bench.here.lock().unwrap().freezing_slowly = true;
    bench
        .local
        .change(|state| {
            let volume = state.volumes.get_mut(&VolumeName::from("m-copied.root"));
            let volume = volume.expect("its disk");
            let copied = volume.live.replace("m-copied.root-after".into());
            volume.frozen.extend(copied);
        })
        .expect("the stand-in keeps its state");
    let here = bench.here.clone();
    let freezes = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let mut here = here.lock().unwrap();
        assert!(here.rewound.is_empty(), "the layer the copy reads is left");
        here.freezing_slowly = false;
    };
    let (answer, ()) = tokio::join!(rewound(&bench, "m-copied", "p"), freezes);
    answer.expect("it goes back once the disk is frozen");
    let written: Vec<String> = (disks_back(&bench).into_iter())
        .map(|(_, live, ..)| live)
        .collect();
    assert_eq!(written, ["m-copied.root-after"], "not to {before}");
    bench.end().await;
}

/// A worker that has not heard yet what the asker of a rewind has seen agreed
/// may know nothing of a copy just made: it orders nothing.
#[tokio::test]
async fn a_worker_behind_the_one_that_asks_takes_nothing_back() {
    let bench = bench().await;
    runs(&bench, "m-behind").await;
    captured(&bench, "m-behind", "p").await;
    let ahead = bench.local.position() + 1000;
    let words = why(rewound_at(&bench, "m-behind", "p", ahead).await);
    assert!(words.contains("has not heard yet"), "{words}");
    assert_eq!(disks_back(&bench), vec![]);
    assert!(asked_back(&bench, "m-behind").is_empty());
    assert_eq!(bench.phase("m-behind"), Phase::Running);
    let seen = bench.local.position();
    rewound_at(&bench, "m-behind", "p", seen)
        .await
        .expect("it has heard so far");
    bench.end().await;
}

/// The caller removes the point while the machine is halfway back to it: what
/// the point was is known here, and the way back is finished.
#[tokio::test]
async fn a_point_removed_while_the_machine_is_on_its_way_to_it_is_still_reached() {
    let bench = bench().await;
    runs(&bench, "m-gone-point").await;
    captured(&bench, "m-gone-point", "p").await;
    let vmm = vmm_of(&bench.processes, "m-gone-point");
    bench.here.lock().unwrap().dies_after_rewind = true;
    let here = bench.here.clone();
    let dies = async {
        disk_went_back(&here).await;
        (bench.local)
            .change(|state| state.points.remove(&PointId::from("p")))
            .expect("the point is taken out");
        here.lock().unwrap().dies_after_rewind = false;
        restart_storage(&here);
    };
    let (answer, ()) = tokio::join!(rewound(&bench, "m-gone-point", "p"), dies);
    answer.expect("it is finished");
    assert_eq!(memory_of(&vmm.lock().unwrap()).as_deref(), Some("p"));
    assert_eq!(bench.phase("m-gone-point"), Phase::Running);
    bench.end().await;
}

/// Nothing of the machine went back, and its vmm does not let it run on at
/// once: the caller is told that it is untouched and paused, and so it runs on
/// as it is, never to the point after all.
#[tokio::test]
async fn a_machine_told_untouched_runs_on_untouched_once_its_vmm_lets_it() {
    let bench = bench().await;
    runs(&bench, "m-untouched").await;
    captured(&bench, "m-untouched", "p").await;
    let volume = String::from("m-untouched.root");
    let vmm = vmm_of(&bench.processes, "m-untouched");
    let refusing = &bench.processes.starts.refusing_call_off;
    refusing.store(true, std::sync::atomic::Ordering::SeqCst);
    (bench.here.lock().unwrap())
        .refuses_rewind
        .insert(volume.clone());
    match rewound(&bench, "m-untouched", "p").await {
        Err(NotBack::Paused(why)) => {
            assert!(why.contains("nothing of the machine went back"), "{why}");
        }
        other => panic!("not told that it is paused: {other:?}"),
    }
    bench.here.lock().unwrap().refuses_rewind.remove(&volume);
    refusing.store(false, std::sync::atomic::Ordering::SeqCst);
    vmm_until(&vmm, "it runs again", runs_now).await;
    assert_eq!(disks_back(&bench).len(), 1, "no disk was asked for again");
    assert_eq!(memory_of(&vmm.lock().unwrap()), None);
    rewound(&bench, "m-untouched", "p")
        .await
        .expect("and it can go to the point again");
    bench.end().await;
}

/// The storage server takes the disk back and dies before it says so: nobody
/// knows whether the disk went back, so it is asked to again once it is there,
/// and the caller hears of nothing but a longer wait.
#[tokio::test]
async fn a_storage_server_that_dies_before_it_answers_is_asked_again() {
    let bench = bench().await;
    runs(&bench, "m-cut").await;
    captured(&bench, "m-cut", "p").await;
    let vmm = vmm_of(&bench.processes, "m-cut");
    bench.here.lock().unwrap().dies_after_rewind = true;
    bench.here.lock().unwrap().opens_none_by_itself = true;
    let here = bench.here.clone();
    let dies = async {
        disk_went_back(&here).await;
        here.lock().unwrap().dies_after_rewind = false;
        restart_storage(&here);
    };
    let (answer, ()) = tokio::join!(rewound(&bench, "m-cut", "p"), dies);
    answer.expect("it is finished");
    assert_eq!(disks_back(&bench).len(), 2, "the disk was ordered again");
    let held = vmm.lock().unwrap().did.clone();
    assert!(
        matches!(
            held[held.len() - 2..],
            [
                Did::AskedBack {
                    only_check: true,
                    ..
                },
                Did::AskedBack {
                    only_check: false,
                    ..
                }
            ]
        ),
        "checked again, and then its memory: {held:?}"
    );
    assert_eq!(bench.phase("m-cut"), Phase::Running);
    captured(&bench, "m-cut", "p-after").await;
    bench.end().await;
}

/// The storage server stays away for longer than the caller waits: the machine
/// is held still and says so, nothing else is done to it, and it goes on to
/// the point by itself once the storage server is there.
#[tokio::test]
async fn a_machine_held_on_its_way_goes_on_by_itself_once_it_can() {
    let bench = bench().await;
    runs(&bench, "m-held").await;
    captured(&bench, "m-held", "p").await;
    captured(&bench, "m-held", "p-last").await;
    let vmm = vmm_of(&bench.processes, "m-held");
    bench.here.lock().unwrap().dies_after_rewind = true;
    bench.here.lock().unwrap().opens_none_by_itself = true;
    match rewound(&bench, "m-held", "p").await {
        Err(NotBack::Held(why)) => assert!(why.contains("held still on its way"), "{why}"),
        other => panic!("not held: {other:?}"),
    }
    let words = why(rewound(&bench, "m-held", "p-last").await);
    assert!(
        words.contains("still on its way back to the point p,"),
        "{words}"
    );
    {
        let held = vmm.lock().unwrap();
        assert!(!held.ran && memory_of(&held).is_none(), "it is held still");
    }
    bench.here.lock().unwrap().dies_after_rewind = false;
    restart_storage(&bench.here);
    vmm_until(&vmm, "it runs again", runs_now).await;
    assert_eq!(memory_of(&vmm.lock().unwrap()).as_deref(), Some("p"));
    rewound(&bench, "m-held", "p-last")
        .await
        .expect("and goes to a later point");
    bench.end().await;
}

/// The storage server fails once while it takes the disk back, and does not
/// say that the disk is as it was: it is asked again.
#[tokio::test]
async fn a_disk_that_failed_once_on_its_way_back_is_taken_back_again() {
    let bench = bench().await;
    runs(&bench, "m-once").await;
    captured(&bench, "m-once", "p").await;
    let volume = String::from("m-once.root");
    bench.here.lock().unwrap().fails_rewind.insert(volume);
    let here = bench.here.clone();
    let mends = async {
        disk_went_back(&here).await;
        here.lock().unwrap().fails_rewind.clear();
    };
    let (answer, ()) = tokio::join!(rewound(&bench, "m-once", "p"), mends);
    answer.expect("it is finished");
    assert_eq!(bench.phase("m-once"), Phase::Running);
    bench.end().await;
}

/// The storage server fails each time it takes the only disk back, as when
/// what carries the order out panics, and does not say that the disk is as it
/// was: the machine is ended, and the cluster is told why.
#[tokio::test]
async fn a_disk_that_never_goes_back_ends_the_machine_and_says_why() {
    let bench = bench().await;
    bench.local.at_the_eleventh_rules();
    runs(&bench, "m-failed").await;
    captured(&bench, "m-failed", "p").await;
    let vmm = vmm_of(&bench.processes, "m-failed");
    let volume = String::from("m-failed.root");
    bench.here.lock().unwrap().fails_rewind.insert(volume);
    let why = ended(rewound(&bench, "m-failed", "p").await);
    assert!(why.contains("failed while carrying it out"), "{why}");
    ends_and_never_ran(&bench.local, &vmm, "m-failed").await;
    let id = MachineId::from("m-failed");
    let since = Instant::now();
    loop {
        let said = called_off(&bench.local, &id);
        if let Some((doing, said)) = said.first() {
            assert_eq!((*doing, said), (crate::state::Doing::Run, &why));
            break;
        }
        assert!(
            since.elapsed() < Duration::from_secs(20),
            "the cluster is told why it ended"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    bench.end().await;
}

/// The vmm of a machine that cannot go back whole does not stop it at once:
/// it stays held still, and is stopped at a later look.
#[tokio::test]
async fn a_machine_not_back_whole_whose_vmm_fails_to_stop_it_never_runs_on() {
    let bench = bench().await;
    runs(&bench, "m-stop").await;
    captured(&bench, "m-stop", "p").await;
    let volume = String::from("m-stop.root");
    bench.here.lock().unwrap().fails_rewind.insert(volume);
    let vmm = vmm_of(&bench.processes, "m-stop");
    vmm.lock().unwrap().fails_stops = 2;
    ended(rewound(&bench, "m-stop", "p").await);
    ends_and_never_ran(&bench.local, &vmm, "m-stop").await;
    assert_eq!(vmm.lock().unwrap().fails_stops, 0, "it was asked again");
    bench.end().await;
}

/// A machine whose worker died after its disk went back and before its memory
/// did, with another worker started since.
pub(super) struct LeftHalfway {
    local: Arc<Local>,
    pub(super) vmm: Arc<Mutex<Held>>,
    second: tokio::runtime::Runtime,
    stop: CancellationToken,
    _directory: tempfile::TempDir,
}

impl LeftHalfway {
    pub(super) fn end(self) {
        self.second.shutdown_background();
        self.stop.cancel();
    }
}

pub(super) async fn sleeps_and_wakes(local: &Arc<Local>, machine: &str) {
    for phase in [Phase::Hibernated, Phase::Running] {
        let wanted = Want::Want {
            machine: machine.into(),
            phase,
        };
        want(local, wanted).await;
        want(local, phase_of(machine, phase)).await;
    }
}

/// `then` is done to the storage server between the two workers.
async fn left_halfway(then: impl FnOnce(&mut Here)) -> LeftHalfway {
    left_halfway_to(("m", "p"), false, then).await
}

/// As [`left_halfway`], of a machine and the point it was on its way to: m to
/// its point p, or n, started from p, to the point q taken of m since. `slept`:
/// the machine was hibernated and woken before it went.
pub(super) async fn left_halfway_to(
    (goes, to): (&str, &str),
    slept: bool,
    then: impl FnOnce(&mut Here),
) -> LeftHalfway {
    let directory = tempfile::tempdir().unwrap();
    let local = Arc::new(
        Local::open(
            "worker-0".into(),
            directory.path().join("record.json"),
            || State::new(64 * MIB, Vec::new()),
        )
        .unwrap(),
    );
    let stop = CancellationToken::new();
    let link_at = directory.path().join("link.sock");
    let here: Arc<Mutex<Here>> = Arc::default();
    here.lock().unwrap().rewinds = true;
    here.lock().unwrap().rewinds_like = true;
    let storage = FakeStorage {
        cluster: local.clone(),
        kept: Arc::default(),
        here: here.clone(),
        lives: Arc::default(),
    };
    let (at, serving_stop) = (link_at.clone(), stop.clone());
    tokio::spawn(async move {
        virtax_program::serve_unix(
            tonic::transport::Server::builder().add_service(StorageLinkServer::new(storage)),
            &at,
            serving_stop,
        )
        .await
    });
    let processes = Arc::new(FakeProcesses {
        serving: Some(tokio::runtime::Handle::current()),
        ..FakeProcesses::default()
    });
    let memory = FakeMemory::default();
    // One worker on a runtime of its own, which ends as a killed process does.
    let start = || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let (peers, asked) = crate::peers::peers();
        let asking = peers.asking();
        let entered = runtime.enter();
        let worker = Worker::new(Parts {
            cluster: local.clone(),
            link: Link::open(link_at.clone(), local.clone()),
            memory: Arc::new(memory.clone()),
            processes: processes.clone(),
            paths: Paths {
                vmm: "virtax-vmm".into(),
                vmms: directory.path().join("vmm"),
                blocks: directory.path().join("blocks.sock"),
                held: directory.path().join("held.json"),
                taps: "vx".into(),
            },
            spare: 0,
            sockets: Sockets::default(),
            maker: None,
            network: None,
            nets: nets(),
        })
        .unwrap()
        .answering(asked);
        runtime.spawn(worker.work(stop.clone()));
        drop(entered);
        (runtime, asking)
    };
    let (first, asking) = start();
    want(
        &local,
        Want::Volume {
            volume: "m.root".into(),
            size: 64 * MIB,
            over: Vec::new(),
        },
    )
    .await;
    want(
        &local,
        Want::Create {
            machine: "m".into(),
            shape: Shape {
                cpus: 1,
                memory: 64 * MIB,
                boot: "root".into(),
                nets: eth0("10.64.0.3"),
            },
            boot: Boot::Kernel {
                kernel: "/kernel".into(),
                command_line: String::new(),
                assets: None,
            },
            disks: vec![Disk {
                name: "root".into(),
                volume: "m.root".into(),
            }],
            begin: None,
        },
    )
    .await;
    want(&local, phase_of("m", Phase::Running)).await;
    want(
        &local,
        Want::Capture {
            machine: "m".into(),
            point: "p".into(),
        },
    )
    .await;
    want(&local, until(Awaited::Ready { point: "p".into() })).await;
    if goes != "m" {
        want(
            &local,
            Want::CarryOn {
                point: "p".into(),
                machine: goes.into(),
            },
        )
        .await;
        want(&local, phase_of(goes, Phase::Running)).await;
        want(
            &local,
            Want::Capture {
                machine: "m".into(),
                point: to.into(),
            },
        )
        .await;
        want(&local, until(Awaited::Ready { point: to.into() })).await;
    }
    if slept {
        sleeps_and_wakes(&local, goes).await;
    }
    let vmm = vmm_of(&processes, goes);
    here.lock().unwrap().dies_after_rewind = true;
    let (back, _went) = tokio::sync::oneshot::channel();
    let (answer, _) = tokio::sync::oneshot::channel();
    asking
        .send(crate::peers::Asking {
            asked: crate::peers::Asked::Rewind {
                machine: goes.into(),
                point: to.into(),
                at: 0,
                back,
            },
            answer,
            since: Instant::now(),
        })
        .await
        .expect("the worker takes what it is asked");
    disk_went_back(&here).await;
    first.shutdown_background();
    let paused = i32::from(machine::Phase::Paused);
    let phase = |held: &Held| held.holding.as_ref().map(|(_, phase)| *phase);
    assert_eq!(phase(&vmm.lock().unwrap()), Some(paused));
    {
        let mut here = here.lock().unwrap();
        here.dies_after_rewind = false;
        then(&mut here);
    }
    let (second, _asking) = start();
    LeftHalfway {
        local,
        vmm,
        second,
        stop,
        _directory: directory,
    }
}

/// The worker started again finds the machine held still, takes it the rest of
/// the way to the point and lets it run on.
#[tokio::test]
async fn a_worker_started_again_finishes_a_machine_left_halfway_back() {
    let left = left_halfway(|_| {}).await;
    vmm_until(&left.vmm, "it runs again", runs_now).await;
    let went = memory_of(&left.vmm.lock().unwrap());
    assert_eq!(went.as_deref(), Some("p"), "with its memory at the point");
    left.end();
}

/// The worker started again finds the machine held still, and nothing takes
/// its disk back any more: the machine is ended and says why.
#[tokio::test]
async fn a_worker_started_again_ends_a_machine_that_cannot_be_finished() {
    let left = left_halfway(|here| {
        here.fails_rewind.insert("m.root".into());
    })
    .await;
    ends_and_never_ran(&left.local, &left.vmm, "m").await;
    let why = left.vmm.lock().unwrap().why_ended.clone();
    assert!(
        why.as_ref().is_some_and(|why| why.contains("failed while")),
        "its vmm says why it ended: {why:?}"
    );
    left.end();
}
