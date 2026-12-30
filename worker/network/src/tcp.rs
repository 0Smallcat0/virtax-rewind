//! The TCP connections of a machine that goes back to a point.
//!
//! Of each connection two times are kept, by the programs on the machine's tap
//! (`worker/ebpf/src/tcp_rewind.rs`): when it was opened, and when something
//! new last passed on it. Of each point it is kept when it was taken. So a
//! rewind tells, for every connection, whether the point has it and whether it
//! was used since: one that was not lives on, and of any other both ends are
//! told that it is over. All of it is in the kernel, where it outlives the
//! worker, and nothing is copied as a point is taken.

use std::collections::{HashMap, HashSet};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use virtax_network_maps::{
    Address, Hardware, TcpEnd, TcpFlow, TcpFlowKey, TcpPointKey, hardware, names, protocol,
    tcp_end, tcp_flow,
};

use crate::Error;
use crate::system::Entries;

const TCP_RST: u8 = 0x04;
const TCP_ACK: u8 = 0x10;
const IP_TTL: u8 = 64;
const IPV4_ETHER: [u8; 2] = [0x08, 0x00];
const HEADERS: usize = 54;

/// How far from what an end waits for a probe's numbers are: never within a
/// window, which is 1 GiB at most.
const FAR: u32 = 1 << 30;

/// How many frames go into a tap in one go: its queue holds a thousand, and
/// what the machine is answered with has to fit too.
const BURST: usize = 128;
const BETWEEN_BURSTS: Duration = Duration::from_millis(1);
/// How long frames are sent into a machine that takes none.
const SENDING: Duration = Duration::from_secs(3);

/// What the ends of the connections that a rewind ends are told, as Ethernet
/// frames.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TcpResets {
    /// The index of the machine's tap.
    pub tap: u32,
    /// As from the machine.
    pub callers: Vec<Vec<u8>>,
    /// Into the machine, once it runs.
    pub machine: Vec<Vec<u8>>,
}

/// The kernel's record of the connections, and of when each point was taken.
pub(crate) struct Connections {
    flows: Entries<TcpFlowKey, TcpFlow>,
    points: Entries<TcpPointKey, u64>,
    pins: PathBuf,
}

impl Connections {
    pub(crate) fn open(pins: &Path) -> Result<Self, Error> {
        let failed = |name| {
            move |source| Error::File {
                action: "opening",
                path: pins.join(name),
                source,
            }
        };
        Ok(Self {
            flows: Entries::open(&pins.join(names::TCP_FLOWS)).map_err(failed(names::TCP_FLOWS))?,
            points: Entries::open(&pins.join(names::TCP_POINTS))
                .map_err(failed(names::TCP_POINTS))?,
            pins: pins.to_owned(),
        })
    }

    fn failed(&self, action: &'static str, name: &str) -> impl FnOnce(io::Error) -> Error {
        let path = self.pins.join(name);
        move |source| Error::File {
            action,
            path,
            source,
        }
    }

    fn flows_of(&self, tap: u32) -> Result<Vec<(TcpFlowKey, TcpFlow)>, Error> {
        let mut flows = (self.flows.every()).map_err(self.failed("reading", names::TCP_FLOWS))?;
        flows.retain(|(key, _)| key.tap == tap);
        Ok(flows)
    }

    fn times_of(&self, tap: u32) -> Result<HashMap<TcpPointKey, u64>, Error> {
        let times = (self.points.every()).map_err(self.failed("reading", names::TCP_POINTS))?;
        Ok((times.into_iter())
            .filter(|(key, _)| key.tap == tap)
            .collect())
    }

    fn put_times(&self, times: &[(TcpPointKey, u64)]) -> Result<(), Error> {
        (self.points.put(times)).map_err(self.failed("writing", names::TCP_POINTS))
    }

    fn forget_times(&self, times: &[TcpPointKey]) -> Result<(), Error> {
        (self.points.forget(times)).map_err(self.failed("writing", names::TCP_POINTS))
    }

    fn forget_flows(&self, flows: &[TcpFlowKey]) -> Result<(), Error> {
        (self.flows.forget(flows)).map_err(self.failed("writing", names::TCP_FLOWS))
    }

