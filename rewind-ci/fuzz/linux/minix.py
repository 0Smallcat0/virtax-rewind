"""minix.py IMAGE VERSION LENGTH: a valid file system of Minix, written here for
no tool takes the files with it. LENGTH is that of a name: 14 or 30 in versions
1 and 2, 60 in version 3."""
import struct
import sys

BLOCK, BLOCKS, INODES, NOW = 1024, 64, 64, 1700000000
path, version, length = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
magic = {(1, 14): 0x137F, (1, 30): 0x138F, (2, 14): 0x2468, (2, 30): 0x2478, (3, 60): 0x4D5A}[version, length]
number = "<H" if version == 1 else "<I"
in_block = BLOCK // struct.calcsize(number)
room = 32 if version == 1 else 64
first = 4 + INODES * room // BLOCK

image = bytearray(BLOCK * BLOCKS)
image[: first * BLOCK] = bytes(first * BLOCK)
zones, inodes = first, 0


def zone(contents):
    global zones
    image[zones * BLOCK : zones * BLOCK + len(contents)] = contents
    zones += 1
    return zones - 1


def pointers(numbers):
    return zone(b"".join(struct.pack(number, one) for one in numbers))


def inode(mode, contents=b"", links=1, device=None, at=None, size=None, holes=()):
    """Its zones are seven in the inode, then one of zones, then one of those."""
    global inodes
    if at is None:
        inodes += 1
        at = inodes
    pieces = range(0, len(contents), BLOCK)
    data = [0 if piece // BLOCK in holes else zone(contents[piece : piece + BLOCK]) for piece in pieces]
    places = data[:7] + [0] * (7 - len(data[:7]))
    rest = data[7:]
    places.append(pointers(rest[:in_block]) if rest else 0)
    rest = rest[in_block:]
    places.append(pointers([pointers(rest[one : one + in_block]) for one in range(0, len(rest), in_block)]) if rest else 0)
    if device is not None:
        places[0] = device
    size = len(contents) if size is None else size
    if version == 1:
        made = struct.pack("<HHIIBB9H", mode, 0, size, NOW, 0, links, *places)
    else:
        made = struct.pack("<HHHHIIII10I", mode, links, 0, 0, size, NOW, NOW, NOW, *places, 0)
    start = (first * BLOCK) - INODES * room + (at - 1) * room
    image[start : start + room] = made
    return at


def directory(names, at=None, above=1):
    global inodes
    if at is None:
        inodes += 1
        at = inodes
    head = "<I" if version == 3 else "<H"
    entries = [(".", at), ("..", above), *names]
    contents = b"".join(struct.pack(head, to) + name.encode().ljust(length, b"\0") for name, to in entries)
    return inode(0o040755, contents, links=2, at=at)


inodes = 1
small = inode(0o100644, b"a small file\n", links=2)
blocks = inode(0o100644, b"".join(b"%d\n" % line for line in range(1, 3000)), holes=(3, 9))
deeper = directory([("file", inode(0o100644, b"deeper\n"))])
inner = directory([("file", inode(0o100644, b"another\n")), ("deeper", deeper), ("again", small)])
names = [("small", small), ("blocks", blocks), ("directory", inner), ("link", inode(0o120777, b"directory/file")),
         ("pipe", inode(0o010600)), ("null", inode(0o020600, device=0x103))]
if version > 1:
    # Two blocks of blocks of numbers, of which only the last holds any.
    far = inode(0o100644, size=(7 + in_block + 3) * BLOCK)
    start = first * BLOCK - INODES * room + (far - 1) * room + 24
    struct.pack_into("<I", image, start + 8 * 4, pointers([pointers([0, 0, zone(b"far\n")])]))
    names.append(("far", far))
names += [(f"a-name-{one}", small) for one in range(100, 130)]
directory(names, at=1)
assert zones <= BLOCKS and inodes <= INODES

used = (1 << (inodes + 1)) - 1
image[2 * BLOCK : 3 * BLOCK] = (used | ((1 << BLOCK * 8) - (1 << (INODES + 1)))).to_bytes(BLOCK, "little")
used = (1 << (zones - first + 1)) - 1
image[3 * BLOCK : 4 * BLOCK] = (used | ((1 << BLOCK * 8) - (1 << (BLOCKS - first + 1)))).to_bytes(BLOCK, "little")
if version == 3:
    head = struct.pack("<IHHHHHHIIHHHB", INODES, 0, 1, 1, first, 0, 0, 0x7FFFFFFF, BLOCKS, magic, 0, BLOCK, 0)
else:
    most = (7 + 512 + 512 * 512) * BLOCK if version == 1 else 0x7FFFFFFF
    head = struct.pack("<HHHHHHIHHI", INODES, BLOCKS if version == 1 else 0, 1, 1, first, 0, most, magic, 1,
                       0 if version == 1 else BLOCKS)
image[BLOCK : BLOCK + len(head)] = head
with open(path, "wb") as file:
    file.write(image)
