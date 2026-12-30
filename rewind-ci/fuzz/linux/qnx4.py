"""qnx4.py IMAGE KIND: a valid file system of QNX4, written here for no tool
makes one any more. KIND is plain, or extents: a file and a directory in several
pieces, whose places are in blocks of their own."""
import struct
import sys

BLOCK, BLOCKS, NOW = 512, 64, 900000000
USED, LINK, INODE = 1, 8, 16
path, kind = sys.argv[1:]
image = bytearray(BLOCK * BLOCKS)
free = 2


def take(count):
    """The first of `count` blocks in a row; the first of the disk is number 1."""
    global free
    free += count
    assert free <= BLOCKS
    return free - count + 1


def write(block, contents):
    image[(block - 1) * BLOCK : (block - 1) * BLOCK + len(contents)] = contents


def entry(name, mode, size, extents, more=0, links=1):
    first = extents[0] if extents else (0, 0)
    made = struct.pack("<16sIIIIIIIIHHHHH4xBB", name, size, *first, more, NOW, NOW, NOW, NOW, max(len(extents), 1),
                       mode, 0, 0, links, 0, USED | (INODE if links > 1 else 0))
    assert len(made) == 64
    return made


def pointer(name, block, index):
    return struct.pack("<48sIB10xB", name, block, index, LINK)


def file(name, contents, mode=0o100644, pieces=1):
    """An entry of the file, whose contents lie in so many pieces."""
    blocks = -(-len(contents) // BLOCK)
    extents, at = [], 0
    for piece in range(pieces):
        size = blocks // pieces + (piece < blocks % pieces)
        start = take(size)
        write(start, contents[at : at + size * BLOCK])
        extents.append((start, size))
        at += size * BLOCK
        if pieces > 1:
            take(1)
    more = 0
    rest = extents[1:]
    # Three to a block here, so that there is more than one of them.
    chunks = [rest[at : at + 3] for at in range(0, len(rest), 3)]
    places = [take(1) for _ in chunks]
    for number, chunk in enumerate(chunks):
        after = places[number + 1] if number + 1 < len(places) else 0
        before = places[number - 1] if number else 0
        body = b"".join(struct.pack("<II", *one) for one in chunk).ljust(480, b"\0")
        write(places[number], struct.pack("<IIB3xI", after, before, len(chunk), sum(size for _, size in chunk)) + body
              + b"IamXblk\0" + struct.pack("<II", *extents[0]))
    if places:
        more = places[0]
    return entry(name, mode, len(contents), extents, more)


def directory(name, entries, **how):
    return file(name, b"".join(entries).ljust(-(-len(entries) // 8) * BLOCK, b"\0"), 0o040755, **how)


many = kind == "extents"
numbers = b"".join(b"%d\n" % line for line in range(1, 700))
# The long name's inode lies in a block of its own, as in /.inodes.
inodes = take(1)
write(inodes, entry(b"", 0o100644, 0, [], links=2) + file(b"", b"a long name\n"))
deeper = directory(b"deeper", [file(b"file", b"deeper\n")])
inner = [file(b"file", b"another\n"), deeper, pointer(b"a-name-of-more-than-sixteen-characters", inodes, 1)]
if many:
    inner += [file(b"name-%d" % one, b"") for one in range(100, 124)]
root = [
    file(b".bitmap", bytes(BLOCKS // 8)),
    file(b"small", b"a small file\n"),
    file(b"blocks", numbers, pieces=5 if many else 1),
    directory(b"directory", inner, pieces=3 if many else 1),
    file(b"link", b"directory/file", 0o120777),
    pointer(b"another-name-that-is-as-long-as-one-can-be-in-QNX", inodes, 1),
]
start = take(1)
write(start, b"".join(root))
write(2, entry(b"/", 0o040755, BLOCK, [(start, 1)]))
with open(path, "wb") as out:
    out.write(image)
