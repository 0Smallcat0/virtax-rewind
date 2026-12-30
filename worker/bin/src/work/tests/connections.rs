//! A machine that went back to a point runs on, whether its callers can be
//! told that their connections are over or not.

use std::sync::atomic::Ordering;

use super::slowed::served;
use super::*;
use crate::work::rewind::tcp::{Untold, run_on};

fn untold(callers: usize) -> Untold {
    let frame = vmm::TapFrame {
        tap: "vx0".into(),
        frame: vec![0; 54],
    };
    Untold {
        machine: "busy".into(),
        callers: vec![frame; callers],
        inside: Vec::new(),
    }
}

/// The machine of `served`, held still.
fn held_still(processes: &FakeProcesses) {
    for (_, vmm) in processes.running.lock().unwrap().values() {
        let mut held = vmm.0.lock().unwrap();
        held.holding.as_mut().expect("it holds a machine").1 = machine::Phase::Paused as i32;
    }
}

#[tokio::test]
async fn a_machine_runs_on_with_its_callers_told() {
    let directory = tempfile::tempdir().unwrap();
    let (_worker, processes, socket) = served(directory.path(), "busy").await;
    held_still(&processes);
    let mut untold = untold(1_000);
    let busy = run_on(&mut crate::vmm::orders(&socket), &mut untold)
        .await
        .expect("it runs on");
    assert_eq!(busy.phase, machine::Phase::Running as i32);
    assert_eq!(*processes.starts.told.lock().unwrap(), [1_000]);
    assert!(untold.callers.is_empty(), "nobody is told twice");
}

#[tokio::test]
async fn a_machine_whose_callers_cannot_be_told_runs_on_all_the_same() {
    let directory = tempfile::tempdir().unwrap();
    let (_worker, processes, socket) = served(directory.path(), "busy").await;
    held_still(&processes);
    processes.starts.refusing_told.store(true, Ordering::SeqCst);
    let mut untold = untold(3);
    let busy = run_on(&mut crate::vmm::orders(&socket), &mut untold)
        .await
        .expect("it runs on, with nobody told");
    assert_eq!(busy.phase, machine::Phase::Running as i32);
    assert_eq!(*processes.starts.told.lock().unwrap(), [3, 0]);
}

/// What keeps it from running is not the telling: the caller hears of it.
#[tokio::test]
async fn a_machine_that_cannot_run_on_says_why_and_its_callers_are_told_later() {
    let directory = tempfile::tempdir().unwrap();
    let (_worker, processes, socket) = served(directory.path(), "busy").await;
    held_still(&processes);
    processes
        .starts
        .refusing_resume
        .store(true, Ordering::SeqCst);
    let mut orders = crate::vmm::orders(&socket);
    let mut untold = untold(3);
    let refused = run_on(&mut orders, &mut untold)
        .await
        .expect_err("its vmm refuses it");
    assert!(refused.message().contains("block boot"), "{refused:?}");
    processes
        .starts
        .refusing_resume
        .store(false, Ordering::SeqCst);
    run_on(&mut orders, &mut untold).await.expect("it runs on");
    assert_eq!(*processes.starts.told.lock().unwrap(), [3, 0, 3]);
}
