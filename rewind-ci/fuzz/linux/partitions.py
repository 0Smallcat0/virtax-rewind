"""partitions.py DIRECTORY: one valid disk for each kind of partition table that
Linux reads, written here for no one tool knows them all. A disk has 4,096
sectors and is the 128 of its image again and again (FUZZ_PARTITIONS in fuzz.c),
so that what a format keeps at the end of a disk is there as well."""
import os
import struct
import sys
import uuid
import zlib

SECTOR, SECTORS, DISK = 512, 128, 4096


class Disk:
    def __init__(self):
        self.image = bytearray(SECTOR * SECTORS)

    def put(self, sector, contents, at=0):
        at += sector % SECTORS * SECTOR
        assert at + len(contents) <= len(self.image) and not any(self.image[at : at + len(contents)]), sector
        self.image[at : at + len(contents)] = contents

    def write(self, name):
        with open(os.path.join(sys.argv[1], name), "wb") as file:
            file.write(self.image)


def mbr(disk, parts, sector=0):
    for slot, (kind, start, size) in enumerate(parts):
        disk.put(sector, struct.pack("<B3xB3xII", 0, kind, start, size), 0x1BE + 16 * slot)
    disk.put(sector, b"\x55\xaa", 510)


def dos():
    disk = Disk()
    disk.put(0, struct.pack("<I", 0x12345678), 0x1B8)
    mbr(disk, [(0x83, 64, 100), (0xFD, 200, 100), (0x05, 1025, 1000), (0x82, 3000, 100)])
    mbr(disk, [(0x83, 1, 50), (0x05, 100, 200)], 1025)
    mbr(disk, [(0x07, 2, 50), (0x05, 401, 200)], 1125)
    mbr(disk, [(0x8E, 3, 50)], 1426)
    return disk


def bsd_label(parts):
    head = struct.pack("<IHH16s16s6I", 0x82564557, 4, 0, b"disk", b"fuzz", 512, 32, 4, 32, 128, DISK)
    head += struct.pack("<HHI4H3I5I5I", 0, 0, 0, 3600, 1, 0, 0, 0, 0, 0, *[0] * 10)
    head += struct.pack("<IHHII", 0x82564557, 0, len(parts), 8192, 8192)
    return head + b"".join(struct.pack("<IIIBBH", size, start, 1024, kind, 8, 16) for start, size, kind in parts)


def slices():
    disk = Disk()
    mbr(disk, [(0xA5, 1024, 512), (0xA6, 1540, 512), (0xA9, 2060, 512), (0x81, 2600, 512)])
    disk.put(1025, bsd_label([(0, 100, 7), (100, 100, 1), (0, 512, 0), (200, 100, 7)]))
    disk.put(1541, bsd_label([(1540 + 20 * one, 20, 7) for one in range(16)]))
    disk.put(2061, bsd_label([(2060, 100, 7), (2160, 100, 1), (2060, 512, 0)]))
    mbr(disk, [(0x81, 2601, 100), (0x81, 2701, 100), (0, 0, 0), (0x81, 2801, 100)], 2600)
    return disk


def unix():
    disk = Disk()
    mbr(disk, [(0x82, 1024, 512), (0x63, 1540, 512), (0xBF, 2070, 512)])
    for start in (1024, 2070):
        label = struct.pack("<3III8sHH40x", 0, 0, 0, 0x600DDEEE, 1, b"fuzz", 512, 8)
        label += b"".join(struct.pack("<HHII", one + 1, 0, 20 * one, 20) for one in range(8)) + bytes(8 * 12)
        disk.put(start + 1, label)
    label = struct.pack("<3I12s5I48x", 0, 0xCA5E600D, 1, b"serial", 4, 4, 32, 512, 1540) + struct.pack("<8I32x", *[0] * 8)
    label += struct.pack("<II8sHH40x", 0x600DDEEE, 1, b"fuzz", 16, 0)
    label += b"".join(struct.pack("<HHII", one + 1, 0x200, 1540 + 20 * one, 20) for one in range(16))
    disk.put(1540 + 29, label)
    return disk


def gpt():
    disk = Disk()
    mbr(disk, [(0xEE, 1, DISK - 1)])
    kinds = ["a19d880f-05fc-4d3b-a006-743f0f84911e", "0fc63daf-8483-4772-8e79-3d69d8477de4"]
    entries = b""
    for slot in range(6):
        entries += uuid.UUID(kinds[slot > 0]).bytes_le + uuid.UUID(int=slot + 1).bytes_le
        entries += struct.pack("<QQQ", 100 + 200 * slot, 299 + 200 * slot, 0) + f"part {slot}".encode("utf-16le").ljust(72, b"\0")
    entries = entries.ljust(128 * 128, b"\0")
    for here, there, table in ((1, DISK - 1, 2), (DISK - 1, 1, DISK - 33)):
        def head(crc):
            return struct.pack("<8sIIIIQQQQ16sQIII", b"EFI PART", 0x10000, 92, crc, 0, here, there, 34, DISK - 34,
                               uuid.UUID(int=99).bytes_le, table, 128, 128, zlib.crc32(entries))
        disk.put(here, head(zlib.crc32(head(0))))
        disk.put(table, entries)
    return disk


