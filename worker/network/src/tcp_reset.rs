use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::Duration;

use virtax_network_maps::{Address, Hardware, protocol};

const TCP_RST: u8 = 0x04;
const IP_TTL: u8 = 64;
const IPV4_ETHER: [u8; 2] = [0x08, 0x00];

/// Builds a 54-byte Ethernet + IPv4 + TCP RST frame with valid IPv4 and TCP
/// checksums and the exact sequence number `seq`.
#[must_use]
pub fn tcp_rst_frame(
    eth_src: Hardware,
    eth_dst: Hardware,
    ip_src: Address,
    ip_dst: Address,
    sport: [u8; 2],
    dport: [u8; 2],
    seq: u32,
) -> [u8; 54] {
    let mut frame = [0u8; 54];
    frame[0..6].copy_from_slice(&eth_dst);
    frame[6..12].copy_from_slice(&eth_src);
    frame[12..14].copy_from_slice(&IPV4_ETHER);

    let mut ip = [0u8; 20];
    ip[0] = 0x45;
    ip[2..4].copy_from_slice(&40u16.to_be_bytes());
    ip[6] = 0x40; // DF
    ip[8] = IP_TTL;
    ip[9] = protocol::TCP;
    ip[12..16].copy_from_slice(&ip_src);
    ip[16..20].copy_from_slice(&ip_dst);
    let ip_sum = checksum(&ip);
    ip[10..12].copy_from_slice(&ip_sum);
    frame[14..34].copy_from_slice(&ip);

    let mut tcp = [0u8; 20];
    tcp[0..2].copy_from_slice(&sport);
    tcp[2..4].copy_from_slice(&dport);
    tcp[4..8].copy_from_slice(&seq.to_be_bytes());
    tcp[12] = 0x50; // 20-byte header
    tcp[13] = TCP_RST;
    let tcp_sum = tcp_checksum(&ip_src, &ip_dst, &tcp);
    tcp[16..18].copy_from_slice(&tcp_sum);
    frame[34..54].copy_from_slice(&tcp);

    frame
}

/// Sends raw Ethernet frames into `tap_index` (towards the guest machine) via
/// an `AF_PACKET` raw socket. Returns how many frames were handed to the kernel.
pub fn send_guest_frames(tap_index: u32, frames: &[[u8; 54]]) -> io::Result<usize> {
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
    addr.sll_ifindex = i32::try_from(tap_index)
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
    let mut sent = 0usize;
    for (idx, frame) in frames.iter().enumerate() {
        if idx > 0 && idx % 128 == 0 {
            std::thread::yield_now();
        }
        let mut tries = 0;
        loop {
            // SAFETY: frame is a live 54-byte slice for the duration of send.
            let n = unsafe {
                libc::send(
                    socket.as_raw_fd(),
                    frame.as_ptr().cast(),
                    frame.len(),
                    libc::MSG_DONTWAIT,
                )
            };
            if n >= 0 {
                sent += 1;
                break;
            }
            let err = io::Error::last_os_error();
            let transient = matches!(
                err.raw_os_error(),
                Some(libc::ENOBUFS | libc::EAGAIN | libc::EWOULDBLOCK)
            );
            if transient && tries < 3 {
                tries += 1;
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            return Err(err);
        }
    }
    Ok(sent)
}

fn fold(mut sum: u32) -> [u8; 2] {
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    (!(sum as u16)).to_be_bytes()
}

fn checksum(bytes: &[u8]) -> [u8; 2] {
    let mut sum = 0u32;
    for chunk in bytes.chunks_exact(2) {
        sum += u32::from(u16::from_be_bytes([chunk[0], chunk[1]]));
    }
    fold(sum)
}

fn tcp_checksum(src: &Address, dst: &Address, tcp: &[u8; 20]) -> [u8; 2] {
    let mut sum = u32::from(u16::from_be_bytes([src[0], src[1]]))
        + u32::from(u16::from_be_bytes([src[2], src[3]]))
        + u32::from(u16::from_be_bytes([dst[0], dst[1]]))
        + u32::from(u16::from_be_bytes([dst[2], dst[3]]))
        + u32::from(protocol::TCP)
        + 20u32;
    for chunk in tcp.chunks_exact(2) {
        sum += u32::from(u16::from_be_bytes([chunk[0], chunk[1]]));
    }
    fold(sum)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tcp_rst_frame_has_valid_headers_and_checksums() {
        let eth_src = [0x02, 0x00, 10, 64, 0, 2];
        let eth_dst = [0x02, 0x00, 10, 64, 0, 1];
        let ip_src = [10, 64, 0, 2];
        let ip_dst = [198, 51, 100, 2];
        let sport = 8080u16.to_be_bytes();
        let dport = 41234u16.to_be_bytes();
        let seq = 0x1234_5678u32;
        let frame = tcp_rst_frame(eth_src, eth_dst, ip_src, ip_dst, sport, dport, seq);

        assert_eq!(&frame[0..6], &eth_dst);
        assert_eq!(&frame[6..12], &eth_src);
        assert_eq!(&frame[12..14], &[0x08, 0x00]);
        assert_eq!(frame[14], 0x45);
        assert_eq!(&frame[16..18], &40u16.to_be_bytes());
        assert_eq!(frame[23], protocol::TCP);
        assert_eq!(&frame[26..30], &ip_src);
        assert_eq!(&frame[30..34], &ip_dst);
        assert_eq!(checksum(&frame[14..34]), [0, 0], "IPv4 checksum verifies");

        assert_eq!(&frame[34..36], &sport);
        assert_eq!(&frame[36..38], &dport);
        assert_eq!(&frame[38..42], &seq.to_be_bytes());
        assert_eq!(frame[46], 0x50);
        assert_eq!(frame[47], TCP_RST);
        let tcp_slice: &[u8; 20] = frame[34..54].try_into().expect("20 bytes");
        assert_eq!(
            tcp_checksum(&ip_src, &ip_dst, tcp_slice),
            [0, 0],
            "TCP checksum verifies"
        );
    }
}