    pub(crate) fn taken(&self, tap: u32, point: &str, at: u64) -> Result<(), Error> {
        self.put_times(&[
            (TcpPointKey::of(tap, point), at),
            (TcpPointKey::latest(tap), at),
        ])
    }

    pub(crate) fn keep(&self, tap: u32, points: &[String]) -> Result<(), Error> {
        let known = self.times_of(tap)?;
        let kept: HashSet<TcpPointKey> = (points.iter())
            .map(|point| TcpPointKey::of(tap, point))
            .collect();
        let gone: Vec<TcpPointKey> = (known.keys())
            .filter(|key| !key.is_latest() && !kept.contains(key))
            .copied()
            .collect();
        self.forget_times(&gone)?;
        let latest = TcpPointKey::latest(tap);
        let last = (known.iter())
            .filter(|(key, _)| kept.contains(key))
            .map(|(_, at)| *at)
            .max();
        match last {
            Some(last) if known.get(&latest) != Some(&last) => {
                self.put_times(&[(latest, last)])?;
            }
            None if known.contains_key(&latest) => self.forget_times(&[latest])?,
            _ => {}
        }
        let times: Vec<Option<u64>> = (points.iter())
            .map(|point| known.get(&TcpPointKey::of(tap, point)).copied())
            .collect();
        let over: Vec<TcpFlowKey> = (self.flows_of(tap)?.into_iter())
            .filter(|(_, flow)| is_over(flow) && !needed(flow, &times))
            .map(|(key, _)| key)
            .collect();
        self.forget_flows(&over)
    }

    pub(crate) fn forget_all(&self, tap: u32) -> Result<(), Error> {
        let times: Vec<TcpPointKey> = self.times_of(tap)?.into_keys().collect();
        self.forget_times(&times)?;
        let flows: Vec<TcpFlowKey> = (self.flows_of(tap)?.into_iter())
            .map(|(key, _)| key)
            .collect();
        self.forget_flows(&flows)
    }

    pub(crate) fn reset(
        &self,
        tap: u32,
        to: &str,
        points: &[String],
        gateway: Hardware,
        now: u64,
    ) -> Result<TcpResets, Error> {
        let time = |point: &str| {
            (self.points.get(&TcpPointKey::of(tap, point)))
                .map_err(self.failed("reading", names::TCP_POINTS))
        };
        let times = (points.iter())
            .map(|point| time(point))
            .collect::<Result<Vec<_>, Error>>()?;
        let plan = plan(&self.flows_of(tap)?, time(to)?, &times, now);
        (self.flows.put(&plan.mark)).map_err(self.failed("writing", names::TCP_FLOWS))?;
        self.forget_flows(&plan.forget)?;
        Ok(TcpResets {
            tap,
            callers: (plan.callers.iter())
                .map(|(key, seq)| to_caller(key, gateway, *seq))
                .collect(),
            machine: (plan.machine.iter())
                .map(|(key, seq, ack)| probe(key, gateway, *seq, *ack))
                .collect(),
        })
    }
}

fn is_over(flow: &TcpFlow) -> bool {
    flow.flags & (tcp_flow::ENDED | tcp_flow::RESETTING) != 0
}

/// Whether the machine as it was at `at` may have the connection, which was
/// over at `end`, or an earlier one between the same ports.
fn has(flow: &TcpFlow, end: u64, at: Option<u64>) -> bool {
    at.is_none_or(|at| match at < flow.began_ns {
        true => flow.flags & tcp_flow::OLDER != 0,
        false => at < end,
    })
}

/// Whether a connection that is over has to be known as long as points taken
/// at `times` are kept. One of which that is not known was taken before the
/// tap was watched, and has none that was seen being opened.
fn needed(flow: &TcpFlow, times: &[Option<u64>]) -> bool {
    times.iter().any(|at| match at {
        Some(_) => has(flow, flow.moved_ns, *at),
        None => flow.began_ns == 0 || flow.flags & tcp_flow::OLDER != 0,
    })
}