def mac():
    disk = Disk()
    disk.put(0, struct.pack(">HHI", 0x4552, 512, DISK))
    kinds = [b"Apple_partition_map", b"Apple_HFS", b"Linux_RAID", b"Apple_UNIX_SVR2", b"Apple_Free"]
    for slot, kind in enumerate(kinds):
        disk.put(1 + slot, struct.pack(">HHIII32s32s10I16s", 0x504D, 0, len(kinds), 1 + 300 * slot, 300, b"root", kind,
                                       0, 300, 0x33, *[0] * 7, b"powerpc"))
    return disk


def summed(contents, at, size):
    """The words of that size add up to nothing, with the one AT."""
    words = struct.unpack(f">{len(contents) // size}{'IH'[size == 2]}", contents)
    if size == 2:
        total = 0
        for word in words:
            total ^= word
        word = struct.pack(">H", total)
    else:
        word = struct.pack(">I", -sum(words) & 0xFFFFFFFF)
    return contents[:at] + word + contents[at + size :]


def sun():
    disk = Disk()
    label = b"fuzz cyl 30 alt 2 hd 4 sec 32".ljust(128, b"\0") + struct.pack(">I8sH", 1, b"fuzz", 8)
    label += b"".join(struct.pack(">HH", kind, 0) for kind in (0x83, 0xFD, 5, 0x82, 0, 0x83, 0, 0))
    label += struct.pack(">H3II40x32x", 0, 0, 0, 0, 0x600DDEEE) + struct.pack(">II148x", 0, 0)
    label += struct.pack(">12H", 5400, 32, 0, 0, 0, 1, 30, 2, 4, 32, 0, 0)
    label += b"".join(struct.pack(">II", start, size) for start, size in
                      [(0, 512), (4, 512), (0, 4096), (8, 512), (0, 0), (12, 512), (0, 0), (0, 0)])
    label += struct.pack(">HH", 0xDABE, 0)
    assert len(label) == 512
    disk.put(0, summed(label, 510, 2))
    return disk


def sgi():
    disk = Disk()
    label = struct.pack(">IHH16s48x", 0x0BE5A941, 0, 1, b"/unix")
    label += b"".join(struct.pack(">8sII", name, 2 + one, 512) for one, name in enumerate([b"sgilabel", b"sash"])).ljust(240, b"\0")
    label += b"".join(struct.pack(">III", size, start, kind) for size, start, kind in
                      [(500, 100, 10), (500, 700, 0xFD), (500, 1300, 0x83)]).ljust(192, b"\0")
    disk.put(0, summed(label + bytes(8), 504, 4))
    return disk


def osf():
    disk = Disk()
    disk.put(0, bsd_label([(16 + 200 * one, 200, 8) for one in range(8)]), 64)
    return disk


def ultrix():
    disk = Disk()
    label = struct.pack("<II", 0x032957, 1) + b"".join(struct.pack("<II", 200, 16 + 200 * one) for one in range(8))
    disk.put(31, label, 512 - len(label))
    return disk


def amiga():
    disk = Disk()
    block = struct.pack(">4s9I24x", b"RDSK", 64, 0, 7, 512, 0x17, 0xFFFFFFFF, 3, 0xFFFFFFFF, 0xFFFFFFFF)
    block += struct.pack(">5I12x3I20x", 32, 32, 4, 1, 32, 32, 32, 3) + struct.pack(">7I4x", 0, 127, 1, 31, 128, 0, 5)
    block += struct.pack(">8s16s4s8s16s4s40x", b"FUZZ", b"DISK", b"1", b"", b"", b"")
    disk.put(1, summed(block, 8, 4))
    for one in range(3):
        block = struct.pack(">4s5I8xI", b"PART", 64, 0, 7, 0xFFFFFFFF if one == 2 else 4 + one, one == 0, 0)
        block += (b"\3DH%d" % one).ljust(32, b"\0") + bytes(60)
        block += struct.pack(">17I60x", 16, 128, 0, 4, 1, 32, 2, 0, 0, 1 + 8 * one, 8 + 8 * one, 30, 0, 0x7FFFFFFF, 0x7FFFFFFE, 0, 0x444F5301)
        assert len(block) == 256
        disk.put(3 + one, summed(block, 8, 4))
    return disk


