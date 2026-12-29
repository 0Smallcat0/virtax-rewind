//! A machine goes to a point that was taken of another machine, one begun from
//! the same point as itself, in the vmm that runs it. The two share the layers
//! of their memory up to there: the machine's own memory goes back to the last
//! of those, and what the other wrote from there to its point is copied over
//! it from a second memory, which the worker made of the other point's layers
//! and nothing runs on. Its processors and devices are set from the state the
//! point was saved with. It keeps its layers, its own points and its disks'
//! names, and is none the less a machine of its own afterwards.
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use anyhow::{Context, ensure};
use virtax_host_module::{Memory, MemoryName, PAGE};
use vm_memory::mmap::MmapRegion;
use vm_memory::{FileOffset, GuestMemoryBackend, GuestMemoryMmap, GuestMemoryRegion};

use super::{Point, Shape, Vm, arch, hotplug, saved};
use crate::vm::processors::PRESENT;
use crate::vm::virtio::NEEDS_RESET;

/// How much one thread copies before it looks for more.
const PIECE: u64 = 1 << 20;
/// The most threads that copy.
const COPIERS: usize = 4;

/// What another machine's point is made of here.
pub struct Other {
    pub state: saved::State,
    /// The memory that reads as the point's.
    pub memory: MemoryName,
    /// Where the point's memory may differ from this machine's once that is
    /// back at the layers it is asked to go to: from which byte, how many.
    pub runs: Vec<(u64, u64)>,
}

impl Other {
    /// The memory the point's bytes are read from, found to be as large as
    /// `own` with every run within it.
    fn taken(&self, own: &Memory) -> anyhow::Result<Memory> {
        let memory = Memory::take(&self.memory)?
            .ok()
            .with_context(|| format!("the host module has no memory {}", self.memory.as_str()))?;
        let size = memory.size().0;
        ensure!(
            size == own.size().0,
            "the point's memory has {size} bytes and the machine's {}",
            own.size().0
        );
        for (from, bytes) in &self.runs {
            ensure!(
                from.is_multiple_of(PAGE)
                    && bytes.is_multiple_of(PAGE)
                    && from.checked_add(*bytes).is_some_and(|end| end <= size),
                "{bytes} bytes from {from} on are not pages of the memory"
            );
        }
        Ok(memory)
    }

    /// Copies what the point has over the machine's memory: how many pages.
    pub(super) fn lay(&self, own: &Memory, guest: &GuestMemoryMmap) -> anyhow::Result<u64> {
        let memory = self.taken(own)?;
        let size = usize::try_from(memory.size().0)?;
        let from: MmapRegion = MmapRegion::build(
            Some(FileOffset::new(memory.file().try_clone()?, 0)),
            size,
            libc::PROT_READ,
            libc::MAP_SHARED | libc::MAP_NORESERVE,
        )
        .context("the point's memory is not mapped")?;
        let pieces = pieces(guest, &self.runs)?;
        let (next, copied) = (AtomicUsize::new(0), AtomicU64::new(0));
        let copy = || {
            while let Some(piece) = pieces.get(next.fetch_add(1, Ordering::Relaxed)) {
                // SAFETY: both stretches lie within mappings that live through
                // this function (`taken` and `pieces` measured them), of two
                // memories, so they do not overlap; the pieces do not overlap
                // either, and nothing else touches the machine's memory while
                // it is held for a rewind.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        from.as_ptr().add(piece.from),
                        piece.to.0,
                        piece.bytes,
                    );
                }
                copied.fetch_add(piece.bytes as u64, Ordering::Relaxed);
            }
        };
        std::thread::scope(|scope| {
            for _ in 1..pieces.len().min(COPIERS) {
                scope.spawn(copy);
            }
            copy();
        });
        Ok(copied.into_inner() / PAGE)
    }
}

struct Piece {
    /// Where it is in the point's memory.
    from: usize,
    to: To,
    bytes: usize,
}

/// Where a piece goes in the mapping of the machine's memory.
struct To(*mut u8);

// SAFETY: it is only an address; who writes there answers for it (`lay`).
unsafe impl Sync for To {}