/// What a rewind does with the connections.
#[derive(Debug, Default)]
struct Plan {
    /// What the callers are sent resets with: each number one may wait for.
    callers: Vec<(TcpFlowKey, u32)>,
    /// The connections the machine is asked about, by numbers far from its
    /// own.
    machine: Vec<(TcpFlowKey, u32, u32)>,
    mark: Vec<(TcpFlowKey, TcpFlow)>,
    forget: Vec<TcpFlowKey>,
}

/// What is done with `flows` as their machine goes back to a point taken at
/// `to`, none for one of which that is not known, and `times` those of the
/// points it can still go to.
fn plan(flows: &[(TcpFlowKey, TcpFlow)], to: Option<u64>, times: &[Option<u64>], now: u64) -> Plan {
    let mut plan = Plan::default();
    for (key, flow) in flows {
        let live = !is_over(flow);
        if live {
            // Not used since the point: both ends are where they were.
            if to.is_some_and(|to| flow.moved_ns <= to) {
                continue;
            }
            // The machine never answered it: the caller asks again.
            let asked = flow.flags & (tcp_flow::SAW_SYN | tcp_flow::OLDER) == tcp_flow::SAW_SYN;
            if asked && flow.machine.flags == 0 {
                continue;
            }
        }
        let end = if live { now } else { flow.moved_ns };
        let there = has(flow, end, to);
        if live {
            let sent = known(flow.machine, tcp_end::SENT, flow.machine.seq);
            let acked = known(flow.caller, tcp_end::ACKED, flow.caller.ack);
            let other = acked.filter(|acked| Some(*acked) != sent);
            let waits = sent.into_iter().chain(other);
            plan.callers.extend(waits.map(|seq| (*key, seq)));
        }
        if there {
            let caller = known(flow.caller, tcp_end::SENT, flow.caller.seq).or(known(
                flow.machine,
                tcp_end::ACKED,
                flow.machine.ack,
            ));
            let machine = known(flow.machine, tcp_end::SENT, flow.machine.seq).or(known(
                flow.caller,
                tcp_end::ACKED,
                flow.caller.ack,
            ));
            plan.machine.push((
                *key,
                caller.unwrap_or(0).wrapping_sub(FAR),
                machine.unwrap_or(0).wrapping_add(FAR),
            ));
        }
        if live || there {
            let marked = TcpFlow {
                moved_ns: end,
                flags: flow.flags | tcp_flow::RESETTING,
                ..*flow
            };
            plan.mark.push((*key, marked));
        } else if !needed(flow, times) {
            plan.forget.push(*key);
        }
    }
    plan
}

fn known(end: TcpEnd, flag: u32, number: u32) -> Option<u32> {
    (end.flags & flag != 0).then_some(number)
}

/// A reset as from the machine, which its caller takes when it waits for
/// `seq`.
fn to_caller(key: &TcpFlowKey, gateway: Hardware, seq: u32) -> Vec<u8> {
    let segment = Segment {
        from: (hardware(key.machine), key.machine, key.machine_port),
        to: (gateway, key.caller, key.caller_port),
        seq,
        ack: 0,
        flags: TCP_RST,
        data: &[],
    };
    segment.frame()
}

/// What makes the machine say which number it waits for, and nothing else: one
/// byte far outside its window, which it answers with an acknowledgement and
/// does not take. That answer meets the mark on the connection, and is turned
/// into the one reset the machine takes.
fn probe(key: &TcpFlowKey, gateway: Hardware, seq: u32, ack: u32) -> Vec<u8> {
    let segment = Segment {
        from: (gateway, key.caller, key.caller_port),
        to: (hardware(key.machine), key.machine, key.machine_port),
        seq,
        ack,
        flags: TCP_ACK,
        data: &[0],
    };
    segment.frame()
}

struct Segment<'a> {
    from: (Hardware, Address, [u8; 2]),
    to: (Hardware, Address, [u8; 2]),
    seq: u32,
    ack: u32,
    flags: u8,
    data: &'a [u8],
}

