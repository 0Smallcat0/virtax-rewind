use std::ffi::CString;
use std::fs::{File, OpenOptions};
use std::io;
use std::marker::PhantomData;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::time::Duration;

use aya::Pod;

use crate::{Error, TapName};

/// The name of the card `index`, while there is one.
pub(crate) fn name(index: u32) -> Option<String> {
    let mut buffer = [0u8; libc::IF_NAMESIZE];
    // SAFETY: the buffer is IF_NAMESIZE bytes, as if_indextoname writes at most.
    let named = unsafe { libc::if_indextoname(index, buffer.as_mut_ptr().cast()) };
    if named.is_null() {
        return None;
    }
    let end = buffer.iter().position(|byte| *byte == 0)?;
    String::from_utf8(buffer[..end].to_vec()).ok()
}

pub(crate) fn index(name: &str) -> Option<u32> {
    let name = CString::new(name).ok()?;
    // SAFETY: name is a NUL-terminated string that lives across the call.
    let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
    (index != 0).then_some(index)
}

pub(crate) fn look_at_the_host() {
    let read = |path: &str| {
        std::fs::read_to_string(path)
            .ok()
            .map(|value| value.trim().to_owned())
    };
    if read("/proc/sys/net/ipv4/ip_forward").as_deref() != Some("1") {
        tracing::warn!("ip forwarding is off: machines cannot reach the outside through this host");
    }
    if strict(read("/proc/sys/net/ipv4/conf/all/rp_filter").as_deref()) {
        tracing::warn!(
            "net.ipv4.conf.all.rp_filter is 1 on this host: the kernel checks each packet's way back strictly on every device whatever the device's own setting, so machines reach no host service, nothing of this host and nothing outside. Set it to 0 or 2 (sysctl -w net.ipv4.conf.all.rp_filter=2, and the same in a file of /etc/sysctl.d so that it holds after a reboot); the worker does not change it"
        );
    }
}

/// Whether the host's check of a packet's way back for every device, as
/// read, is the strict one, which no device's own setting loosens: the
/// kernel takes the larger of the two.
pub(crate) fn strict(all: Option<&str>) -> bool {
    all == Some("1")
}

/// Turns the host's check of a packet's way back off for `device`, a tap or
/// the tunnel: a machine's packet comes in by its tap while the way back to
/// its address goes by the worker's own device, and the packet programs
/// check a machine's source themselves.
pub(crate) fn unchecked(device: &str) {
    let path = format!("/proc/sys/net/ipv4/conf/{device}/rp_filter");
    if let Err(error) = std::fs::write(&path, "0") {
        tracing::warn!(path, %error, "the host's check of a packet's way back stays on for this device");
    }
}

pub(crate) fn look_at_the_tunnel(device: &str) {
    let path = format!("/proc/sys/net/ipv4/conf/{device}/forwarding");
    let forwards = std::fs::read_to_string(&path).is_ok_and(|value| value.trim() == "1");
    if !forwards {
        tracing::warn!(
            path,
            "forwarding is off on the tunnel: what machines send back cannot go out of the edge"
        );
    }
}

pub(crate) fn make_tap(name: &TapName) -> Result<(), Error> {
    let tun = queue(name)?;
    // SAFETY: TUNSETPERSIST takes an integer argument and touches no memory of ours.
    let persist = unsafe { libc::ioctl(tun.as_raw_fd(), libc::TUNSETPERSIST, 1 as libc::c_ulong) };
    if persist < 0 {
        return Err(Error::Tap {
            action: "keeping",
            tap: name.clone(),
            source: io::Error::last_os_error(),
        });
    }
    Ok(())
}

pub(crate) fn queue(name: &TapName) -> Result<File, Error> {
    let failed = |action| {
        move |source| Error::Tap {
            action,
            tap: name.clone(),
            source,
        }
    };
    let tun = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/net/tun")
        .map_err(failed("opening /dev/net/tun for"))?;
    // SAFETY: ifreq is plain data for which all zeroes is a valid value.
    let mut request: libc::ifreq = unsafe { std::mem::zeroed() };
    for (slot, byte) in request.ifr_name.iter_mut().zip(name.as_str().bytes()) {
        *slot = libc::c_char::from_ne_bytes([byte]);
    }
    let flags = libc::IFF_TAP | libc::IFF_NO_PI | libc::IFF_VNET_HDR | libc::IFF_MULTI_QUEUE;
    request.ifr_ifru.ifru_flags = i16::try_from(flags)
        .map_err(|_| failed("making")(io::Error::from(io::ErrorKind::InvalidInput)))?;
    // SAFETY: TUNSETIFF reads and writes the ifreq it is given, which lives across the call.
    let set = unsafe { libc::ioctl(tun.as_raw_fd(), libc::TUNSETIFF, &raw mut request) };
    if set < 0 {
        return Err(failed("making")(io::Error::last_os_error()));
    }
    Ok(tun)
}

