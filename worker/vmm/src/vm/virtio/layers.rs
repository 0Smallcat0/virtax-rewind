//! What a machine reads and writes as a disk: a file, and over it, for a
//! machine that goes back to a point, what it wrote, kept in memory. The
//! file is then never written. Each point has a layer of the writes up to it,
//! over that of the point the machine had come from, and one more layer has
//! the writes since; going back empties that one and puts it over the
//! point's. Each layer is a file in memory as long as the disk, with one bit
//! a sector that says whether the layer has the sector, so that what it does
//! not have is read from below, whatever its file holds there.
use std::fs::File;
use std::os::fd::FromRawFd;
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Context as _;

use super::block::SECTOR;

/// Shared by the threads that serve a disk's queues. What changes its layers
/// takes it exclusively, which nobody can while such a thread still holds
/// it: so no write from before the way back is left to land after it.
pub struct Disk {
    base: File,
    length: u64,
    /// One for each point, in the order they were taken.
    points: Vec<Layer>,
    since: Option<Layer>,
}

impl Disk {
    pub fn new(base: File) -> std::io::Result<Self> {
        Ok(Self {
            length: base.metadata()?.len(),
            base,
            points: Vec::new(),
            since: None,
        })
    }

    pub fn base(&self) -> &File {
        &self.base
    }

    pub fn sectors(&self) -> u64 {
        self.length / SECTOR
    }

    /// Keeps every write from now on in memory.
    pub fn keep_writes(&mut self) -> anyhow::Result<()> {
        anyhow::ensure!(self.since.is_none(), "the disk's writes are kept already");
        self.since = Some(Layer::new(self.length)?);
        Ok(())
    }

    /// Makes the disk as it is now one [`Self::rewind`] goes back to.
    pub fn keep_point(&mut self) -> anyhow::Result<()> {
        let since = self.since.as_mut().context("the disk keeps no writes")?;
        let mut fresh = Layer::new(self.length)?;
        fresh.over = Some(self.points.len());
        self.points.push(std::mem::replace(since, fresh));
        Ok(())
    }

    /// Makes the disk what it was at `point`, by the order they were taken,
    /// which every other point stays as well. How many sectors written since
    /// the last way back or point were dropped.
    pub fn rewind(&mut self, point: usize) -> anyhow::Result<u64> {
        anyhow::ensure!(point < self.points.len(), "the disk has no such point");
        let since = self.since.as_mut().context("the disk keeps no writes")?;
        since.over = Some(point);
        Ok(since.clear())
    }

    /// The file that has the bytes from `offset` on, and how many of the
    /// `length` wanted it has in one piece: one at least.
    pub fn source(&self, offset: u64, length: usize) -> (&File, usize) {
        let first = offset / SECTOR;
        let mut end = (offset + length as u64).div_ceil(SECTOR);
        let mut next = self.since.as_ref();
        while let Some(layer) = next {
            let (held, sectors) = layer.run(first, end);
            end = first + sectors;
            if held {
                return (&layer.file, piece(offset, length, end));
            }
            next = layer.over.map(|point| &self.points[point]);
        }
        (&self.base, piece(offset, length, end))
    }

    /// Where a write of the `length` bytes from `offset` on goes. The bytes
    /// are the disk's once [`Self::wrote`] is told of them.
    pub fn sink(&self, offset: u64, length: u64) -> std::io::Result<&File> {
        let Some(layer) = &self.since else {
            return Ok(&self.base);
        };
        // A layer has whole sectors: the rest of one written in part is
        // taken from where it is read now.
        let end = offset + length;
        let rest = end % SECTOR;
        if rest != 0 && !layer.run(end / SECTOR, end / SECTOR + 1).0 {
            let mut sector = [0; SECTOR as usize];
            let (from, _) = self.source(end - rest, sector.len());
            from.read_exact_at(&mut sector, end - rest)?;
            layer.file.write_all_at(&sector, end - rest)?;
        }
        Ok(&layer.file)
    }

