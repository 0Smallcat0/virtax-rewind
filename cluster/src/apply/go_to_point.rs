//! A stopped machine put at a point, from the fourteenth rules: it stays the
//! machine it is, with its id, its nets and their addresses and all that names
//! it, its disks become what the point's disks are, and it starts from the
//! point's memory, as a machine made from the point does.
//!
//! It is for the points a machine cannot be taken back to in place: one of
//! before it was moved, hibernated or started again, one whose memory was
//! merged with that of later ones, and one another machine of its tree took.
//! Control stops the machine first, and asks this once its worker has let the
//! disks go.

use std::collections::{HashMap, HashSet};

use virtax_machine::proto::not_rewound::Left;

use super::{
    Answer, Applied, BOOT_BLOCK, Is, Refusal, State, TAKEN_FROM_THE_MACHINE, architecture, asked,
    blocks, captures_waiting_on, carrier, chain_layer, change_machine, changed_disk, device_name,
    devices, disk_layer, disks_of, fail_point, given, in_doubt, known_layer, lines_up, lost,
    machine_at, model, place, placed, point_in_doubt, point_of, pool, proto, settled,
    start_secrets_refused, volume, wanted, written_by_a_worker, wrong_phase,
};
use crate::state::{Images, Members, Volumes};
use model::Phase;

/// The machine is as it was: `why` it is not put at the point.
fn not_put(machine: &str, point: &str, why: String) -> Refusal {
    Refusal {
        code: tonic::Code::FailedPrecondition as i32,
        reason: why,
        detail_type: String::from("virtax.machine.NotRewound"),
        detail: prost::Message::encode_to_vec(&model::NotRewound {
            machine: String::from(machine),
            point: String::from(point),
            left: Left::Untouched.into(),
        }),
    }
}

/// The frozen layers of the volume of `disk` that are no image's: what only a
/// disk that comes from the same machine has too.
fn own_frozen<'a>(state: &'a State, disk: &str) -> impl Iterator<Item = &'a str> {
    let images = state.table::<Images>();
    volume(state, disk)
        .into_iter()
        .flat_map(|volume| volume.chain.iter())
        .filter(|layer| layer.is() == Is::Frozen)
        .map(|layer| layer.layer.as_str())
        .filter(move |layer| !images.names(layer))
}

/// Why the machine `machine` cannot be put at `point`, whatever it does now:
/// none when it can be, once it is stopped and its disks are let go. Control
/// asks it before it stops the machine, and the change asks it again, the room
/// aside: a stopped machine waits for that, so only before is it refused.
///
/// The point is one of the machine's own, with the disks the machine still
/// has, or one of a machine of the same tree: one that came from a point this
/// one came from too, or from one of its own, which the disks of both tell, as
/// each stands on a layer in common with the other's that no image has.
pub fn go_to_point_refused(state: &State, machine: &str, point: &str) -> Option<Refusal> {
    checked(state, machine, point)
        .and_then(|()| room_there(state, machine, point))
        .err()
}

/// Whether nothing but the room on the workers may keep the machine `machine`
/// from being put at `point`: then its worker may take it there in place too.
pub fn may_be_put_at(state: &State, machine: &str, point: &str) -> bool {
    checked(state, machine, point).is_ok()
}

/// The shape `machine` has once it is at `point`, its own devices and the
/// point's size, and what a worker needs for it.
fn needs_there(
    state: &State,
    machine: &proto::Placed,
    point: &model::Point,
) -> (model::Shape, place::Need) {
    let mut shape = machine.shape.clone().unwrap_or_default();
    let then = point.shape.clone().unwrap_or_default();
    (shape.cpus, shape.memory, shape.most) = (then.cpus, then.memory, then.most);
    let as_it_will_be = proto::Placed {
        shape: Some(shape.clone()),
        ..machine.clone()
    };
    let need = place::Need {
        under: place::Under::Point(point.id.clone()),
        ..place::Need::of_machine(state, &as_it_will_be)
    };
    (shape, need)
}