pub(crate) fn monotonic() -> Duration {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: clock_gettime writes one timespec, which lives across the call.
    let read = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut now) };
    if read != 0 {
        return Duration::ZERO;
    }
    Duration::new(
        u64::try_from(now.tv_sec).unwrap_or(0),
        u32::try_from(now.tv_nsec).unwrap_or(0),
    )
}

pub(crate) fn is_bpf(path: &std::path::Path) -> Result<bool, Error> {
    let failed = |source| Error::File {
        action: "reading the file system of",
        path: path.to_owned(),
        source,
    };
    let name = CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| failed(io::Error::from(io::ErrorKind::InvalidInput)))?;
    // SAFETY: statfs is plain data for which all zeroes is a valid value.
    let mut found: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: name is NUL-terminated and found is one statfs; both live across the call.
    let read = unsafe { libc::statfs(name.as_ptr(), &raw mut found) };
    if read != 0 {
        return Err(failed(io::Error::last_os_error()));
    }
    Ok(found.f_type == libc::BPF_FS_MAGIC)
}

// BPF_OBJ_GET, BPF_MAP_LOOKUP_ELEM, BPF_MAP_LOOKUP_BATCH, BPF_MAP_UPDATE_BATCH,
// BPF_MAP_DELETE_BATCH and BPF_LINK_DETACH in the bpf command enum of
// linux/bpf.h.
const OBJECT_GET: libc::c_long = 7;
const LOOKUP: libc::c_long = 1;
const LOOKUP_BATCH: libc::c_long = 24;
const UPDATE_BATCH: libc::c_long = 26;
const DELETE_BATCH: libc::c_long = 27;
const LINK_DETACH: libc::c_long = 34;

#[repr(C)]
struct ObjectGet {
    pathname: u64,
    bpf_fd: u32,
    file_flags: u32,
}

#[repr(C)]
struct LinkDetach {
    link_fd: u32,
}

#[repr(C)]
struct Element {
    map_fd: u32,
    _pad: u32,
    key: u64,
    value: u64,
    flags: u64,
}

#[repr(C)]
#[derive(Default)]
struct Batch {
    from: u64,
    next: u64,
    keys: u64,
    values: u64,
    count: u32,
    map_fd: u32,
    element_flags: u64,
    flags: u64,
}

fn bpf<T>(command: libc::c_long, attributes: &mut T) -> io::Result<libc::c_long> {
    let size = libc::c_uint::try_from(std::mem::size_of::<T>())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: attributes is one repr(C) value of the layout the command reads, living across the call.
    let answer =
        unsafe { libc::syscall(libc::SYS_bpf, command, std::ptr::from_mut(attributes), size) };
    if answer < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(answer)
}

/// What is pinned at `pin`; none when nothing is.
fn pinned(pin: &Path) -> io::Result<Option<OwnedFd>> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
    let name = CString::new(pin.as_os_str().as_encoded_bytes()).map_err(|_| invalid())?;
    let mut get = ObjectGet {
        pathname: u64::try_from(name.as_ptr().addr()).map_err(|_| invalid())?,
        bpf_fd: 0,
        file_flags: 0,
    };
    let fd = match bpf(OBJECT_GET, &mut get) {
        Ok(fd) => fd,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let fd = i32::try_from(fd).map_err(|_| invalid())?;
    // SAFETY: BPF_OBJ_GET returned a new descriptor that nothing else owns.
    Ok(Some(unsafe { OwnedFd::from_raw_fd(fd) }))
}

/// How many entries of a map one call reads or writes.
const AT_ONCE: usize = 4096;

/// A pinned hash map, read and written many entries at a time: a machine is
/// held still while its connections are looked through, and one call for each
/// of tens of thousands would take most of that time.
#[derive(Debug)]
pub(crate) struct Entries<K, V> {
    map: OwnedFd,
    of: PhantomData<(K, V)>,
}

impl<K: Pod, V: Pod> Entries<K, V> {
    /// The map pinned at `pin`, whose keys are `K` and values `V`.
    pub(crate) fn open(pin: &Path) -> io::Result<Self> {
        let map = pinned(pin)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        Ok(Self {
            map,
            of: PhantomData,
        })
    }