    pub fn wrote(&self, offset: u64, length: u64) {
        if let Some(layer) = &self.since {
            layer.mark(offset / SECTOR, (offset + length).div_ceil(SECTOR));
        }
    }

    pub fn flush(&self) -> std::io::Result<()> {
        // What is kept in memory is as safe as it gets once it is written.
        match self.since {
            Some(_) => Ok(()),
            None => self.base.sync_data(),
        }
    }

    #[cfg(test)]
    pub fn read_all(&self, bytes: &mut [u8]) -> std::io::Result<()> {
        let mut at = 0;
        while at < bytes.len() {
            let (file, length) = self.source(at as u64, bytes.len() - at);
            file.read_exact_at(&mut bytes[at..at + length], at as u64)?;
            at += length;
        }
        Ok(())
    }
}

/// The bytes from `offset` on that lie before the sector `end`.
fn piece(offset: u64, length: usize, end: u64) -> usize {
    usize::try_from(end * SECTOR - offset).map_or(length, |bytes| bytes.min(length))
}

struct Layer {
    file: File,
    /// The point whose layer has what this one has not; none for the disk's
    /// own file.
    over: Option<usize>,
    /// One bit a sector: whether the layer has it.
    held: Vec<AtomicU64>,
    /// One bit a word of `held`: whether any bit of it may be set, so that
    /// emptying the layer takes as long as what was written, not as the disk.
    touched: Vec<AtomicU64>,
}

impl Layer {
    fn new(length: u64) -> std::io::Result<Self> {
        // SAFETY: the name is a static C string.
        let fd = unsafe { libc::memfd_create(c"virtax-disk".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: fd is fresh and has exactly one owner.
        let file = unsafe { File::from_raw_fd(fd) };
        file.set_len(length.next_multiple_of(SECTOR))?;
        let words = |bits: usize| {
            std::iter::repeat_with(AtomicU64::default)
                .take(bits.div_ceil(64))
                .collect::<Vec<_>>()
        };
        let sectors = usize::try_from(length.div_ceil(SECTOR)).map_err(std::io::Error::other)?;
        let held = words(sectors);
        let touched = words(held.len());
        Ok(Self {
            file,
            over: None,
            held,
            touched,
        })
    }

    /// Whether the layer has the sector `from`, and how many up to `to` it
    /// has, or has not, in one piece with it.
    fn run(&self, from: u64, to: u64) -> (bool, u64) {
        let mut at = from;
        let mut held = None;
        while at < to {
            // Taken before the sector is read, and set after it is written.
            let word = self.held[(at / 64) as usize].load(Ordering::Acquire) >> (at % 64);
            let have = *held.get_or_insert(word & 1 == 1);
            let other = if have { !word } else { word };
            let left = 64 - at % 64;
            let same = u64::from(other.trailing_zeros()).min(left);
            at += same;
            if same < left {
                break;
            }
        }
        (held.unwrap_or(false), at.min(to) - from)
    }

    fn mark(&self, from: u64, to: u64) {
        let mut at = from;
        while at < to {
            let bits = (64 - at % 64).min(to - at);
            let word = (at / 64) as usize;
            self.held[word].fetch_or((!0 >> (64 - bits)) << (at % 64), Ordering::Release);
            self.touched[word / 64].fetch_or(1 << (word % 64), Ordering::Relaxed);
            at += bits;
        }
    }

    /// Empties the layer: how many sectors it had. Its file keeps the room
    /// for the writes to come.
    fn clear(&mut self) -> u64 {
        let mut had = 0;
        for (index, touched) in self.touched.iter_mut().enumerate() {
            let mut left = std::mem::take(touched.get_mut());
            while left != 0 {
                let word = index * 64 + left.trailing_zeros() as usize;
                had += u64::from(std::mem::take(self.held[word].get_mut()).count_ones());
                left &= left - 1;
            }
        }
        had
    }
}

#[cfg(test)]
#[path = "layers_tests.rs"]
mod tests;
