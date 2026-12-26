//! From the twelfth rules: a worker's word that its local store lost the
//! newest writes of a disk it still holds, and what a lost disk is refused.

use super::{Applied, Disks, Is, Refusal, State, Volumes, model, noted, proto, volume};

/// A worker's word `lost`, said by `by`: taken only while `by` holds the
/// volume, has it open nowhere, and the volume's live layer is the one the
/// word names. Taken, the disk is marked lost by `by` and let go in the same
/// change; any other word changes nothing.
pub(super) fn said(state: &mut State, lost: &proto::reported::Lost, by: &str) -> Applied {
    let Some(known) = volume(state, &lost.volume) else {
        return noted();
    };
    let live = known
        .chain
        .last()
        .filter(|top| top.is() == Is::Live)
        .map(|top| top.layer.as_str());
    let takes = known.held.as_deref() == Some(by)
        && known.open.is_none()
        && known.lost.is_none()
        && live == Some(lost.live.as_str());
    if !takes {
        tracing::info!(
            volume = lost.volume,
            by,
            "a word that a disk is lost changes nothing: its worker no longer holds it, has it open, or the disk has another live layer"
        );
        return noted();
    }
    state.update::<Volumes, _>(&lost.volume, |volume| {
        volume.held = None;
        volume.lost = Some(String::from(by));
    });
    state.update::<Disks, _>(&lost.volume, |disk| disk.lost = Some(String::from(by)));
    noted()
}

/// Why `disk` is refused as a block, a copy's source or part of a capture,
/// or a machine that has it started or woken: its worker said its local store
/// lost the disk's newest writes. Control asks it before it proposes; the
/// change asks it again from the twelfth rules.
pub fn lost(state: &State, disk: &str) -> Option<model::DiskLost> {
    let worker = state
        .table::<Disks>()
        .get(&String::from(disk))?
        .lost
        .clone()?;
    Some(model::DiskLost {
        disk: String::from(disk),
        worker,
    })
}

/// [`lost`] of the first of `machine`'s disks that is lost: a machine that
/// has one is not started, woken or captured. None for a machine `state`
/// does not have.
pub fn of_machine(state: &State, machine: &str) -> Option<model::DiskLost> {
    let machine = super::machine_of(state, machine)?;
    super::disks_of(machine)
        .iter()
        .find_map(|disk| lost(state, disk))
}

/// [`lost`] as the change asks it: from the twelfth rules, for each of
/// `disks`.
pub(super) fn refused<'a>(
    state: &State,
    disks: impl IntoIterator<Item = &'a str>,
) -> Result<(), Refusal> {
    if !crate::rules::twelfth(state) {
        return Ok(());
    }
    match disks.into_iter().find_map(|disk| lost(state, disk)) {
        Some(refusal) => Err(refusal.into()),
        None => Ok(()),
    }
}
