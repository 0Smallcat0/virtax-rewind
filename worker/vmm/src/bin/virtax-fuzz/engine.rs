//! What a coverage-guided fuzzer decides: which input next, and whether an
//! input is worth keeping. It draws only on its seed and on what the guest
//! answered, so two campaigns with the same seed over guests that answer the
//! same run the same inputs in the same order.

use crate::frames;

/// SplitMix64.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    /// A number below `end`, or 0 when `end` is 0.
    pub fn below(&mut self, end: usize) -> usize {
        let wide = u128::from(self.next()) * end as u128;
        (wide >> 64) as usize
    }

    fn byte(&mut self) -> u8 {
        self.next().to_le_bytes()[0]
    }
}

/// What a run showed that none before it did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum News {
    Nothing,
    /// A known edge taken a new number of times.
    Counts,
    Edges,
}

/// The edges seen so far, each with the ranges of counts it was seen with.
#[derive(Default)]
pub struct Seen(Vec<u8>);

fn range(count: u8) -> u8 {
    match count {
        0 => 0,
        1 => 1,
        2 => 2,
        3 => 4,
        4..=7 => 8,
        8..=15 => 16,
        16..=31 => 32,
        32..=127 => 64,
        128..=255 => 128,
    }
}

impl Seen {
    pub fn add(&mut self, counters: &[u8]) -> News {
        self.0.resize(self.0.len().max(counters.len()), 0);
        let mut news = News::Nothing;
        for (seen, chunk) in self.0.chunks_mut(8).zip(counters.chunks(8)) {
            if chunk.iter().all(|count| *count == 0) {
                continue;
            }
            for (seen, count) in seen.iter_mut().zip(chunk) {
                let range = range(*count);
                if range & !*seen != 0 {
                    news = news.max(match *seen {
                        0 => News::Edges,
                        _ => News::Counts,
                    });
                    *seen |= range;
                }
            }
        }
        news
    }

    pub fn edges(&self) -> usize {
        self.0.iter().filter(|seen| **seen != 0).count()
    }

    /// Whether each edge was taken by any input, in the order of the counters.
    pub fn taken(&self) -> impl Iterator<Item = bool> {
        self.0.iter().map(|seen| *seen != 0)
    }
}

/// The inputs worth going on from.
pub struct Corpus {
    pub inputs: Vec<Vec<u8>>,
    words: Vec<Vec<u8>>,
    most: usize,
    /// Whether the inputs are frames of a network.
    frames: bool,
}

const INTERESTING: [u32; 12] = [
    0,
    1,
    0x7f,
    0x80,
    0xff,
    0x100,
    0x7fff,
    0x8000,
    0xffff,
    0x7fff_ffff,
    0x8000_0000,
    0xffff_ffff,
];

impl Corpus {
    pub fn new(seeds: Vec<Vec<u8>>, words: Vec<Vec<u8>>, most: usize, frames: bool) -> Self {
        Self {
            inputs: seeds,
            words,
            most,
            frames,
        }
    }

    /// An input made from one of the corpus. Half of them come from the
    /// newest eighth, which is where the last progress was made.
    pub fn next(&self, rng: &mut Rng) -> Vec<u8> {
        let count = self.inputs.len();
        let newest = count.div_ceil(8);
        let at = match rng.below(2) {
            0 => count - 1 - rng.below(newest),
            _ => rng.below(count),
        };
        let mut input = self.inputs.get(at).cloned().unwrap_or_default();
        let times = 1usize << rng.below(4);
        if self.frames && rng.below(8) != 0 {
            let mut parts = frames::split(&input);
            for _ in 0..times {
                let other = &self.inputs[rng.below(count)];
                frames::change(&mut parts, other, rng, |data, rng| self.change(data, rng));
            }
            input = frames::join(&parts);
        } else {
            for _ in 0..times {
                self.change(&mut input, rng);
            }
        }
        input.truncate(self.most);
        input
    }

