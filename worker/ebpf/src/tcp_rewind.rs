//! What passes on the TCP connections of a machine that can go back to a point
//! of it, so that a rewind tells apart those it may keep from those it has to
//! end: see `worker/network/src/tcp.rs`, which reads it.

use aya_ebpf::bindings::TC_ACT_SHOT;
use aya_ebpf::bindings::tcx_action_base::TCX_NEXT;
use aya_ebpf::helpers::{bpf_ktime_get_ns, bpf_redirect};
use aya_ebpf::programs::TcContext;
use virtax_network_maps::{
    Address, Hardware, TcpEnd, TcpFlow, TcpFlowKey, protocol, tcp_end, tcp_flow,
};

use crate::maps;
use crate::packet::{self, ETHERNET, IPV4, tcp};

const KIND: usize = 12;
const FRAGMENT_OFFSET: u16 = 0x1fff;
const MIN_IP_HEADER: usize = 20;
const MIN_TCP_HEADER: usize = 20;
const RST_FRAME_LEN: u32 = 54;
const IP_TTL: u8 = 64;
const IHL_5: u8 = 0x45;

#[repr(C)]
#[derive(Clone, Copy)]
struct Ipv4Hdr {
    version_length: u8,
    service: u8,
    length: [u8; 2],
    identification: [u8; 2],
    fragment: [u8; 2],
    ttl: u8,
    protocol: u8,
    checksum: [u8; 2],
    source: Address,
    destination: Address,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TcpHdr {
    source: [u8; 2],
    destination: [u8; 2],
    sequence: [u8; 4],
    acknowledged: [u8; 4],
    offset: u8,
    flags: u8,
}

struct Parsed {
    ip: Ipv4Hdr,
    tcp: TcpHdr,
    ip_hdr: usize,
    seq: u32,
    ack: u32,
    seq_end: u32,
    /// Whether it carries anything that has a number: data, a SYN or a FIN. A
    /// keepalive probe or a plain acknowledgement does not.
    advances: bool,
    is_syn_only: bool,
    is_rst: bool,
    is_fin: bool,
    has_ack: bool,
    clocks: Clocks,
}

/// The timestamps of a packet, where Linux puts them on all but a SYN: the
/// first of the options, after two that say nothing. Always numbers, 0 where
/// there are none: of an Option the compiler makes code the verifier refuses.
#[derive(Clone, Copy)]
struct Clocks {
    there: bool,
    /// The sender's.
    own: u32,
    /// The receiver's, as the sender last saw it.
    other: u32,
}

const CLOCKS: u32 = u32::from_ne_bytes([1, 1, 8, 10]);
const CLOCKS_LEN: usize = 12;
const CHECKSUM: usize = 16;
const OPTIONS: usize = 20;
const OWN_CLOCK: usize = OPTIONS + 4;

#[inline(always)]
fn parse(ctx: &TcContext) -> Option<Parsed> {
    let kind: [u8; 2] = ctx.load(KIND).ok()?;
    if kind != IPV4 {
        return None;
    }
    let ip: Ipv4Hdr = ctx.load(ETHERNET).ok()?;
    if ip.version_length >> 4 != 4 || ip.protocol != protocol::TCP {
        return None;
    }
    if u16::from_be_bytes(ip.fragment) & FRAGMENT_OFFSET != 0 {
        return None;
    }
    let ip_hdr = usize::from(ip.version_length & 0x0f) * 4;
    if ip_hdr < MIN_IP_HEADER {
        return None;
    }
    let tcp: TcpHdr = ctx.load(ETHERNET + ip_hdr).ok()?;
    let tcp_hdr = usize::from(tcp.offset >> 4) * 4;
    if tcp_hdr < MIN_TCP_HEADER {
        return None;
    }
    let skb_ip_len = ctx.len().saturating_sub(ETHERNET as u32);
    let ip_len = u32::from(u16::from_be_bytes(ip.length));
    // Short frames (<60 B Ethernet) may carry Ethernet padding, so ip_len is exact.
    // TSO/GSO frames may carry ip_len == 0 or one MSS, so skb_ip_len is exact.
    let total_ip_len = if ip_len == 0 || (skb_ip_len > 46 && skb_ip_len > ip_len) {
        skb_ip_len
    } else {
        ip_len
    };
    let hdrs = (ip_hdr + tcp_hdr) as u32;
    let payload_len = total_ip_len.saturating_sub(hdrs);
    let syn = u32::from(tcp.flags & tcp::SYN != 0);
    let fin = u32::from(tcp.flags & tcp::FIN != 0);
    let seg_len = payload_len.saturating_add(syn).saturating_add(fin);
    let seq = u32::from_be_bytes(tcp.sequence);
    let ack = u32::from_be_bytes(tcp.acknowledged);
    let is_syn_only = (tcp.flags & (tcp::SYN | tcp::ACK)) == tcp::SYN;
    let is_rst = tcp.flags & tcp::RST != 0;
    let has_ack = tcp.flags & tcp::ACK != 0;
    let mut clocks = Clocks {
        there: false,
        own: 0,
        other: 0,
    };
    if tcp_hdr >= OPTIONS + CLOCKS_LEN
        && let Ok([kind, own, other]) = ctx.load::<[u32; 3]>(ETHERNET + ip_hdr + OPTIONS)
        && kind == CLOCKS
    {
        clocks = Clocks {
            there: true,
            own: u32::from_be(own),
            other: u32::from_be(other),
        };
    }
    Some(Parsed {
        ip,
        tcp,
        ip_hdr,
        seq,
        ack,
        seq_end: seq.wrapping_add(seg_len),
        advances: seg_len > 0,
        is_syn_only,
        is_rst,
        is_fin: fin != 0,
        has_ack,
        clocks,
    })
}

#[inline(always)]
fn seq_gt(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

#[inline(always)]
fn now() -> u64 {
    // SAFETY: bpf_ktime_get_ns has no preconditions.
    unsafe { bpf_ktime_get_ns() }
}

/// Which end a packet is from.
#[derive(Clone, Copy)]
enum Sender {
    Machine,
    Caller,
}

/// Runs at TC ingress (Order::First) of a watched tap, on what leaves the
/// machine. What it sends on a connection a rewind ended is answered with a
/// reset, whose number is the one the machine itself waits for, and goes no
/// further: nothing it said before the rewind is taken up again, and its half
/// is closed at once.
pub fn from_machine(ctx: TcContext) -> i32 {
    let Some(p) = parse(&ctx) else {
        return TCX_NEXT;
    };
    let ifindex = packet::fields(&ctx).ifindex;
    let key = TcpFlowKey {
        machine: p.ip.source,
        caller: p.ip.destination,
        machine_port: p.tcp.source,
        caller_port: p.tcp.destination,
        tap: ifindex,
    };
    let Some(flow) = maps::tcp_flow(&key) else {
        opened(&key, &p, Sender::Machine);
        return TCX_NEXT;
    };
    // SAFETY: flow is the map's value for this key, valid for the program's run.
    let flags = unsafe { (*flow).flags };
    if flags & tcp_flow::RESETTING != 0 && !p.is_syn_only && !p.is_rst {
        return if p.has_ack {
            reflect_rst(&ctx, ifindex, &p)
        } else {
            TC_ACT_SHOT
        };
    }
    keeps_clock(&ctx, flow, &p);
    seen(&key, flow, &p, Sender::Machine);
    TCX_NEXT
}

/// A machine that went back has its clock of then, and TCP drops what comes
/// with an earlier time than it has seen on that connection. The caller may
/// have seen a later one though nothing was sent since the point, on the
/// answer to a keepalive: until the machine's clock is past that, its packets
/// carry the time the caller saw last.
#[inline(always)]
fn keeps_clock(ctx: &TcContext, flow: *mut TcpFlow, p: &Parsed) {
    if !p.clocks.there {
        return;
    }
    let own = p.clocks.own;
    // SAFETY: flow is the map's value for this packet's connection, valid for the program's run; four bytes are read and written whole.
    let shown = unsafe { (*flow).clock };
    if shown == 0 || seq_gt(own, shown) {
        // SAFETY: as above.
        unsafe { (*flow).clock = own };
        return;
    }
    if shown == own {
        return;
    }
    let segment = ETHERNET + p.ip_hdr;
    let (from, to) = (own.to_be(), shown.to_be());
    // A packet with one of the two changed only has a wrong checksum: it is
    // lost, as one with the earlier time is.
    if (ctx.l4_csum_replace(segment + CHECKSUM, from.into(), to.into(), 4)).is_ok() {
        let _ = ctx.store(segment + OWN_CLOCK, &to, 0);
    }
}

/// Runs at TC egress (Order::Last) of a watched tap, on what enters the
/// machine, whoever sent it.
pub fn to_machine(ctx: TcContext) -> i32 {
    let Some(p) = parse(&ctx) else {
        return TCX_NEXT;
    };
    let key = TcpFlowKey {
        machine: p.ip.destination,
        caller: p.ip.source,
        machine_port: p.tcp.destination,
        caller_port: p.tcp.source,
        tap: packet::fields(&ctx).ifindex,
    };
    match maps::tcp_flow(&key) {
        Some(flow) => {
            saw_clock(flow, &p);
            seen(&key, flow, &p, Sender::Caller);
        }
        None => opened(&key, &p, Sender::Caller),
    }
    TCX_NEXT
}

/// The caller says itself which time of the machine it saw last.
#[inline(always)]
fn saw_clock(flow: *mut TcpFlow, p: &Parsed) {
    let saw = p.clocks.other;
    // SAFETY: as in keeps_clock.
    unsafe {
        let shown = (*flow).clock;
        if p.clocks.there && p.has_ack && saw != 0 && (shown == 0 || seq_gt(saw, shown)) {
            (*flow).clock = saw;
        }
    }
}

/// The first packet seen of a connection. One opened before the tap was
/// watched has not moved until something new is sent on it: until then every
/// point has it as it is, however often its ends probe each other. What a
/// probe tells is the clock the caller saw.
#[inline(always)]
fn opened(key: &TcpFlowKey, p: &Parsed, from: Sender) {
    if p.is_rst || !(p.advances || p.clocks.there) {
        return;
    }
    let at = now();
    let mut end = TcpEnd {
        seq: 0,
        ack: 0,
        flags: 0,
    };
    if p.advances {
        end.seq = p.seq_end;
        end.flags = tcp_end::SENT;
    }
    if p.has_ack {
        end.ack = p.ack;
        end.flags |= tcp_end::ACKED;
    }
    if p.is_fin {
        end.flags |= tcp_end::FIN;
    }
    let none = TcpEnd {
        seq: 0,
        ack: 0,
        flags: 0,
    };
    let (machine, caller) = match from {
        Sender::Machine => (end, none),
        Sender::Caller => (none, end),
    };
    let flow = TcpFlow {
        began_ns: if p.is_syn_only { at } else { 0 },
        moved_ns: if p.advances { at } else { 0 },
        machine,
        caller,
        flags: if p.is_syn_only { tcp_flow::SAW_SYN } else { 0 },
        clock: match from {
            Sender::Machine => p.clocks.own,
            Sender::Caller if p.has_ack => p.clocks.other,
            Sender::Caller => 0,
        },
    };
    maps::tcp_flow_insert(key, &flow);
}

/// A later packet of a connection.
#[inline(always)]
fn seen(key: &TcpFlowKey, flow: *mut TcpFlow, p: &Parsed, from: Sender) {
    // SAFETY: flow is the map's value for this key, valid for the program's run; each end is written by one direction.
    let (flags, began, machine, caller) =
        unsafe { ((*flow).flags, (*flow).began_ns, (*flow).machine, (*flow).caller) };
    let (mine, theirs) = match from {
        Sender::Machine => (machine, caller),
        Sender::Caller => (caller, machine),
    };
    let over = flags & (tcp_flow::RESETTING | tcp_flow::ENDED) != 0;
    if p.is_syn_only {
        if !over
            && flags & tcp_flow::SAW_SYN != 0
            && mine.flags == tcp_end::SENT
            && mine.seq == p.seq_end
        {
            // The same SYN once more.
            return;
        }
        let older = flags & tcp_flow::OLDER != 0 || began <= maps::tcp_last_point(key.tap);
        let at = now();
        let end = TcpEnd {
            seq: p.seq_end,
            ack: 0,
            flags: tcp_end::SENT,
        };
        let none = TcpEnd {
            seq: 0,
            ack: 0,
            flags: 0,
        };
        let (machine, caller) = match from {
            Sender::Machine => (end, none),
            Sender::Caller => (none, end),
        };
        let fresh = TcpFlow {
            began_ns: at,
            moved_ns: at,
            machine,
            caller,
            flags: match older {
                true => tcp_flow::SAW_SYN | tcp_flow::OLDER,
                false => tcp_flow::SAW_SYN,
            },
            clock: 0,
        };
        // SAFETY: as above.
        unsafe { *flow = fresh };
        return;
    }
    if over {
        return;
    }
    if p.is_rst {
        // Its receiver takes a reset with the number it waits for, and no other.
        let sent = mine.flags & tcp_end::SENT != 0;
        let acked = theirs.flags & tcp_end::ACKED != 0;
        if (sent && p.seq == mine.seq) || (acked && p.seq == theirs.ack) || (!sent && !acked) {
            ended(key, flow, flags, began);
        }
        return;
    }
    let mut end = mine;
    let mut moved = false;
    // Back at a point, an end sends again what it did not know then to have
    // arrived. Of a connection older than the watch only the other end tells
    // that it had.
    let arrived = theirs.flags & tcp_end::ACKED != 0 && !seq_gt(p.seq_end, theirs.ack);
    if p.advances
        && !arrived
        && (mine.flags & tcp_end::SENT == 0 || seq_gt(p.seq_end, mine.seq))
    {
        end.seq = p.seq_end;
        end.flags |= tcp_end::SENT;
        moved = true;
    }
    if p.has_ack && (mine.flags & tcp_end::ACKED == 0 || seq_gt(p.ack, mine.ack)) {
        end.ack = p.ack;
        end.flags |= tcp_end::ACKED;
        // What the machine takes only now, a point taken before does not have,
        // though it was sent before. The first number it says of a connection
        // nothing was sent on is none of that.
        moved |= matches!(from, Sender::Machine)
            && (mine.flags & tcp_end::ACKED != 0 || theirs.flags & tcp_end::SENT != 0);
    }
    if p.is_fin {
        end.flags |= tcp_end::FIN;
    }
    if end != mine {
        // SAFETY: as above.
        unsafe {
            match from {
                Sender::Machine => (*flow).machine = end,
                Sender::Caller => (*flow).caller = end,
            }
        }
    }
    if end.flags & theirs.flags & tcp_end::FIN != 0
        && end.ack == theirs.seq
        && theirs.ack == end.seq
    {
        ended(key, flow, flags, began);
    } else if moved {
        // SAFETY: as above.
        unsafe { (*flow).moved_ns = now() };
    }
}

/// The connection is over. No kept point has it when it was opened after the
/// last of them: it is forgotten then, and is kept for a rewind otherwise.
#[inline(always)]
fn ended(key: &TcpFlowKey, flow: *mut TcpFlow, flags: u32, began: u64) {
    if flags & tcp_flow::SAW_SYN != 0
        && flags & tcp_flow::OLDER == 0
        && began > maps::tcp_last_point(key.tap)
    {
        maps::tcp_flow_forget(key);
        return;
    }
    // SAFETY: flow is the map's value for this key, valid for the program's run.
    unsafe {
        (*flow).moved_ns = now();
        (*flow).flags = flags | tcp_flow::ENDED;
    }
}

/// Rewrites the guest's outgoing packet into a 54-byte TCP RST directed back
/// into the guest tap with SEQ = guest's ACK (exact M.RCV.NXT).
#[inline(always)]
fn reflect_rst(ctx: &TcContext, ifindex: u32, p: &Parsed) -> i32 {
    if ctx.len() > 1514 || p.ip_hdr != MIN_IP_HEADER {
        return TC_ACT_SHOT;
    }
    let Ok(eth_dst) = ctx.load::<Hardware>(0) else {
        return TC_ACT_SHOT;
    };
    let Ok(eth_src) = ctx.load::<Hardware>(6) else {
        return TC_ACT_SHOT;
    };
    if ctx.change_tail(RST_FRAME_LEN, 0).is_err() {
        return TC_ACT_SHOT;
    }
    let mut eth = [0u8; 14];
    eth[..6].copy_from_slice(&eth_src);
    eth[6..12].copy_from_slice(&eth_dst);
    eth[12..14].copy_from_slice(&IPV4);
    if ctx.store(0, &eth, 0).is_err() {
        return TC_ACT_SHOT;
    }

    let mut ip = [0u8; 20];
    ip[0] = IHL_5;
    ip[2..4].copy_from_slice(&40u16.to_be_bytes());
    ip[6] = 0x40;
    ip[8] = IP_TTL;
    ip[9] = protocol::TCP;
    ip[12..16].copy_from_slice(&p.ip.destination);
    ip[16..20].copy_from_slice(&p.ip.source);
    let ip_sum = checksum20(&ip);
    ip[10..12].copy_from_slice(&ip_sum);
    if ctx.store(14, &ip, 0).is_err() {
        return TC_ACT_SHOT;
    }

    let mut tcp_hdr = [0u8; 20];
    tcp_hdr[0..2].copy_from_slice(&p.tcp.destination);
    tcp_hdr[2..4].copy_from_slice(&p.tcp.source);
    tcp_hdr[4..8].copy_from_slice(&p.ack.to_be_bytes());
    tcp_hdr[12] = 0x50;
    tcp_hdr[13] = tcp::RST;
    let tcp_sum = tcp_checksum(&p.ip.destination, &p.ip.source, &tcp_hdr);
    tcp_hdr[16..18].copy_from_slice(&tcp_sum);
    if ctx.store(34, &tcp_hdr, 0).is_err() {
        return TC_ACT_SHOT;
    }

    // SAFETY: bpf_redirect only records the target device for this tc program.
    unsafe { bpf_redirect(ifindex, 0) as i32 }
}

#[inline(always)]
fn checksum20(header: &[u8; 20]) -> [u8; 2] {
    let mut sum = 0u32;
    for pair in header.as_chunks::<2>().0 {
        sum += u32::from(u16::from_be_bytes(*pair));
    }
    sum = (sum & 0xffff) + (sum >> 16);
    sum = (sum & 0xffff) + (sum >> 16);
    (!(sum as u16)).to_be_bytes()
}

#[inline(always)]
fn tcp_checksum(src: &Address, dst: &Address, tcp_hdr: &[u8; 20]) -> [u8; 2] {
    let mut sum = u32::from(u16::from_be_bytes([src[0], src[1]]))
        + u32::from(u16::from_be_bytes([src[2], src[3]]))
        + u32::from(u16::from_be_bytes([dst[0], dst[1]]))
        + u32::from(u16::from_be_bytes([dst[2], dst[3]]))
        + u32::from(protocol::TCP)
        + 20u32;
    for pair in tcp_hdr.as_chunks::<2>().0 {
        sum += u32::from(u16::from_be_bytes(*pair));
    }
    sum = (sum & 0xffff) + (sum >> 16);
    sum = (sum & 0xffff) + (sum >> 16);
    (!(sum as u16)).to_be_bytes()
}
