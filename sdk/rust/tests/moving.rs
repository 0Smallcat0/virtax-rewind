#![allow(clippy::unwrap_used, clippy::expect_used)]

mod fake;

use std::time::Duration;

use fake::{Fake, failure};
use prost::Message;
use tokio_stream::StreamExt;
use tonic::Code;
use virtax::{Bytes, Conflict, Error, Left, MoveProgress, MoveStep};
use virtax_client::api::machine as api;
use virtax_machine::proto as model;

fn step(step: api::move_progress::Step) -> api::MoveProgress {
    api::MoveProgress {
        machine: "mch_1".into(),
        from: "worker-1".into(),
        to: "worker-2".into(),
        step: step.into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn a_move_is_followed_step_by_step_as_the_worker_tells_it() {
    let (fake, client) = Fake::start().await;
    use api::move_progress::Step;
    fake.stream(
        "Machine.Moving",
        &[
            step(Step::Preparing),
            api::MoveProgress {
                round: Some(0),
                remaining: Some(1 << 30),
                ..step(Step::CopyingMemory)
            },
            api::MoveProgress {
                round: Some(1),
                remaining: Some(1 << 20),
                ..step(Step::CopyingMemory)
            },
            step(Step::SwitchingOver),
            api::MoveProgress {
                held_still: Some(42),
                ..step(Step::Done)
            },
        ],
    );
    let seen: Vec<MoveProgress> = client
        .machine("mch_1")
        .moving()
        .await
        .unwrap()
        .map(Result::unwrap)
        .collect()
        .await;
    assert_eq!(
        seen.iter().map(|one| one.step).collect::<Vec<_>>(),
        [
            MoveStep::Preparing,
            MoveStep::CopyingMemory,
            MoveStep::CopyingMemory,
            MoveStep::SwitchingOver,
            MoveStep::Done
        ]
    );
    assert_eq!(
        (seen[1].round, seen[1].remaining, seen[2].remaining),
        (Some(0), Some(Bytes::gib(1)), Some(Bytes::mib(1)))
    );
    assert_eq!(seen[4].held_still, Some(Duration::from_millis(42)));
    assert_eq!(
        (
            seen[0].machine.as_str(),
            seen[0].from.as_str(),
            seen[0].to.as_str()
        ),
        ("mch_1", "worker-1", "worker-2")
    );
    assert_eq!(
        MoveStep::CopyingMemory.to_string(),
        "copying-memory",
        "the spec's word"
    );
    let [asked] = fake
        .asked::<api::MovingRequest>("Machine.Moving")
        .try_into()
        .unwrap();
    assert_eq!(asked.machine, "mch_1");

    fake.stream(
        "Machine.Moving",
        &[api::MoveProgress {
            why: Some("the worker it moved to went away".into()),
            ..step(Step::Failed)
        }],
    );
    let failed: Vec<MoveProgress> = client
        .machine("mch_1")
        .moving()
        .await
        .unwrap()
        .map(Result::unwrap)
        .collect()
        .await;
    assert_eq!(failed[0].step, MoveStep::Failed);
    assert_eq!(
        failed[0].why.as_deref(),
        Some("the worker it moved to went away")
    );
}

#[tokio::test]
async fn a_machine_that_is_not_moving_is_refused_typed_and_an_older_controls_word_stays_untyped() {
    let (fake, client) = Fake::start().await;
    fake.fail(
        "Machine.Moving",
        failure(
            Code::FailedPrecondition,
            "the machine is not moving",
            "virtax.machine.NotMoving",
            model::NotMoving {
                machine: "mch_1".into(),
            }
            .encode_to_vec(),
        ),
    );
    let error = client.machine("mch_1").moving().await.err().unwrap();
    assert!(
        matches!(&error, Error::Conflict(Conflict::NotMoving { machine }) if machine.as_str() == "mch_1"),
        "{error:?}"
    );
    assert_eq!(
        error.to_string(),
        "the machine is not moving (machine mch_1)"
    );

    fake.fail(
        "Machine.Moving",
        failure(
            Code::FailedPrecondition,
            "the machine is not moving",
            "virtax.worker.NotMoving",
            model::NotMoving {
                machine: "mch_1".into(),
            }
            .encode_to_vec(),
        ),
    );
    let error = client.machine("mch_1").moving().await.err().unwrap();
    assert!(
        matches!(&error, Error::Conflict(Conflict::Other { name, .. }) if name == "virtax.worker.NotMoving"),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_rewind_says_how_long_it_held_the_machine_and_what_is_left_of_it_when_it_fails() {
    let (fake, client) = Fake::start().await;
    fake.answer(
        "Machine.Rewind",
        &api::Rewound {
            machine: Some(virtax_cluster_proto::Placed {
                id: "mch_1".into(),
                shape: Some(model::Shape::default()),
                ..Default::default()
            }),
            held_still_us: 11_500,
            disks_us: 2_000,
            memory_us: 3_000,
            started: true,
        },
    );
    let went = client.machine("mch_1").rewind("pnt_1").await.unwrap();
    assert_eq!(went.machine.id.as_str(), "mch_1");
    assert_eq!(went.held_still, Duration::from_micros(11_500));
    assert_eq!(went.disks, Duration::from_millis(2));
    assert_eq!(went.memory, Duration::from_millis(3));
    assert!(went.started);
    assert_eq!(
        fake.asked::<api::RewindRequest>("Machine.Rewind"),
        [api::RewindRequest {
            machine: "mch_1".into(),
            point: "pnt_1".into(),
        }]
    );

    use model::not_rewound::Left as Sent;
    for (sent, left, word) in [
        (Sent::Unknown, Left::Unknown, "unknown"),
        (Sent::Untouched, Left::Untouched, "untouched"),
        (Sent::Held, Left::Held, "held"),
        (Sent::Paused, Left::Paused, "paused"),
        (Sent::Ended, Left::Ended, "ended"),
    ] {
        fake.fail(
            "Machine.Rewind",
            failure(
                Code::FailedPrecondition,
                "the machine did not go back",
                "virtax.machine.NotRewound",
                model::NotRewound {
                    machine: "mch_1".into(),
                    point: "pnt_1".into(),
                    left: sent.into(),
                }
                .encode_to_vec(),
            ),
        );
        let error = client.machine("mch_1").rewind("pnt_1").await.unwrap_err();
        assert!(
            matches!(
                &error,
                Error::Conflict(Conflict::NotRewound { machine, point, left: is, why })
                    if machine.as_str() == "mch_1"
                        && point.as_str() == "pnt_1"
                        && *is == left
                        && why == "the machine did not go back"
            ),
            "{error:?}"
        );
        assert_eq!(
            error.to_string(),
            format!("the machine did not go back (machine mch_1, point pnt_1, left {word})")
        );
        #[cfg(feature = "serde")]
        assert_eq!(
            serde_json::to_value(&error).unwrap(),
            serde_json::json!({
                "failure": "conflict",
                "reason": "the machine did not go back",
                "machine": "mch_1",
                "point": "pnt_1",
                "left": word,
            })
        );
    }
}