impl Segment<'_> {
    /// The Ethernet frame it goes in, with its checksums.
    fn frame(&self) -> Vec<u8> {
        let mut tcp = [0u8; 20];
        tcp[0..2].copy_from_slice(&self.from.2);
        tcp[2..4].copy_from_slice(&self.to.2);
        tcp[4..8].copy_from_slice(&self.seq.to_be_bytes());
        tcp[8..12].copy_from_slice(&self.ack.to_be_bytes());
        tcp[12] = 0x50; // 20-byte header
        tcp[13] = self.flags;
        let length = u16::try_from(tcp.len() + self.data.len()).expect("a short segment");
        let mut pseudo = [0u8; 12];
        pseudo[0..4].copy_from_slice(&self.from.1);
        pseudo[4..8].copy_from_slice(&self.to.1);
        pseudo[9] = protocol::TCP;
        pseudo[10..12].copy_from_slice(&length.to_be_bytes());
        let tcp_sum = checksum(&[&pseudo, &tcp, self.data]);
        tcp[16..18].copy_from_slice(&tcp_sum);

        let mut ip = [0u8; 20];
        ip[0] = 0x45;
        ip[2..4].copy_from_slice(&(length + 20).to_be_bytes());
        ip[6] = 0x40; // DF
        ip[8] = IP_TTL;
        ip[9] = protocol::TCP;
        ip[12..16].copy_from_slice(&self.from.1);
        ip[16..20].copy_from_slice(&self.to.1);
        let ip_sum = checksum(&[&ip]);
        ip[10..12].copy_from_slice(&ip_sum);

        let mut frame = Vec::with_capacity(HEADERS + self.data.len());
        frame.extend_from_slice(&self.to.0);
        frame.extend_from_slice(&self.from.0);
        frame.extend_from_slice(&IPV4_ETHER);
        frame.extend_from_slice(&ip);
        frame.extend_from_slice(&tcp);
        frame.extend_from_slice(self.data);
        frame
    }
}

/// The internet checksum of `parts`, each but the last of an even length.
fn checksum(parts: &[&[u8]]) -> [u8; 2] {
    let mut sum = 0u32;
    for part in parts {
        for pair in part.chunks(2) {
            let last = pair.get(1).copied().unwrap_or(0);
            sum += u32::from(u16::from_be_bytes([pair[0], last]));
        }
    }
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    (!(sum as u16)).to_be_bytes()
}

