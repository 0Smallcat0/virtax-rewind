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

struct Page {
    index: u64,
    at: GuestAddress,
    /// How many times in a row the module did not tell of it.
    idle: u8,
    point: Box<[u8; BYTES]>,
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
    /// The work differs a little every time (`varied`).
    varied: bool,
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
            varied: false,
        }
    }

    /// For a guest that runs something else after every rewind, as a fuzzer's
    /// does: what one round writes says little of the next, so that a change
    /// is no reason to learn at once, few pages are worth learning about, and
    /// a page is kept for longer without being written.
    pub fn varied(self) -> Self {
        Self {
            varied: true,
            ..self
        }
    }

    /// Takes the memory back to the point: every page of it that is not the
    /// point's is either copied over or given back. Nothing else may touch
    /// the memory meanwhile.
    pub fn back(
        &mut self,
        control: &Control,
        region: &RegionName,
        memory: &Memory,
        guest: &GuestMemoryMmap,
    ) -> anyhow::Result<Back> {
        let size = memory.size();
        let told = match std::mem::take(&mut self.learning) {
            true => Some(control.written(region, size)??),
            false => None,
        };
        let mut written: Vec<u64> = told
            .iter()
            .flatten()
            .flat_map(|run| run.from.0 / PAGE..(run.from.0 + run.size.0) / PAGE)
            .collect();
        written.sort_unstable();
        let mut back = Back::default();
        let mut unchanged = 0;
        let mut now = [0; BYTES];
        for page in &mut self.pages {
            guest.read_slice(&mut now, page.at)?;
            if now == *page.point {
                unchanged += 1;
            } else {
                guest.write_slice(&page.point[..], page.at)?;
                back.copied += 1;
            }
            if told.is_some() {
                page.idle = match written.binary_search(&page.index) {
                    Ok(_) => 0,
                    Err(_) => page.idle + 1,
                };
            }
        }
        let idle = if self.varied { IDLE * 8 } else { IDLE };
        self.pages.retain(|page| page.idle < idle);
        let mut from = 0;
        for page in &self.pages {
            if page.index > from {
                back.dropped += memory.release(from, page.index - from)?;
            }
            from = page.index + 1;
        }
        back.dropped += memory.release(from, size.0 / PAGE - from)?;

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
            self.pages.push(Page {
                index,
                at,
                idle: 0,
                point,
            });
        }
        self.pages.sort_unstable_by_key(|page| page.index);
        if self.learns(back.dropped + unchanged / LOOKS) {
            control.written(region, size)??;
            self.learning = true;
        }
        Ok(back)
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
        let few = match self.varied {
            true => 0,
            false => FEW.max((self.pages.len() / PART) as u64),
        };
        if !self.varied && amiss > last.max(few) * 4 {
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
    fn a_guest_of_varied_work_is_learned_from_ever_more_seldom_whatever_it_does() {
        let mut kept = Kept::at_most(100).varied();
        let learned: Vec<_> = (0..70)
            .filter(|round| kept.learns(if round % 3 == 0 { 5 } else { 500 }))
            .collect();
        assert_eq!(learned, [0, 2, 5, 10, 19, 36, 69]);
        assert!(!kept.learns(0));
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