def atari_part(kind, start, size, flags=1):
    return struct.pack(">B3sII", flags, kind, start, size)


def atari():
    disk = Disk()
    disk.put(0, struct.pack(">I", DISK) + atari_part(b"GEM", 2, 500) + atari_part(b"XGM", 1030, 2000) +
             atari_part(b"LNX", 3100, 500), 0x1C2)
    disk.put(1030, atari_part(b"BGM", 1, 500) + atari_part(b"XGM", 520, 500), 0x1C6)
    disk.put(1550, atari_part(b"RAW", 1, 400), 0x1C6)
    return disk


def atari_icd():
    disk = Disk()
    disk.put(0, b"".join(atari_part(kind, 2000 + 200 * one, 200) for one, kind in enumerate([b"GEM", b"BGM", b"LNX", b"SWP", b"RAW"])), 0x156)
    disk.put(0, struct.pack(">I", DISK) + atari_part(b"GEM", 2, 500) + atari_part(b"BGM", 600, 500), 0x1C2)
    return disk


def karma():
    disk = Disk()
    disk.put(0, b"".join(struct.pack("<IB3xII", 0, 0x4D, start, 1000) for start in (100, 1200)), 270)
    disk.put(0, struct.pack("<H", 0xAB56), 510)
    return disk


def sysv68():
    disk = Disk()
    disk.put(0, b"MOTOROLA", 248)
    disk.put(0, struct.pack(">IH", 1, 6), 256 + 128)
    disk.put(1, b"".join(struct.pack(">II", 400, 10 + 400 * one) for one in range(5)) + struct.pack(">II", DISK, 0))
    return disk


def aix():
    disk = Disk()
    disk.put(0, bytes.fromhex("c9c2d4c1"))
    area, length = 8, 114
    disk.put(7, struct.pack(">4s16xIIII10xH12xH", b"_LVM", 2 * length, length, area, area + length, 17, 1))
    disk.put(area, struct.pack(">II16x6H", 1, 0, 3, 256, 17, 1, 2, length))
    pieces = [2, 3, 1]
    disk.put(area + 1, b"".join(struct.pack(">8H16x", 1, 0, 0, 100, 0, 1, 0, count) for count in pieces))
    physical = [(one + 1, piece + 1) for one, count in enumerate(pieces) for piece in range(count)]
    disk.put(area + 17, struct.pack(">16xH2xI8x", len(physical), 200) +
             b"".join(struct.pack(">HHHH24x", *part[:1], 0, 0, part[1]) for part in physical))
    disk.put(area + length - 33, b"".join(name.ljust(64, b"\0") for name in (b"hd5", b"hd4", b"lv00")))
    return disk