/// Sends `frames` into the machine behind the tap `tap`: how many of them it
/// had no room for.
///
/// # Errors
///
/// When the tap cannot be sent to.
pub fn send_to_machine(tap: u32, frames: &[Vec<u8>]) -> io::Result<usize> {
    if frames.is_empty() {
        return Ok(0);
    }
    let proto = (libc::ETH_P_ALL as u16).to_be();
    // SAFETY: socket creates a new descriptor owned below.
    let fd = unsafe {
        libc::socket(
            libc::AF_PACKET,
            libc::SOCK_RAW | libc::SOCK_CLOEXEC,
            i32::from(proto),
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd was just opened and is owned exclusively here.
    let socket = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: sockaddr_ll is plain integers for which all zeroes is valid.
    let mut addr: libc::sockaddr_ll = unsafe { std::mem::zeroed() };
    addr.sll_family = libc::AF_PACKET as u16;
    addr.sll_protocol = proto;
    addr.sll_ifindex = i32::try_from(tap)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "tap index overflows i32"))?;
    // SAFETY: addr is initialized and outlives the bind call.
    let bound = unsafe {
        libc::bind(
            socket.as_raw_fd(),
            (&raw const addr).cast::<libc::sockaddr>(),
            std::mem::size_of::<libc::sockaddr_ll>() as libc::socklen_t,
        )
    };
    if bound < 0 {
        return Err(io::Error::last_os_error());
    }
    let until = Instant::now() + SENDING;
    let mut dropped = 0;
    for (at, frame) in frames.iter().enumerate() {
        if at > 0 && at % BURST == 0 {
            std::thread::sleep(BETWEEN_BURSTS);
        }
        loop {
            // SAFETY: frame is live and that long for the duration of send.
            let sent = unsafe {
                libc::send(
                    socket.as_raw_fd(),
                    frame.as_ptr().cast(),
                    frame.len(),
                    libc::MSG_DONTWAIT,
                )
            };
            if sent >= 0 {
                break;
            }
            let error = io::Error::last_os_error();
            let full = matches!(
                error.raw_os_error(),
                Some(libc::ENOBUFS | libc::EAGAIN | libc::EINTR)
            );
            if !full {
                return Err(error);
            }
            if Instant::now() >= until {
                dropped += 1;
                break;
            }
            std::thread::sleep(BETWEEN_BURSTS);
        }
    }
    Ok(dropped)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAP: u32 = 7;
    const GATEWAY: Hardware = [2, 0, 10, 64, 0, 1];
    /// When the points of these tests were taken.
    const FIRST: u64 = 100;
    const SECOND: u64 = 200;
    const NOW: u64 = 1_000;

    fn key(port: u16) -> TcpFlowKey {
        TcpFlowKey {
            machine: [10, 64, 0, 2],
            caller: [198, 51, 100, 2],
            machine_port: 8080u16.to_be_bytes(),
            caller_port: port.to_be_bytes(),
            tap: TAP,
        }
    }

    fn flow(began_ns: u64, moved_ns: u64, flags: u32) -> TcpFlow {
        let both = tcp_end::SENT | tcp_end::ACKED;
        TcpFlow {
            began_ns,
            moved_ns,
            machine: TcpEnd {
                seq: 5_000,
                ack: 900,
                flags: both,
            },
            caller: TcpEnd {
                seq: 900,
                ack: 5_000,
                flags: both,
            },
            flags,
            clock: 0,
        }
    }

    /// What is done with one connection: whether its caller is sent a reset,
    /// whether the machine is asked about it, whether it is marked, and
    /// whether it is forgotten.
    fn done(flow: TcpFlow, to: Option<u64>) -> (bool, bool, bool, bool) {
        let times = [Some(FIRST), Some(SECOND)];
        let plan = plan(&[(key(1), flow)], to, &times, NOW);
        for (_, marked) in &plan.mark {
            assert_ne!(marked.flags & tcp_flow::RESETTING, 0);
            let end = if is_over(&flow) { flow.moved_ns } else { NOW };
            assert_eq!(marked.moved_ns, end);
        }
        (
            !plan.callers.is_empty(),
            !plan.machine.is_empty(),
            !plan.mark.is_empty(),
            !plan.forget.is_empty(),
        )
    }

    #[test]
    fn a_connection_not_used_since_the_point_is_left_as_it_is() {
        let left = (false, false, false, false);
        for began in [0, 50, FIRST] {
            assert_eq!(done(flow(began, FIRST, 0), Some(FIRST)), left);
        }
        // Opened between the two, and idle since.
        let idle = flow(150, 160, tcp_flow::SAW_SYN);
        assert_eq!(done(idle, Some(SECOND)), left);
        // Asked for, and not answered by the machine.
        let mut asked = flow(300, 300, tcp_flow::SAW_SYN);
        asked.machine = TcpEnd::default();
        assert_eq!(done(asked, Some(FIRST)), left);
    }

    #[test]
    fn of_one_used_since_the_point_both_ends_are_told() {
        for began in [0, 50] {
            let used = flow(began, FIRST + 1, 0);
            assert_eq!(done(used, Some(FIRST)), (true, true, true, false));
        }
        // The machine at the point does not have it.
        let later = flow(150, 160, tcp_flow::SAW_SYN);
        assert_eq!(done(later, Some(FIRST)), (true, false, true, false));
        // But it may have an earlier one between the same ports.
        let again = flow(150, 160, tcp_flow::SAW_SYN | tcp_flow::OLDER);
        assert_eq!(done(again, Some(FIRST)), (true, true, true, false));
    }

    #[test]
    fn a_machine_at_a_point_nothing_is_known_of_keeps_no_connection() {
        for used in [flow(0, 50, 0), flow(300, 300, tcp_flow::SAW_SYN)] {
            assert_eq!(done(used, None), (true, true, true, false));
        }
    }

    /// One opened between two points and idle: going to the first ends it, and
    /// going on to the second, which has it, ends the machine's half.
    #[test]
    fn a_connection_ended_by_a_rewind_is_ended_at_a_later_point_too() {
        let opened = flow(150, 160, tcp_flow::SAW_SYN);
        let first = plan(
            &[(key(1), opened)],
            Some(FIRST),
            &[Some(FIRST), Some(SECOND)],
            NOW,
        );
        let (_, marked) = first.mark[0];
        assert_eq!(done(marked, Some(SECOND)), (false, true, true, false));
        // A third point, taken after that rewind, does not have it.
        assert_eq!(done(marked, Some(NOW + 1)), (false, false, false, false));
    }

    #[test]
    fn one_that_is_over_is_known_as_long_as_a_point_has_it() {
        let between = flow(150, 250, tcp_flow::SAW_SYN | tcp_flow::ENDED);
        assert_eq!(done(between, Some(SECOND)), (false, true, true, false));
        assert_eq!(done(between, Some(FIRST)), (false, false, false, false));
        let after = flow(250, 260, tcp_flow::SAW_SYN | tcp_flow::ENDED);
        assert_eq!(done(after, Some(FIRST)), (false, false, false, true));
        assert!(needed(&between, &[Some(FIRST), Some(SECOND)]));
        assert!(!needed(&between, &[Some(FIRST)]));
        assert!(!needed(&after, &[Some(FIRST), None]));
        assert!(needed(&flow(0, 50, tcp_flow::ENDED), &[Some(FIRST), None]));
    }

    #[test]
    fn a_caller_is_sent_a_reset_for_each_number_it_may_wait_for() {
        let mut used = flow(0, 500, 0);
        used.caller.ack = 4_000;
        let both = plan(&[(key(1), used)], Some(FIRST), &[Some(FIRST)], NOW);
        assert_eq!(both.callers, [(key(1), 5_000), (key(1), 4_000)]);
        used.machine = TcpEnd::default();
        let one = plan(&[(key(1), used)], Some(FIRST), &[Some(FIRST)], NOW);
        assert_eq!(one.callers, [(key(1), 4_000)]);
        let far = (900u32.wrapping_sub(FAR), 4_000 + FAR);
        assert_eq!(one.machine, [(key(1), far.0, far.1)]);
    }

    /// The sum over a frame's headers, checksums among them, is that of
    /// nothing.
    fn verifies(frame: &[u8]) {
        assert_eq!(checksum(&[&frame[14..34]]), [0, 0], "the IPv4 checksum");
        let segment = &frame[34..];
        let length = u16::try_from(segment.len()).expect("a short one");
        assert_eq!(frame[16..18], (length + 20).to_be_bytes());
        let mut pseudo = [0u8; 12];
        pseudo[..8].copy_from_slice(&frame[26..34]);
        pseudo[9] = protocol::TCP;
        pseudo[10..].copy_from_slice(&length.to_be_bytes());
        assert_eq!(checksum(&[&pseudo, segment]), [0, 0], "the TCP checksum");
    }

    #[test]
    fn a_reset_is_as_the_machine_would_send_it() {
        let key = key(41_234);
        let frame = to_caller(&key, GATEWAY, 0x1234_5678);
        assert_eq!(frame.len(), HEADERS);
        assert_eq!(frame[..6], GATEWAY);
        assert_eq!(frame[6..12], hardware(key.machine));
        assert_eq!(frame[12..14], IPV4_ETHER);
        assert_eq!(frame[23], protocol::TCP);
        assert_eq!(frame[26..30], key.machine);
        assert_eq!(frame[30..34], key.caller);
        assert_eq!(frame[34..36], key.machine_port);
        assert_eq!(frame[36..38], key.caller_port);
        assert_eq!(frame[38..42], 0x1234_5678u32.to_be_bytes());
        assert_eq!(frame[46..48], [0x50, TCP_RST]);
        verifies(&frame);
    }

    #[test]
    fn a_probe_carries_one_byte_as_from_the_caller() {
        let key = key(41_234);
        let frame = probe(&key, GATEWAY, 1, 2);
        assert_eq!(frame.len(), HEADERS + 1);
        assert_eq!(frame[..6], hardware(key.machine));
        assert_eq!(frame[6..12], GATEWAY);
        assert_eq!(frame[26..30], key.caller);
        assert_eq!(frame[34..36], key.caller_port);
        assert_eq!(frame[38..46], [0, 0, 0, 1, 0, 0, 0, 2]);
        assert_eq!(frame[47], TCP_ACK);
        verifies(&frame);
    }
}