    fn change(&self, input: &mut Vec<u8>, rng: &mut Rng) {
        let length = input.len();
        if length == 0 {
            input.push(rng.byte());
            return;
        }
        let at = rng.below(length);
        match rng.below(10) {
            0 => input[at] ^= 1 << rng.below(8),
            1 | 2 => input[at] = rng.byte(),
            3 => {
                let by = 1 + rng.below(16) as u8;
                input[at] = match rng.below(2) {
                    0 => input[at].wrapping_add(by),
                    _ => input[at].wrapping_sub(by),
                };
            }
            4 => {
                let value = INTERESTING[rng.below(INTERESTING.len())];
                let width = 1 << rng.below(3);
                let bytes = match rng.below(2) {
                    0 => value.to_le_bytes()[..width].to_vec(),
                    _ => value.to_be_bytes()[4 - width..].to_vec(),
                };
                overwrite(input, at, &bytes);
            }
            5 => {
                let end = (at + 1 + rng.below(16)).min(length);
                input.drain(at..end);
            }
            6 => {
                let bytes: Vec<u8> = (0..1 + rng.below(8)).map(|_| rng.byte()).collect();
                input.splice(at..at, bytes);
            }
            7 => {
                let end = (at + 1 + rng.below(64)).min(length);
                let copied = input[at..end].to_vec();
                let to = rng.below(length + 1);
                input.splice(to..to, copied);
            }
            8 if !self.words.is_empty() => {
                let word = &self.words[rng.below(self.words.len())];
                match rng.below(2) {
                    0 => overwrite(input, at, word),
                    _ => drop(input.splice(at..at, word.iter().copied())),
                }
            }
            _ => {
                let other = &self.inputs[rng.below(self.inputs.len())];
                if !other.is_empty() {
                    let from = rng.below(other.len());
                    let end = (from + 1 + rng.below(128)).min(other.len());
                    let part = &other[from..end];
                    match rng.below(2) {
                        0 => overwrite(input, at, part),
                        _ => drop(input.splice(at..at, part.iter().copied())),
                    }
                }
            }
        }
    }
}

/// Lays `bytes` over `input` from `at`, as far as the input goes.
fn overwrite(input: &mut [u8], at: usize, bytes: &[u8]) {
    for (into, byte) in input.iter_mut().skip(at).zip(bytes) {
        *into = *byte;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edge_is_news_once_and_a_new_range_of_its_count_once_more() {
        let mut seen = Seen::default();
        let mut counters = vec![0u8; 20];
        assert_eq!(seen.add(&counters), News::Nothing);
        counters[17] = 1;
        assert_eq!(seen.add(&counters), News::Edges);
        assert_eq!(seen.add(&counters), News::Nothing);
        counters[17] = 5;
        assert_eq!(seen.add(&counters), News::Counts);
        counters[17] = 7;
        assert_eq!(seen.add(&counters), News::Nothing);
        counters[3] = 9;
        assert_eq!(seen.add(&counters), News::Edges);
        assert_eq!(seen.edges(), 2);
    }

    #[test]
    fn the_same_seed_makes_the_same_inputs_and_none_is_too_long() {
        let corpus = |frames| {
            Corpus::new(
                vec![vec![0; 8], b"longer than the first".to_vec()],
                vec![b"word".to_vec()],
                24,
                frames,
            )
        };
        let make = |seed, frames| -> Vec<Vec<u8>> {
            let (corpus, mut rng) = (corpus(frames), Rng::new(seed));
            (0..5_000).map(|_| corpus.next(&mut rng)).collect()
        };
        for frames in [false, true] {
            let made = make(1, frames);
            assert_eq!(made, make(1, frames));
            assert_ne!(made, make(2, frames));
            assert!(made.iter().all(|input| input.len() <= 24));
        }
    }

    #[test]
    fn a_number_below_an_end_reaches_all_of_them_and_never_the_end() {
        let mut rng = Rng::new(7);
        let mut met = [false; 10];
        for _ in 0..1_000 {
            met[rng.below(10)] = true;
        }
        assert_eq!(met, [true; 10]);
        assert_eq!(rng.below(0), 0);
    }
}
