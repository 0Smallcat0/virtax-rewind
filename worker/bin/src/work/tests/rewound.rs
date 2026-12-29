//! A machine taken back in place to the last point its caller took of it:
//! what the worker orders and in which order, and what it refuses.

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
/// The cluster has frozen the machine's disk, as for a copy just made of it,
/// and the storage server still writes the layer the copy reads: that layer
/// does not go back.
#[tokio::test]
async fn a_disk_the_cluster_has_frozen_does_not_go_back_before_it_is_frozen_here() {
    let bench = bench().await;
    runs(&bench, "m-copied").await;
    captured(&bench, "m-copied", "p").await;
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
    let words = why(rewound(&bench, "m-copied", "p").await);
    assert!(words.contains("has been frozen since the point"), "{words}");
    assert_eq!(disks_back(&bench), vec![], "the layer the copy reads is left");
    assert!(asked_back(&bench, "m-copied").is_empty());
    assert_eq!(bench.phase("m-copied"), Phase::Running);
    bench.here.lock().unwrap().freezing_slowly = false;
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

async fn disk_went_back(here: &Mutex<Here>) {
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
fn vmm_of(processes: &FakeProcesses, id: &str) -> Arc<Mutex<Held>> {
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
    want(local, phase_of(id, Phase::Stopped)).await;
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

/// The storage server takes the disk back and dies before it says so: nobody
/// knows whether the disk went back, so the machine does not run on.
#[tokio::test]
async fn a_storage_server_that_dies_before_it_answers_ends_the_machine() {
    let bench = bench().await;
    runs(&bench, "m-cut").await;
    captured(&bench, "m-cut", "p").await;
    let vmm = vmm_of(&bench.processes, "m-cut");
    bench.here.lock().unwrap().dies_after_rewind = true;
    let here = bench.here.clone();
    let dies = async {
        disk_went_back(&here).await;
        here.lock().unwrap().dies_after_rewind = false;
        restart_storage(&here);
    };
    let (answer, ()) = tokio::join!(rewound(&bench, "m-cut", "p"), dies);
    ended(answer);
    ends_and_never_ran(&bench.local, &vmm, "m-cut").await;
    bench.end().await;
}

/// The storage server fails while it takes the only disk back, as when what
/// carries the order out panics, and does not say that the disk is as it was:
/// the machine is ended, and the cluster is told why.
#[tokio::test]
async fn a_disk_that_failed_on_its_way_back_ends_the_machine_and_says_why() {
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

/// The vmm of a machine that did not go back whole does not stop it at once:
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

/// The worker dies after the disk went back and before the memory did. The
/// worker started again finds the machine held still, and ends it.
#[tokio::test]
async fn a_worker_started_again_ends_a_machine_left_halfway_back() {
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
    let vmm = vmm_of(&processes, "m");
    here.lock().unwrap().dies_after_rewind = true;
    let (back, _went) = tokio::sync::oneshot::channel();
    let (answer, _) = tokio::sync::oneshot::channel();
    asking
        .send(crate::peers::Asking {
            asked: crate::peers::Asked::Rewind {
                machine: "m".into(),
                point: "p".into(),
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
    here.lock().unwrap().dies_after_rewind = false;

    let (second, _asking) = start();
    ends_and_never_ran(&local, &vmm, "m").await;
    let why = vmm.lock().unwrap().why_ended.clone();
    assert!(
        why.is_some_and(|why| why.contains("on its way back to a point")),
        "its vmm says why it ended"
    );
    second.shutdown_background();
    stop.cancel();
}