/// `runs`, bytes of the memory's file, as stretches of `guest`'s mappings.
fn pieces(guest: &GuestMemoryMmap, runs: &[(u64, u64)]) -> anyhow::Result<Vec<Piece>> {
    let mut found = Vec::new();
    for (from, bytes) in runs {
        let (mut at, end) = (*from, from + bytes);
        while at < end {
            let (region, into) = guest
                .iter()
                .find_map(|region| {
                    let into = at.checked_sub(region.file_offset()?.start())?;
                    (into < region.len()).then_some((region, into))
                })
                .with_context(|| format!("the machine has no memory at {at}"))?;
            let bytes = (end - at).min(region.len() - into).min(PIECE);
            found.push(Piece {
                from: usize::try_from(at)?,
                // SAFETY: `into` lies within the region's mapping.
                to: To(unsafe { region.as_ptr().add(usize::try_from(into)?) }),
                bytes: usize::try_from(bytes)?,
            });
            at += bytes;
        }
    }
    Ok(found)
}

impl Vm {
    /// Whether this machine, which is held, can go to `other`: a point of a
    /// machine built as this one is, on processors that are what this one's
    /// are.
    pub(super) fn fits(&self, other: &Other) -> anyhow::Result<()> {
        let state = &other.state;
        ensure!(
            state.architecture() == arch::ARCHITECTURE,
            "the point was taken on another architecture"
        );
        ensure!(
            state.owed.is_empty(),
            "a device was being taken from the point's machine"
        );
        let (then, here) = (Shape::of_state(state)?, self.shape());
        ensure!(
            then == here,
            "the point's machine is built otherwise: {then:?}, and this one {here:?}"
        );
        for device in &state.devices {
            let transport = device.transport.as_ref().context("missing transport")?;
            ensure!(
                !transport.started_again && transport.status & u32::from(NEEDS_RESET) == 0,
                "the device {} needed a reset by its driver at the point",
                device.name
            );
        }
        self.with_vcpus(|_, cpus| {
            ensure!(cpus.len() == state.processors.len(), "a processor is gone");
            for (cpu, saved) in cpus.iter().zip(&state.processors) {
                arch::is_as_saved(cpu, saved, &self.host)?;
            }
            Ok(())
        })?;
        other.taken(self.back.memory()?).map(|_| ())
    }

    /// `other` as a point of this machine's.
    pub(super) fn point_of(&self, other: &Other) -> anyhow::Result<Point> {
        let state = &other.state;
        let chips = state.chips.as_ref().context("missing IRQ chips")?;
        Ok(Point {
            index: 0,
            clocks: arch::still_saved(chips, &state.processors)?,
            // What it was told and had not read is not in a saved state: it is
            // told of what it has as a machine started from the point is.
            hotplug: hotplug::Noted::nothing(),
            presence: self
                .presence
                .noted()
                .into_iter()
                .map(|flags| flags & PRESENT)
                .collect(),
            cache: self.cache_ranges()?,
            state: state.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use vm_memory::mmap::MmapRegion;
    use vm_memory::{GuestAddress, GuestRegionMmap};

    use super::*;

    /// A run over the gap a machine's memory has below 4 GiB goes on where
    /// the memory's file does, and one past the end is refused.
    #[test]
    fn a_run_is_split_where_the_memory_is() {
        let file = std::sync::Arc::new(tempfile::tempfile().unwrap());
        file.set_len(4 * PIECE).unwrap();
        let region = |at, size, offset| {
            let file = FileOffset::from_arc(file.clone(), offset);
            let mapping: MmapRegion = MmapRegion::from_file(file, size as usize).unwrap();
            GuestRegionMmap::new(mapping, GuestAddress(at)).unwrap()
        };
        let guest = GuestMemoryMmap::from_regions(vec![
            region(0, PIECE, 0),
            region(1 << 32, 3 * PIECE, PIECE),
        ])
        .unwrap();
        let starts: Vec<usize> = guest.iter().map(|region| region.as_ptr().addr()).collect();
        let page = PAGE as usize;
        let piece = PIECE as usize;
        let found = |runs: &[(u64, u64)]| -> Vec<(usize, usize, usize)> {
            let pieces = pieces(&guest, runs).unwrap();
            pieces
                .iter()
                .map(|piece| (piece.from, piece.to.0.addr(), piece.bytes))
                .collect()
        };
        assert_eq!(
            found(&[(0, PAGE), (PIECE - PAGE, 2 * PAGE), (2 * PIECE, 2 * PIECE)]),
            [
                (0, starts[0], page),
                (piece - page, starts[0] + piece - page, page),
                (piece, starts[1], page),
                (2 * piece, starts[1] + piece, piece),
                (3 * piece, starts[1] + 2 * piece, piece),
            ]
        );
        assert!(pieces(&guest, &[(4 * PIECE - PAGE, 2 * PAGE)]).is_err());
    }
}
