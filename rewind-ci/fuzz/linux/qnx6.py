"""qnx6.py IMAGE BLOCK ORDER BOOT: a valid file system of QNX6, written here for
no tool makes one. BLOCK is the size of a block, ORDER little or big, BOOT 1 for
the room of a boot block before the first superblock."""
import struct
import sys

NOW, AREA, NONE = 1400000000, 4096, 0xFFFFFFFF
path, size, order, boot = sys.argv[1], int(sys.argv[2]), sys.argv[3], int(sys.argv[4])
e = "<" if order == "little" else ">"
blocks, inodes, longs = [], [], []


def put(contents):
    blocks.append(contents.ljust(size, b"\0"))
    return len(blocks) - 1


def tree(contents):
    """Its 16 pointers and how many levels are below them."""
    at = [put(contents[one : one + size]) for one in range(0, len(contents), size)]
    levels = 0
    while len(at) > 16:
        many = size // 4
        rows = [at[one : one + many] for one in range(0, len(at), many)]
        at = [put(struct.pack(f"{e}{many}I", *row, *[NONE] * (many - len(row)))) for row in rows]
        levels += 1
    return at + [NONE] * (16 - len(at)), levels


def inode(mode, contents=b"", number=None):
    at, levels = tree(contents)
    made = struct.pack(e + "Q6IHH16IBB2x24x", len(contents), 0, 0, NOW, NOW, NOW, NOW, mode, 0, *at, levels, 1)
    assert len(made) == 128
    if number is None:
        inodes.append(made)
        return len(inodes)
    inodes[number - 1] = made
    return number


def checksum(name):
    crc = 0
    for byte in name:
        crc = ((crc >> 1) + byte) & 0xFFFFFFFF ^ (0x80000000 if crc & 1 else 0)
    return crc


def entry(name, number):
    if len(name) <= 27:
        return struct.pack(e + "IB27s", number, len(name), name)
    longs.append(struct.pack(e + "H", len(name)) + name)
    return struct.pack(e + "IB3xII16x", number, 0xFF, len(longs) - 1, checksum(name))


def directory(names, above, number):
    entries = [entry(b".", number), entry(b"..", above)] + [entry(*one) for one in names]
    return inode(0o040755, b"".join(entries), number)


def crc(contents):
    value = 0
    for byte in contents:
        value ^= byte << 24
        for _ in range(8):
            value = (value << 1 ^ (0x04C11DB7 if value & 0x80000000 else 0)) & 0xFFFFFFFF
    return value


inodes += [b""] * 3
small = inode(0o100644, b"a small file\n")
numbers = inode(0o100644, b"".join(b"%d\n" % line for line in range(1, 5000 if size < 4096 else 1500)))
deeper = directory([(b"file", inode(0o100644, b"deeper\n"))], 2, 3)
inner = [(b"file", inode(0o100644, b"another\n")), (b"deeper", deeper), (b"again", small)]
directory(inner + [(b"a-name-that-does-not-fit-into-an-entry-%d" % one, small) for one in range(100, 106)], 1, 2)
root = [(b"small", small), (b"blocks", numbers), (b"directory", 2), (b"link", inode(0o120777, b"directory/file")),
        (b"pipe", inode(0o010600)), (b"a-longer-name-" + b"n" * 200, small)]
directory(root + [(b"name-%d" % one, small) for one in range(100, 140)], 1, 1)


def node(contents):
    at, levels = tree(contents)
    return struct.pack(e + "Q16IBB6x", len(contents), *at, levels, 0)


table = b"".join(inodes)
nodes = [node(table), None, node(b"".join(one.ljust(size, b"\0") for one in longs)), node(b"")]
nodes[1] = node(b"\xff" * 16)


def superblock(serial):
    rest = struct.pack(e + "QIIIHH16sIIIIII", serial, NOW, NOW, 0, 3, 0, b"fuzz", size, len(inodes), 0, len(blocks), 0, 8)
    rest = (rest + b"".join(nodes)).ljust(504, b"\0")
    return (struct.pack(e + "II", 0x68191122, crc(rest)) + rest).ljust(AREA, b"\0")


# The one that was written last counts.
serials = (2, 1) if order == "little" else (1, 2)
image = bytes(8192 * boot) + superblock(serials[0]) + b"".join(blocks) + superblock(serials[1])
assert len(image) <= 65536
with open(path, "wb") as out:
    out.write(image)