    fn batch(&self, keys: *const K, values: *const V, count: usize) -> io::Result<Batch> {
        let wide = |at: usize| {
            u64::try_from(at).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
        };
        Ok(Batch {
            keys: wide(keys.addr())?,
            values: wide(values.addr())?,
            count: u32::try_from(count)
                .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?,
            map_fd: self.map.as_raw_fd().cast_unsigned(),
            ..Batch::default()
        })
    }

    pub(crate) fn get(&self, key: &K) -> io::Result<Option<V>> {
        let mut value = std::mem::MaybeUninit::<V>::uninit();
        let mut element = Element {
            map_fd: self.map.as_raw_fd().cast_unsigned(),
            _pad: 0,
            key: std::ptr::from_ref(key).addr() as u64,
            value: value.as_mut_ptr().addr() as u64,
            flags: 0,
        };
        match bpf(LOOKUP, &mut element) {
            // SAFETY: the kernel wrote the whole value, which is plain data.
            Ok(_) => Ok(Some(unsafe { value.assume_init() })),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn every(&self) -> io::Result<Vec<(K, V)>> {
        let mut found = Vec::new();
        let mut keys = Vec::<K>::with_capacity(AT_ONCE);
        let mut values = Vec::<V>::with_capacity(AT_ONCE);
        // The kernel's own mark of how far it got.
        let (mut from, mut next) = ([0u64; 2], [0u64; 2]);
        let mut begun = false;
        loop {
            let mut batch = self.batch(keys.as_ptr(), values.as_ptr(), AT_ONCE)?;
            if begun {
                batch.from = from.as_ptr().addr() as u64;
            }
            batch.next = next.as_mut_ptr().addr() as u64;
            let last = match bpf(LOOKUP_BATCH, &mut batch) {
                Ok(_) => false,
                Err(error) if error.raw_os_error() == Some(libc::ENOENT) => true,
                Err(error) => return Err(error),
            };
            let read = usize::try_from(batch.count).unwrap_or(0).min(AT_ONCE);
            // SAFETY: the kernel wrote the first `read` keys and values, of the map's own sizes, which are plain data; both have that capacity.
            unsafe {
                keys.set_len(read);
                values.set_len(read);
            }
            found.extend(keys.iter().copied().zip(values.iter().copied()));
            if last {
                return Ok(found);
            }
            (from, begun) = (next, true);
        }
    }

    pub(crate) fn put(&self, entries: &[(K, V)]) -> io::Result<()> {
        for some in entries.chunks(AT_ONCE) {
            let (keys, values): (Vec<K>, Vec<V>) = some.iter().copied().unzip();
            let mut batch = self.batch(keys.as_ptr(), values.as_ptr(), some.len())?;
            bpf(UPDATE_BATCH, &mut batch)?;
        }
        Ok(())
    }

    /// Forgets `keys`, those already gone among them.
    pub(crate) fn forget(&self, keys: &[K]) -> io::Result<()> {
        let mut left = keys;
        while !left.is_empty() {
            let most = left.len().min(AT_ONCE);
            let mut batch = self.batch(left.as_ptr(), std::ptr::null(), most)?;
            let done = match bpf(DELETE_BATCH, &mut batch) {
                Ok(_) => most,
                // It stops at one that is not there.
                Err(error) if error.raw_os_error() == Some(libc::ENOENT) => {
                    usize::try_from(batch.count).unwrap_or(0) + 1
                }
                Err(error) => return Err(error),
            };
            left = &left[done.min(left.len())..];
        }
        Ok(())
    }
}

/// Detaches and unpins the link pinned at `pin`: whether there was one.
pub(crate) fn detach(pin: &Path) -> Result<bool, Error> {
    let failed = |action| {
        move |source| Error::File {
            action,
            path: pin.to_owned(),
            source,
        }
    };
    let Some(link) = pinned(pin).map_err(failed("opening"))? else {
        return Ok(false);
    };
    let mut detach = LinkDetach {
        link_fd: link.as_raw_fd().cast_unsigned(),
    };
    match bpf(LINK_DETACH, &mut detach) {
        Ok(_) => {}
        Err(error) if error.raw_os_error() == Some(libc::ENOLINK) => {}
        Err(error) => return Err(failed("detaching the link at")(error)),
    }
    std::fs::remove_file(pin).map_err(failed("removing"))?;
    Ok(true)
}
