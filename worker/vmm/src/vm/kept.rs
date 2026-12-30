//! The pages a guest writes after every rewind, which stay its own.
//!
//! A page given back to the host module costs the guest dearly when it writes
//! it again: an exit, a fault in the module, a new page and a copy of the
//! point's. A guest that runs the same work from the same point writes mostly
//! the same pages, so those stay in the machine's own layer, mapped, and have
//! the point's bytes copied over them; everything else is given back.
//! Which pages they are is learned from the module, now and then. It tells of
//! every page written, also of one written with what it held: the processor
//! writes page tables so as it walks them. A page it no longer tells of is
//! given back like the others.
//!
//! Giving a page back also makes KVM flush what the processors translated
//! with it; copying over one does not. `arch::rewind_processor` sees to that.
use anyhow::Context;
use virtax_host_module::{Control, Memory, PAGE, RegionName};
use vm_memory::{Bytes as _, GuestAddress, GuestMemoryBackend, GuestMemoryMmap, GuestMemoryRegion};

const BYTES: usize = PAGE as usize;
/// A page is given back when the module did not tell of it so many times.
const IDLE: u8 = 2;
/// So few pages amiss are not worth learning about, nor is one in so many of
/// those kept: a rewind that learns costs the guest a fault on every one.
const FEW: u64 = 8;
const PART: usize = 128;
/// A page given back costs the guest a fault, one kept for nothing only a look
/// at it, so this many of these count as one of those.
const LOOKS: u64 = 16;
/// The most rewinds between two that learn.
const LONGEST: u32 = 64;
/// A page is looked at in pieces of so many bytes, and only those that differ
/// from the point are written.
const PIECE: usize = 256;

struct Page {
    index: u64,
    at: GuestAddress,
    /// How many times in a row the module did not tell of it.
    idle: u8,
    point: Box<[u8; BYTES]>,
}

impl Page {
    /// Makes the page the point's again. Whether it was not.
    fn restore(&self, guest: &GuestMemoryMmap) -> anyhow::Result<bool> {
        let slice = guest.get_slice(self.at, BYTES)?;
        let pointer = slice.ptr_guard_mut();
        // SAFETY: the guard keeps the slice's bytes mapped, and nothing else
        // touches the memory during a rewind (`Kept::back`).
        let now = unsafe { std::slice::from_raw_parts_mut(pointer.as_ptr(), BYTES) };
        let mut changed = false;
        for (now, point) in now
            .as_chunks_mut::<PIECE>()
            .0
            .iter_mut()
            .zip(self.point.as_chunks::<PIECE>().0)
        {
            if now != point {
                now.copy_from_slice(point);
                changed = true;
            }
        }
        Ok(changed)
    }
}

pub struct Kept {
    /// By their index in the memory.
    pages: Vec<Page>,
    most: usize,
    /// The module's marks were cleared as the guest was last let go, so they
    /// are now exactly what was written since.
    learning: bool,
    /// Rewinds left before the next that learns, and how many after it.
    wait: u32,
    then: u32,
    /// What there was to learn at the last rewind (`learns`).
    last: u64,
    /// The work differs every time: the most rounds the marks are left to
    /// gather (`varied`).
    varied: Option<u32>,
    /// The pages given back though they had been kept, by their index: the
    /// module tells of those too, once, as if the guest had written them.
    idle: Vec<u64>,
}

#[derive(Default)]
pub struct Back {
    pub dropped: u64,
    pub copied: u64,
}

impl Kept {
    /// At most an eighth of the memory is kept: of each page kept the point's
    /// bytes are held here a second time.
    pub fn of(size: u64) -> Self {
        Self::at_most(usize::try_from(size / PAGE / 8).unwrap_or(usize::MAX))
    }

    pub fn at_most(most: usize) -> Self {
        Self {
            pages: Vec::new(),
            most,
            learning: false,
            wait: 0,
            then: 1,
            last: 0,
            varied: None,
            idle: Vec::new(),
        }
    }

    /// For a guest that runs something else after every rewind, as a fuzzer's
    /// does: what one round writes says little of the next. So the marks are
    /// left to gather over ever more rounds, `most` at last, and a page is kept
    /// that was written in any of them. Clearing the marks costs the guest a
    /// fault on every page once, whatever the number of rounds. For a guest that
    /// gives no memory back itself, as one with a balloon does.
    pub fn varied(self, most: u32) -> Self {
        Self {
            varied: Some(most),
            ..self
        }
    }

    /// Lets go of what was learned: the machine goes on from another point.
    pub fn forget(&mut self) {
        self.pages.clear();
        self.idle.clear();
        self.learning = false;
        self.wait = 0;
        self.then = 1;
        self.last = 0;
    }