/// Refuses a machine no worker has room for at the point, with the room it has
/// itself now counted as free.
fn room_there(state: &State, id: &str, at: &str) -> Result<(), Refusal> {
    let machine = machine_at(state, id)?;
    let point = point_of(state, at)?;
    let (_, need) = needs_there(state, machine, point);
    let disks = disks_of(machine);
    let mut without = state.clone();
    if let Some(on) = &machine.on
        && matches!(machine.phase(), Phase::Running | Phase::Paused)
    {
        let own = machine.shape.as_ref().map_or(0, |shape| shape.memory);
        without.update::<Members, _>(on, |member| {
            member.memory_in_use = member.memory_in_use.map(|used| used.saturating_sub(own));
        });
    }
    change_machine(&mut without, id, |machine| {
        machine.set_phase(Phase::Stopped);
        machine.set_wanted(Phase::Stopped);
        machine.on = None;
    })?;
    let from = place::MadeFrom {
        point: Some(at),
        disks: &disks,
    };
    place::on(&without, "", &need, None, from).map(|_| ())
}

/// Whether the machine `machine` is stopped and no worker has a disk of it any
/// more, or may still write to one.
pub fn rests(state: &State, machine: &str) -> bool {
    machine_at(state, machine).is_ok_and(|machine| {
        (machine.phase(), machine.wanted()) == (Phase::Stopped, Phase::Stopped)
            && !(blocks(machine.shape.as_ref()))
                .any(|block| volume(state, &block.disk).is_some_and(written_by_a_worker))
    })
}

fn checked(state: &State, id: &str, at: &str) -> Result<(), Refusal> {
    let not = |why: String| not_put(id, at, why);
    let machine = machine_at(state, id)?;
    let point = point_of(state, at)?;
    if let Some(why) = &point.failed {
        return Err(model::PointFailed {
            point: point.id.clone(),
            why: why.clone(),
        }
        .into());
    }
    if !point.ready {
        return Err(model::NotReady {
            what: Some(model::not_ready::What::Point(point.id.clone())),
        }
        .into());
    }
    let own = disks_of(machine);
    if let Some(doubted) = in_doubt(state, own.iter().map(String::as_str)) {
        return Err(doubted.into());
    }
    if let Some(doubted) = point_in_doubt(state, at) {
        return Err(doubted.into());
    }
    lost::refused(state, own.iter().map(String::as_str))?;
    if let Some(refusal) = start_secrets_refused(state, id) {
        return Err(refusal);
    }
    let kind = |shape: Option<&model::Shape>| shape.map(model::Shape::kind);
    if kind(point.shape.as_ref()) != kind(machine.shape.as_ref())
        || architecture::point_needs_of(point) != architecture::needs_of(machine)
    {
        return Err(not(format!(
            "the point {at} is of another kind of machine than {id}"
        )));
    }
    let ours: Vec<model::device::Kind> = devices(machine.shape.as_ref())
        .filter(|kind| device_name(kind) != BOOT_BLOCK)
        .cloned()
        .collect();
    lines_up(point, &ours)?;
    let theirs: HashMap<&str, &str> = (point.disks.iter())
        .map(|disk| (disk.name.as_str(), disk.disk.as_str()))
        .collect();
    // What the disks hold now is let go, so each has to be the one the point
    // was taken of, or to come from the same one: another disk under the same
    // name is not the point's to write over.
    let own_point = point.of == id;
    let (mut akin, mut strange) = (own_point, None);
    for block in blocks(machine.shape.as_ref()) {
        let known = theirs
            .get(block.name.as_str())
            .filter(|disk| volume(state, disk).is_some());
        let Some(disk) = known else {
            return Err(model::Mismatch {
                device: block.name.clone(),
            }
            .into());
        };
        let same = if own_point {
            blocks(point.shape.as_ref())
                .any(|then| then.name == block.name && then.disk == block.disk)
        } else {
            let here: HashSet<&str> = own_frozen(state, &block.disk).collect();
            own_frozen(state, disk).any(|layer| here.contains(layer))
        };
        match same {
            true => akin = true,
            false => strange = Some(block),
        }
    }
    if !akin {
        return Err(not(format!(
            "the point {at} is of the machine {}, which has nothing in common with {id}: make a machine from it instead",
            point.of
        )));
    }
    if let Some(block) = strange {
        return Err(not(format!(
            "its disk {}, {}, is another one than the point {at} was taken with",
            block.name, block.disk
        )));
    }
    Ok(())
}

