//! A machine taken back in place to the last point its caller took of it:
//! what the worker orders and in which order, and what it refuses.

use super::alter::did_of;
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

async fn captured(bench: &Bench, machine: &str, point: &str) {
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

async fn rewound(bench: &Bench, machine: &str, point: &str) -> Result<Rewound, NotBack> {
    let (back, went) = tokio::sync::oneshot::channel();
    let (answer, _) = tokio::sync::oneshot::channel();
    bench
        .asking
        .send(crate::peers::Asking {
            asked: crate::peers::Asked::Rewind {
                machine: machine.into(),
                point: point.into(),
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
        Err(NotBack::Refused(why)) => why,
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
fn asked_back(bench: &Bench, machine: &str) -> Vec<(bool, std::time::Instant)> {
    did_of(&bench.processes, machine)
        .into_iter()
        .filter_map(|did| match did {
            Did::AskedBack { only_check, since } => Some((only_check, since)),
            _ => None,
        })
        .collect()
}

fn disks_back(bench: &Bench) -> Vec<(String, String, std::time::Instant)> {
    bench.here.lock().unwrap().rewound.clone()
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
        let (volume, layer, disk) = &disks[round - 1];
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

/// Refused before anything is asked of the vmm or the storage server.
#[tokio::test]
async fn a_point_the_machine_does_not_stand_on_is_refused_and_nothing_is_ordered() {
    let bench = bench().await;
    runs(&bench, "m-one").await;
    let words = why(rewound(&bench, "m-one", "p-none").await);
    assert!(words.contains("no such point"), "{words}");
    captured(&bench, "m-one", "p-first").await;
    captured(&bench, "m-one", "p-second").await;
    let words = why(rewound(&bench, "m-one", "p-first").await);
    assert!(words.contains("no longer stands on the point"), "{words}");
    bench
        .local
        .change(|state| {
            let mut other = state.points[&PointId::from("p-second")].clone();
            other.of = "m-other".into();
            state.points.insert("p-other".into(), other);
        })
        .unwrap();
    let words = why(rewound(&bench, "m-one", "p-other").await);
    assert!(words.contains("is of the machine m-other"), "{words}");
    let words = why(rewound(&bench, "m-none", "p-second").await);
    assert!(words.contains("no such machine"), "{words}");
    assert_eq!(
        (asked_back(&bench, "m-one").len(), disks_back(&bench)),
        (0, vec![])
    );
    rewound(&bench, "m-one", "p-second")
        .await
        .expect("the last point is the one it stands on");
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
        let said = why(rewound(&bench, "m-again", "p-again").await);
        assert!(said.contains(words), "{said}");
    }
    assert_eq!(disks_back(&bench), vec![]);
    bench.end().await;
}

/// The vmm holds a device that does not go back: no disk is touched and the
/// machine runs on.
#[tokio::test]
async fn a_vmm_that_cannot_is_asked_first_and_the_machine_runs_on() {
    let bench = bench().await;
    runs(&bench, "m-no-check").await;
    captured(&bench, "m-no-check", "p").await;
    let words = why(rewound(&bench, "m-no-check", "p").await);
    assert_eq!(words, "a device of it does not go back");
    assert_eq!(disks_back(&bench), vec![]);
    assert_eq!(bench.phase("m-no-check"), Phase::Running);
    captured(&bench, "m-no-check", "p-later").await;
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