    /// Takes the memory back to the point: every page of it that is not the
    /// point's is either copied over or given back. Nothing else may touch
    /// the memory meanwhile. `held`: how many pages the machine's own layer
    /// has, if that is known.
    pub fn back(
        &mut self,
        control: &Control,
        region: &RegionName,
        memory: &Memory,
        guest: &GuestMemoryMmap,
        held: Option<u64>,
    ) -> anyhow::Result<Back> {
        let size = memory.size();
        // Every page kept is in the own layer, so with no more there than those
        // there is none to give back, and no need to ask for each gap. A balloon
        // may have given back one that is kept, and the number then hides
        // another that is not.
        let only_kept = self.varied.is_some() && held == Some(self.pages.len() as u64);
        let told = match self.is_told() {
            true => Some(control.written(region, size)??),
            false => None,
        };
        let mut written: Vec<u64> = told
            .iter()
            .flatten()
            .flat_map(|run| run.from.0 / PAGE..(run.from.0 + run.size.0) / PAGE)
            .collect();
        written.sort_unstable();
        if told.is_some() {
            let idle = std::mem::take(&mut self.idle);
            written.retain(|index| idle.binary_search(index).is_err());
        }
        let mut back = Back::default();
        let mut unchanged = 0;
        for page in &mut self.pages {
            match page.restore(guest)? {
                true => back.copied += 1,
                false => unchanged += 1,
            }
            if told.is_some() {
                page.idle = match written.binary_search(&page.index) {
                    Ok(_) => 0,
                    Err(_) => page.idle + 1,
                };
            }
        }
        if self.varied.is_some() {
            let idle = self.pages.iter().filter(|page| page.idle >= IDLE);
            self.idle.extend(idle.map(|page| page.index));
        }
        let kept = self.pages.len();
        self.pages.retain(|page| page.idle < IDLE);
        if !only_kept || self.pages.len() < kept {
            let mut from = 0;
            for page in &self.pages {
                if page.index > from {
                    back.dropped += memory.release(from, page.index - from)?;
                }
                from = page.index + 1;
            }
            back.dropped += memory.release(from, size.0 / PAGE - from)?;
        }

        // From here on the memory is the point's, so the pages learned of are
        // read as they were then.
        let had = self.pages.len();
        for index in written {
            let known = self.pages[..had].binary_search_by_key(&index, |page| page.index);
            if known.is_ok() || self.pages.len() >= self.most {
                continue;
            }
            let at = place(guest, index * PAGE).context("a page of no memory was written")?;
            let mut point = Box::new([0; BYTES]);
            guest.read_slice(&mut point[..], at)?;
            // Written once, with what it holds, it is in the own layer again.
            guest.write_slice(&point[..1], at)?;
            self.pages.push(Page {
                index,
                at,
                idle: 0,
                point,
            });
        }
        self.pages.sort_unstable_by_key(|page| page.index);
        let begins = match self.varied {
            // The marks were cleared as they were told, and gather again.
            Some(_) => self.most > 0 && !self.learning,
            None => self.learns(back.dropped + unchanged / LOOKS),
        };
        if begins {
            control.written(region, size)??;
            self.learning = true;
        }
        Ok(back)
    }

    /// Whether the marks are to be read now: after the one round of a guest
    /// that does the same work, after ever more of one whose work is varied.
    fn is_told(&mut self) -> bool {
        let Some(most) = self.varied else {
            return std::mem::take(&mut self.learning);
        };
        if !self.learning {
            return false;
        }
        self.wait += 1;
        if self.wait < self.then {
            return false;
        }
        self.wait = 0;
        self.then = (self.then * 2).min(most);
        true
    }

    /// Whether the next rewind learns, by how many pages were amiss at this one:
    /// given back, or kept for nothing. It costs that round some faults (the module
    /// protects the pages it tells of), so it is done at once when the guest's
    /// work changes, and ever more seldom while nothing comes of it. A few
    /// pages that are amiss in one round and not in the next are no such change.
    fn learns(&mut self, amiss: u64) -> bool {
        let last = std::mem::replace(&mut self.last, amiss);
        if self.most == 0 {
            return false;
        }
        let few = FEW.max((self.pages.len() / PART) as u64);
        if amiss > last.max(few) * 4 {
            self.wait = 0;
            self.then = 1;
        }
        if amiss <= few {
            return false;
        }
        if self.wait > 0 {
            self.wait -= 1;
            return false;
        }
        self.wait = self.then;
        self.then = (self.then * 2).min(LONGEST);
        true
    }
}

/// Where the guest has the byte at `offset` of its memory.
fn place(guest: &GuestMemoryMmap, offset: u64) -> Option<GuestAddress> {
    guest.iter().find_map(|region| {
        let into = offset.checked_sub(region.file_offset()?.start())?;
        (into < region.len()).then(|| GuestAddress(region.start_addr().0 + into))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_of_work_is_learned_at_once_and_noise_ever_more_seldom() {
        let mut kept = Kept::at_most(100);
        assert!(kept.learns(200));
        let learned: Vec<_> = (1..200).filter(|_| kept.learns(100)).collect();
        assert_eq!(learned, [2, 5, 10, 19, 36, 69, 134, 199]);
        assert!(kept.learns(1_000));
    }

    #[test]
    fn noise_that_comes_and_goes_is_no_change_of_work() {
        let mut kept = Kept::at_most(100);
        assert!(kept.learns(200));
        let learned = (0..300).filter(|round| kept.learns([10, 0, 0][round % 3]));
        assert_eq!(learned.count(), 6);
        assert!(!kept.learns(0));
        assert!(kept.learns(FEW * 4 + 1));
    }

    #[test]
    fn the_marks_of_varied_work_gather_over_ever_more_rounds() {
        let mut kept = Kept::at_most(100).varied(16);
        assert!(!kept.is_told());
        kept.learning = true;
        let told: Vec<_> = (1..64).filter(|_| kept.is_told()).collect();
        assert_eq!(told, [1, 3, 7, 15, 31, 47, 63]);
    }

    #[test]
    fn the_more_is_kept_the_more_must_be_amiss_to_learn() {
        let mut kept = Kept::at_most(10_000);
        kept.pages.extend((0..8_192).map(|index| Page {
            index,
            at: GuestAddress(index * PAGE),
            idle: 0,
            point: Box::new([0; BYTES]),
        }));
        assert!(!kept.learns(64));
        assert!(kept.learns(65));
    }

    #[test]
    fn nothing_is_learned_when_nothing_may_be_kept() {
        assert!(!Kept::at_most(0).learns(1_000));
    }
}
