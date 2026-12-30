//! Takes a volume back to a point that is not one of its own: to where another
//! volume, begun from the same layers, was then.
//!
//! The volume keeps its own layers. Its live layer goes back to the topmost
//! layer both have, and what the other's layers over that one hold is written
//! into the live layer with the record that does it: a log that ends before
//! that record is one in which nothing of it happened.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use super::EngineError;
use super::cluster::{LayerName, RewindTo, VolumeName};
use super::disk::{Chain, Disk};
use super::engine::{Engine, NotRewound};
use super::extents::{Below, ExtentMap, Place};
use super::format::{Extent, tag};
use super::layer::{Layer, Write};
use super::{Asking, SECTOR};

/// The most data copied from another volume's layers. A machine is held still
/// while it is written: one that needs more is started from the point instead.
pub const ACROSS_MOST: u64 = 64 << 20;

/// What a volume needs to be as another one was at a point.
pub(super) struct Across {
    like: Vec<LayerName>,
    /// The topmost layer both have, if any.
    shared: Option<LayerName>,
    /// What the layers over it hold: each run by its first sector, with its
    /// data, or as zeros.
    data: Vec<(u64, Vec<u8>)>,
    zeros: Vec<(u64, u64)>,
}

impl Across {
    /// Where the volume's own layers are read from.
    pub(super) fn to(&self) -> RewindTo {
        match &self.shared {
            Some(layer) => RewindTo::Layer(layer.clone()),
            None => RewindTo::Nothing,
        }
    }

    /// What is written over them.
    pub(super) fn writes(&self) -> Vec<Write<'_>> {
        let data = self.data.iter().map(|(sector, data)| Write::Aside {
            sector: *sector,
            data,
        });
        let zeros = self.zeros.iter().map(|(sector, sectors)| Write::AsideZero {
            sector: *sector,
            sectors: *sectors,
        });
        data.chain(zeros).collect()
    }

    fn bytes(&self) -> usize {
        self.data.iter().map(|(_, data)| data.len()).sum()
    }
}

/// What was read ahead, for each volume about to be taken across.
#[derive(Default)]
pub(super) struct ReadAhead(Mutex<HashMap<VolumeName, Arc<Across>>>);

impl ReadAhead {
    fn held(&self) -> MutexGuard<'_, HashMap<VolumeName, Arc<Across>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn forget(&self, volume: &VolumeName) {
        self.held().remove(volume);
    }
}

/// The layers of another volume, as they are read from the top down to the
/// first that `frozen` has too: that one's name, and those over it.
fn over_shared(
    frozen: &[Arc<Layer>],
    like: &[LayerName],
    mut open: impl FnMut(&LayerName) -> Result<Arc<Layer>, EngineError>,
) -> Result<(Option<LayerName>, Vec<Arc<Layer>>), EngineError> {
    let mut over = Vec::new();
    let mut below = Below::Next;
    for name in like.iter().rev() {
        match below {
            Below::Nothing => break,
            // Passed over by a rewind of that volume.
            Below::Layer(wanted) if wanted != tag(name.as_str()) => continue,
            Below::Layer(_) | Below::Next => {}
        }
        if frozen.iter().any(|layer| layer.name == *name) {
            return Ok((Some(name.clone()), over));
        }
        let layer = open(name)?;
        below = layer.below();
        over.push(layer);
    }
    match below {
        Below::Layer(_) => Err(EngineError::Invalid(format!(
            "the point's layers {like:?} are read on in one that is not among them"
        ))),
        Below::Next | Below::Nothing => Ok((None, over)),
    }
}

/// What `over`, from the top, hold together: each run of data where it lies on
/// the disk, and each of zeros.
fn held_by(over: &[Arc<Layer>]) -> Vec<Extent> {
    let mut map = ExtentMap::default();
    for extent in over.iter().rev().flat_map(|layer| layer.held()) {
        let place = match extent.place {
            Some(_) => Place::Data(extent.sector * SECTOR),
            None => Place::Zero,
        };
        map.set(extent.sector, extent.sectors, place);
    }
    map.extents()
}

