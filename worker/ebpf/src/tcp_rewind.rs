use aya_ebpf::bindings::TC_ACT_SHOT;
use aya_ebpf::bindings::tcx_action_base::TCX_NEXT;
use aya_ebpf::helpers::{bpf_ktime_get_ns, bpf_redirect};
use aya_ebpf::programs::TcContext;
use virtax_network_maps::{Address, Hardware, TcpFlow, TcpFlowKey, protocol, tcp_flow};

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
    advances: bool,
    is_syn_only: bool,
    is_rst: bool,
    has_ack: bool,
}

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
    Some(Parsed {
        ip,
        tcp,
        ip_hdr,
        seq,
        ack,
        seq_end: seq.wrapping_add(seg_len),
        advances: seg_len > 0 || is_rst,
        is_syn_only,
        is_rst,
        has_ack,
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

/// Runs at TC ingress (Order::First) of a tracked tap: observes TCP segments
/// leaving the machine, and on flows marked RESETTING reflects a valid RST
/// straight back to the machine so stale data never leaks and lingering guest
/// sockets close immediately.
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
    if let Some(ptr) = maps::tcp_flow_mut(&key) {
        // SAFETY: ptr points to the map value for this key, valid for the program's run.
        let mut st = unsafe { *ptr };
        if st.flags & tcp_flow::RESETTING != 0 {
            if p.is_rst {
                return TCX_NEXT;
            }
            if !p.is_syn_only {
                return if p.has_ack {
                    reflect_rst(&ctx, ifindex, &p)
                } else {
                    TC_ACT_SHOT
                };
            }
        }
        if p.is_syn_only {
            let fresh = TcpFlow {
                moved_ns: now(),
                m_seq: p.seq_end,
                c_ack: 0,
                c_seq: 0,
                m_ack: 0,
                first_c_seq: 0,
                flags: tcp_flow::SAW_SYN | tcp_flow::HAS_M,
            };
            // SAFETY: as above.
            unsafe { *ptr = fresh };
            return TCX_NEXT;
        }
        let mut advanced = p.is_rst;
        if st.flags & tcp_flow::HAS_M == 0 {
            st.m_seq = p.seq_end;
            st.flags |= tcp_flow::HAS_M;
            if p.advances {
                advanced = true;
            }
        } else if seq_gt(p.seq_end, st.m_seq) {
            st.m_seq = p.seq_end;
            advanced = true;
        }
        if p.has_ack {
            if st.flags & tcp_flow::HAS_M_ACK == 0 || seq_gt(p.ack, st.m_ack) {
                st.m_ack = p.ack;
            }
            st.flags |= tcp_flow::HAS_M_ACK;
            if st.flags & tcp_flow::HAS_C == 0 {
                st.c_seq = p.ack;
            }
        }
        if p.is_rst {
            st.flags |= tcp_flow::SAW_RST;
        }
        if advanced {
            st.moved_ns = now();
        }
        // SAFETY: as above.
        unsafe { *ptr = st };
        return TCX_NEXT;
    }
    if p.is_rst {
        return TCX_NEXT;
    }
    let mut flags = tcp_flow::HAS_M;
    if p.is_syn_only {
        flags |= tcp_flow::SAW_SYN;
    }
    let (m_ack, c_seq, first_c_seq) = if p.has_ack && !p.is_syn_only {
        flags |= tcp_flow::HAS_M_ACK;
        (p.ack, p.ack, p.ack)
    } else {
        (0, 0, 0)
    };
    let entry = TcpFlow {
        moved_ns: if p.advances { now() } else { 0 },
        m_seq: p.seq_end,
        c_ack: 0,
        c_seq,
        m_ack,
        first_c_seq,
        flags,
    };
    maps::tcp_flow_insert(&key, &entry);
    TCX_NEXT
}

/// Runs at TC egress (Order::Last) of a tracked tap: observes TCP segments
/// entering the machine from callers (public port, private net, or host).
pub fn to_machine(ctx: TcContext) -> i32 {
    let Some(p) = parse(&ctx) else {
        return TCX_NEXT;
    };
    let ifindex = packet::fields(&ctx).ifindex;
    let key = TcpFlowKey {
        machine: p.ip.destination,
        caller: p.ip.source,
        machine_port: p.tcp.destination,
        caller_port: p.tcp.source,
        tap: ifindex,
    };
    if let Some(ptr) = maps::tcp_flow_mut(&key) {
        // SAFETY: ptr points to the map value for this key, valid for the program's run.
        let mut st = unsafe { *ptr };
        if st.flags & tcp_flow::RESETTING != 0 && !p.is_syn_only {
            return TCX_NEXT;
        }
        if p.is_syn_only {
            let fresh = TcpFlow {
                moved_ns: now(),
                m_seq: 0,
                c_ack: 0,
                c_seq: p.seq_end,
                m_ack: 0,
                first_c_seq: 0,
                flags: tcp_flow::SAW_SYN | tcp_flow::HAS_C,
            };
            // SAFETY: as above.
            unsafe { *ptr = fresh };
            return TCX_NEXT;
        }
        let mut advanced = p.is_rst;
        if st.flags & tcp_flow::HAS_C == 0 {
            st.c_seq = p.seq_end;
            if st.flags & (tcp_flow::SAW_SYN | tcp_flow::HAS_M_ACK) == 0 {
                st.first_c_seq = p.seq;
            }
            st.flags |= tcp_flow::HAS_C;
            if p.advances {
                advanced = true;
            }
        } else if seq_gt(p.seq_end, st.c_seq) {
            st.c_seq = p.seq_end;
            advanced = true;
        }
        if p.has_ack {
            if st.flags & tcp_flow::HAS_C_ACK == 0 || seq_gt(p.ack, st.c_ack) {
                st.c_ack = p.ack;
            }
            st.flags |= tcp_flow::HAS_C_ACK;
            if st.flags & tcp_flow::HAS_M == 0 {
                st.m_seq = p.ack;
            }
        }
        if p.is_rst {
            st.flags |= tcp_flow::SAW_RST;
        }
        if advanced {
            st.moved_ns = now();
        }
        // SAFETY: as above.
        unsafe { *ptr = st };
        return TCX_NEXT;
    }
    if p.is_rst {
        return TCX_NEXT;
    }
    let mut flags = tcp_flow::HAS_C;
    if p.is_syn_only {
        flags |= tcp_flow::SAW_SYN;
    }
    let (c_ack, m_seq) = if p.has_ack && !p.is_syn_only {
        flags |= tcp_flow::HAS_C_ACK;
        (p.ack, p.ack)
    } else {
        (0, 0)
    };
    let entry = TcpFlow {
        moved_ns: if p.advances { now() } else { 0 },
        m_seq,
        c_ack,
        c_seq: p.seq_end,
        m_ack: 0,
        first_c_seq: if p.is_syn_only { 0 } else { p.seq },
        flags,
    };
    maps::tcp_flow_insert(&key, &entry);
    TCX_NEXT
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