def ldm(vista):
    """A dynamic disk of Windows: its database is the last MiB of the disk."""
    disk = Disk()
    base, identity = 16 + 15 * SECTORS, uuid.UUID(int=0x0123456789ABCDEF0123456789ABCDEF)
    mbr(disk, [(0x42, 63, base - 63)])
    head = bytearray(512)
    struct.pack_into(">8s4xHH", head, 0, b"PRIVHEAD", 2, 12 if vista else 11)
    head[0x30 : 0x30 + 36] = str(identity).encode()
    struct.pack_into(">4Q", head, 0x11B, 63, base - 63, base, 2048)
    for sector in (6, base + 1856, base + 2047):
        disk.put(sector, head)
    table = bytearray(512)
    table[0:8] = b"TOCBLOCK"
    struct.pack_into(">10sQQ", table, 0x24, b"config", 17, 1481)
    struct.pack_into(">10sQQ", table, 0x46, b"log", 1498, 224)
    for sector in (1, 2, 2045, 2046):
        disk.put(base + sector, table)

    def text(what):
        return bytes([len(what)]) + what

    def small(what, size=1):
        return text(what.to_bytes(size, "big"))

    def disk_block(one, name, there):
        if vista:
            return 0x44, 0, small(one) + text(name) + there.bytes + bytes(29)
        return 0x34, 0, small(one) + text(name) + text(str(there).encode()) + text(b"\0") + bytes(12)

    def part(one, name, start, size, on, index):
        return 0x33, 8, small(one) + text(name) + bytes(12) + struct.pack(">QQ", start, 0) + small(size, 2) + small(5) + small(on) + text(bytes([index]))

    group = (0x45, 8, small(1) + text(b"FuzzDg0") + bytes(44) + small(1) + small(2)) if vista else \
        (0x35, 8, small(1) + text(b"FuzzDg0") + text(str(uuid.UUID(int=7)).encode()) + bytes(12) + small(1) + small(2))
    blocks = [
        group,
        disk_block(2, b"Disk1", identity),
        disk_block(3, b"Disk2", uuid.UUID(int=8)),
        (0x51, 0x8A, small(4) + text(b"Volume1") + text(b"gen") + text(b"") + b"ACTIVE".ljust(14, b"\0") + bytes(7) + small(1) + bytes(16) +
         small(800, 2) + bytes(4) + b"\7" + uuid.UUID(int=9).bytes + small(1) + small(800, 2) + text(b"E:")),
        (0x32, 0x10, small(5) + text(b"Volume1-01") + text(b"ACTIVE") + b"\1" + bytes(4) + small(2) + bytes(16) + small(4) + b"\0" + small(128) + small(2)),
        part(6, b"Disk1-01", 0, 400, 2, 1),
        part(7, b"Disk1-02", 900, 400, 2, 2),
        part(8, b"Disk2-01", 0, 400, 3, 1),
        part(9, b"Disk1-03", 500, 100, 2, 3),
    ]
    records, size = [], 128
    for group, (kind, flags, what) in enumerate(blocks, 1):
        whole = struct.pack(">HBBI", 0, flags, kind, len(what)) + what
        if kind == 0x35:
            # Longer than one record holds, or said to be.
            whole = whole.ljust(2 * (size - 16), b"\0")
        count = -(-len(whole) // (size - 16))
        for one in range(count):
            records.append(struct.pack(">4sIIHH", b"VBLK", 4 + len(records), group, one, count) +
                           whole[one * (size - 16) : (one + 1) * (size - 16)].ljust(size - 16, b"\0"))
    while len(records) % 4:
        records.append(struct.pack(">4sIIHH", b"VBLK", 4 + len(records), 0, 0, 0).ljust(size, b"\0"))
    disk.put(base + 17, struct.pack(">4sIIIHHH", b"VMDB", 4 + len(records), size, 512, 1, 4, 10))
    disk.put(base + 18, b"".join(records))
    return disk


def boot_block(kind, cylinders):
    """The block at 0xc00 of a disk of Acorn, with a second part after it."""
    block = bytearray(512)
    struct.pack_into("<8BBBHII", block, 0x1C0, 9, 32, 4, 0, 15, 7, 0, 0, 0, 1, 0, 0x203, 1024 * 512)
    block[0x1FC : 0x1FF] = struct.pack("<BH", kind, cylinders)
    total = 0
    for byte in reversed(block[:511]):
        total = (total & 0xFF) + (total >> 8) + byte
    block[511] = total & 0xFF
    return bytes(block)


def acorn_linux():
    disk = Disk()
    disk.put(6, boot_block(9, 8))
    disk.put(1024, struct.pack("<6I", 0xDEAFA1DE, 2, 1000, 0xDEAFAB1E, 1002, 500))
    return disk


def acorn_riscix():
    disk = Disk()
    disk.put(6, boot_block(2, 8))
    disk.put(1024, struct.pack("<II", 0x4A657320, 0) +
             b"".join(struct.pack("<III16s", 1030 + 200 * one, 200, 1, b"part%d" % one) for one in range(6)))
    return disk


def acorn_ics():
    disk = Disk()
    parts = struct.pack("<IiIiIi", 1, 1000, 1030, -1000, 2100, -500)
    disk.put(0, parts)
    disk.put(0, struct.pack("<I", 0x50617274 + sum(parts)), 508)
    disk.put(1030, b"LinuxPart")
    return disk


def acorn_powertec():
    disk = Disk()
    parts = b"".join(struct.pack("<5I8s", 0, 0, 1 + 300 * one, 300, 0, b"ADFS") for one in range(5))
    disk.put(0, parts)
    disk.put(0, bytes([0x2A + sum(parts) & 0xFF]), 511)
    return disk


def acorn_eesox():
    disk = Disk()
    parts = b"".join(struct.pack("<6s10sI12x", b"Eesox", b"part%d" % one, 8 + 500 * one) for one in range(4)).ljust(256, b"\0")
    disk.put(7, bytes(byte ^ b"Neil Critchell  "[at & 15] for at, byte in enumerate(parts)))
    return disk


kinds = [dos, slices, unix, gpt, mac, sun, sgi, osf, ultrix, amiga, atari, atari_icd, karma, sysv68, aix,
         acorn_linux, acorn_riscix, acorn_ics, acorn_powertec, acorn_eesox]
for kind in kinds:
    kind().write(kind.__name__)
ldm(False).write("ldm")
ldm(True).write("ldm_vista")