pub(super) fn go_to_point(state: &mut State, change: proto::GoToPoint) -> Applied {
    let id = change.machine;
    machine_at(state, &id)?;
    settled(state, &id)?;
    let machine = machine_at(state, &id)?;
    if machine.wanted() != Phase::Stopped {
        return Err(wrong_phase(machine.wanted()));
    }
    checked(state, &id, &change.point)?;
    let point = point_of(state, &change.point)?.clone();
    let mut lives: HashMap<String, String> = HashMap::new();
    for disk in change.disks {
        given(&disk.live, "the disk's new live layer")?;
        lives.insert(disk.disk, disk.live);
    }
    // What each disk becomes: its own name, the point's size, and the point's
    // layers under a new one of its own.
    let mut becoming = Vec::new();
    for block in blocks(machine.shape.as_ref()) {
        if volume(state, &block.disk).is_some_and(written_by_a_worker) {
            return Err(not_put(
                &id,
                &point.id,
                format!("its worker has not let the disk {} go yet", block.disk),
            ));
        }
        let Some(live) = lives.remove(&block.disk) else {
            return Err(super::malformed("a new live layer for every disk"));
        };
        let Some(then) = (point.disks.iter())
            .find(|disk| disk.name == block.name)
            .and_then(|disk| volume(state, &disk.disk))
        else {
            return Err(model::Mismatch {
                device: block.name.clone(),
            }
            .into());
        };
        let mut chain: Vec<proto::ChainLayer> = (then.chain.iter())
            .filter(|layer| layer.is() == Is::Frozen)
            .cloned()
            .collect();
        chain.push(chain_layer(&live, Is::Live));
        becoming.push((block.disk.clone(), then.size, chain));
    }
    let (shape, need) = needs_there(state, machine, &point);
    // It was stopped for this: with no room now, as a worker says only now and
    // then how much it has, it waits for some like any machine that is to run.
    let placing = place::to_start(state, "", &need, &disks_of(machine), Some(&point.id))
        .unwrap_or_else(|refusal| place::Placing::Waits(refusal.reason));

    // Nothing is refused from here on.
    for (disk, size, chain) in becoming {
        for waiting in captures_waiting_on(state, &disk) {
            fail_point(state, &waiting, String::from(TAKEN_FROM_THE_MACHINE));
        }
        for layer in &chain {
            known_layer(state, disk_layer(&layer.layer));
        }
        let before: Vec<proto::StoredLayerName> = volume(state, &disk)
            .into_iter()
            .flat_map(|volume| volume.chain.iter())
            .map(|layer| disk_layer(&layer.layer))
            .collect();
        state.update::<Volumes, _>(&disk, |volume| {
            volume.size = size;
            volume.chain = chain;
            volume.left = None;
            volume.captures.clear();
        });
        changed_disk(state, &disk, |disk| disk.size = size)?;
        let release = pool::Release::unsaid(state);
        pool::release(state, &before, release);
    }
    let from = carrier(state, &point.id);
    asked(state, &id, "", &placing);
    change_machine(state, &id, |machine| -> Answer {
        machine.shape = Some(shape);
        machine.arriving = None;
        machine.ended = None;
        machine.called_off = None;
        machine.from = Some(from);
        machine.set_wanted(Phase::Running);
        placed(machine, placing);
        wanted(machine)
    })
}

#[cfg(test)]
mod tests;