impl Engine {
    /// Reads what `volume` needs to go to `to`, and keeps it for the rewind
    /// that follows. Changes nothing of the volume, whose machine may run
    /// meanwhile. Nothing is read for a point of the volume's own.
    pub fn rewind_ahead(&self, volume: &VolumeName, to: &RewindTo) -> Result<(), NotRewound> {
        self.read_ahead.forget(volume);
        let RewindTo::Like(like) = to else {
            return Ok(());
        };
        let across = self
            .disk(volume)
            .ok_or_else(|| EngineError::NotWarm(volume.clone()))
            .and_then(|disk| self.read_across(&disk, like))
            .map_err(NotRewound::Untouched)?;
        self.read_ahead.held().insert(volume.clone(), across);
        Ok(())
    }

    /// What was read ahead for `volume`, or read now where it was for another
    /// point, or by a storage server that ended since.
    pub(super) fn across(
        &self,
        disk: &Disk,
        like: &[LayerName],
    ) -> Result<Arc<Across>, EngineError> {
        let ahead = self.read_ahead.held().get(disk.volume()).cloned();
        match ahead {
            Some(across) if across.like == like => Ok(across),
            _ => self.read_across(disk, like),
        }
    }

    fn read_across(&self, disk: &Disk, like: &[LayerName]) -> Result<Arc<Across>, EngineError> {
        let mut opened = Vec::new();
        let across = self.read_across_from(disk, like, &mut opened);
        // Opened for this alone. The volume does not read them, so that what
        // cannot be given up now is no reason to refuse the rewind.
        if let Err(error) = self.give_up_unused(&opened) {
            tracing::warn!(volume = %disk.volume(), %error, "a layer read for a rewind to another volume's point was not given up here");
        }
        across.map(Arc::new)
    }

    fn read_across_from(
        &self,
        disk: &Disk,
        like: &[LayerName],
        opened: &mut Vec<Arc<Layer>>,
    ) -> Result<Across, EngineError> {
        let started = Instant::now();
        // No layer is given up under the read.
        let _reading = self.forgetting.read().map_err(|_| EngineError::Stopped)?;
        let (shared, mut over) = over_shared(&disk.chain().frozen, like, |name| {
            if self.known(name).is_some() {
                return self.open_frozen(name, &[]);
            }
            let segments = match self.shared.cluster.disk_layer(name) {
                Ok(segments) => segments,
                Err(Asking::No(no)) => return Err(EngineError::Invalid(no.to_string())),
                Err(Asking::Unanswered(why)) => return Err(EngineError::Unanswered(why)),
            };
            let layer = self.open_frozen(name, &segments)?;
            opened.push(Arc::clone(&layer));
            Ok(layer)
        })?;
        let held = held_by(&over);
        let bytes: u64 = held
            .iter()
            .filter(|extent| extent.place.is_some())
            .map(|extent| extent.sectors * SECTOR)
            .sum();
        if bytes > ACROSS_MOST {
            return Err(EngineError::Invalid(format!(
                "volume {} is {bytes} bytes from the point: at most {ACROSS_MOST} are copied while a machine is held still",
                disk.volume()
            )));
        }
        over.reverse();
        let there = Disk::new(disk.volume().clone(), disk.size(), Chain::new(None, over));
        let mut across = Across {
            like: like.to_vec(),
            shared,
            data: Vec::new(),
            zeros: Vec::new(),
        };
        for extent in held {
            if extent.place.is_none() {
                across.zeros.push((extent.sector, extent.sectors));
                continue;
            }
            let mut data = vec![0; (extent.sectors * SECTOR) as usize];
            there
                .read(extent.sector * SECTOR, &mut data)
                .map_err(|error| {
                    EngineError::Invalid(format!(
                        "what volume {} needs from the point's layers was not read: {error}",
                        disk.volume()
                    ))
                })?;
            across.data.push((extent.sector, data));
        }
        tracing::info!(volume = %disk.volume(), shared = ?across.shared, runs = across.data.len() + across.zeros.len(), bytes = across.bytes(), took_us = started.elapsed().as_micros(), "read what a volume needs to be as another was at a point");
        Ok(across)
    }
}
