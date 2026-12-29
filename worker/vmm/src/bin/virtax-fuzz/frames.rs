//! Inputs that are frames of a network, each after a head of two bytes: 11
//! bits of length, then what the target makes of the other 5. Changed as such
//! an input can be: frames lost, doubled, out of order and from elsewhere,
//! and one frame changed inside with its lengths put right after it.

use crate::engine::Rng;

const LENGTH: u16 = 0x7ff;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// The upper 5 bits of the head.
    rest: u16,
    data: Vec<u8>,
}

/// The frames of an input, as the target reads them: the last one may be cut.
pub fn split(mut input: &[u8]) -> Vec<Frame> {
    let mut frames = Vec::new();
    while let Some((head, after)) = input.split_first_chunk() {
        let head = u16::from_le_bytes(*head);
        let (data, after) = after.split_at(after.len().min((head & LENGTH).into()));
        frames.push(Frame {
            rest: head & !LENGTH,
            data: data.to_vec(),
        });
        input = after;
    }
    frames
}

pub fn join(frames: &[Frame]) -> Vec<u8> {
    let mut input = Vec::new();
    for frame in frames {
        let length = frame.data.len().min(LENGTH.into());
        input.extend((frame.rest | length as u16).to_le_bytes());
        input.extend(&frame.data[..length]);
    }
    input
}

/// Changes one frame's data with `change`, or the frames among each other.
pub fn change(
    frames: &mut Vec<Frame>,
    other: &[u8],
    rng: &mut Rng,
    change: impl FnOnce(&mut Vec<u8>, &mut Rng),
) {
    if frames.is_empty() {
        frames.extend(split(other));
        return;
    }
    let at = rng.below(frames.len());
    match rng.below(12) {
        0 => {
            let to = rng.below(frames.len());
            frames.swap(at, to);
        }
        1 => {
            let frame = frames[at].clone();
            frames.insert(rng.below(frames.len() + 1), frame);
        }
        2 => drop(frames.remove(at)),
        3 | 4 => {
            let others = split(other);
            if others.is_empty() {
                return;
            }
            let from = rng.below(others.len());
            let count = 1 + rng.below(others.len() - from);
            frames.splice(at..at, others.into_iter().skip(from).take(count));
        }
        // Few bits rather than many: they are often a time to wait.
        5 => frames[at].rest = (rng.next() & rng.next()) as u16 & !LENGTH,
        _ => {
            let data = &mut frames[at].data;
            let length = data.len();
            change(data, rng);
            if data.len() != length && rng.below(4) != 0 {
                put_lengths_right(data);
            }
        }
    }
}

/// The lengths in the headers of IPv4, IPv6 and UDP, so that a frame that
/// grew or shrank is not thrown away for that alone.
fn put_lengths_right(frame: &mut [u8]) {
    const UDP: u8 = 17;
    // Where the lengths of the packet and of UDP in it are, and what is
    // before the part each of them counts.
    let (packet, udp) = match frame.get(12..24).unwrap_or_default() {
        // IPv4 without options. A later fragment has no header of UDP.
        [8, 0, 0x45, _, _, _, _, _, part, offset, _, protocol] => (
            (16, 14),
            (*protocol == UDP && part & 0x1f == 0 && *offset == 0).then_some((38, 34)),
        ),
        [0x86, 0xdd, _, _, _, _, _, _, following, ..] => {
            ((18, 54), (*following == UDP).then_some((58, 54)))
        }
        _ => return,
    };
    let length = frame.len();
    for (at, before) in [Some(packet), udp].into_iter().flatten() {
        if let (Some(field), Some(counted)) =
            (frame.get_mut(at..at + 2), length.checked_sub(before))
        {
            field.copy_from_slice(&(counted as u16).to_be_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(rest: u16, data: &[u8]) -> Frame {
        Frame {
            rest,
            data: data.to_vec(),
        }
    }

    #[test]
    fn frames_come_back_as_they_were_and_a_cut_one_gets_its_length() {
        let frames = vec![frame(0x8800, b"one"), frame(0, b""), frame(0x0800, b"two")];
        let input = join(&frames);
        assert_eq!(split(&input), frames);
        let cut = split(&input[..input.len() - 1]);
        assert_eq!(cut[2], frame(0x0800, b"tw"));
        assert_eq!(join(&cut).len(), input.len() - 1);
        assert_eq!(split(&[1]), vec![]);
    }

    #[test]
    fn a_change_leaves_frames_whose_lengths_agree() {
        let mut rng = Rng::new(3);
        let other = join(&[frame(0, b"other"), frame(0x1000, b"others")]);
        let mut frames = split(&other);
        for _ in 0..5_000 {
            change(&mut frames, &other, &mut rng, |data, rng| {
                data.truncate(rng.below(8));
            });
            frames.truncate(6);
            assert_eq!(split(&join(&frames)), frames);
        }
    }

    #[test]
    fn the_lengths_of_a_grown_datagram_follow_it() {
        let mut four = vec![0; 60];
        four[12..15].copy_from_slice(&[8, 0, 0x45]);
        four[23] = 17;
        put_lengths_right(&mut four);
        assert_eq!((four[17], four[39]), (46, 26));
        // A later fragment has no header of UDP.
        four[21] = 5;
        four[39] = 0;
        put_lengths_right(&mut four);
        assert_eq!((four[17], four[39]), (46, 0));
        let mut six = vec![0; 70];
        six[12..14].copy_from_slice(&[0x86, 0xdd]);
        six[20] = 17;
        put_lengths_right(&mut six);
        assert_eq!((six[19], six[59]), (16, 16));
        put_lengths_right(&mut six[..13]);
    }
}
