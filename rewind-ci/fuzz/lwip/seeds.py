"""Writes the inputs the lwIP campaigns begin with, and the words they mix in.

seeds.py DIRECTORY SAMPLES makes in it
  seeds/   whole conversations, each from its first frame, and the frames of
           SAMPLES, the inputs lwIP has for its own fuzzer
  before/  the frames that open a connection to the web server
  after/   what can follow on that connection, without the frames before it
  words    one word on a line, in hexadecimal
"""

import struct
import sys
from ipaddress import ip_address
from pathlib import Path

DEVICE, PEER = bytes.fromhex("0023c1ded00d"), bytes.fromhex("280000222b38")
DEVICE4, PEER4 = ip_address("172.30.115.84").packed, ip_address("172.30.115.37").packed
GATEWAY4 = ip_address("172.30.115.1").packed
DEVICE6, PEER6 = ip_address("fe80::223:c1ff:fede:d00d").packed, ip_address("fe80::1").packed
ALL = b"\xff" * 6
SECOND = bytes.fromhex("0023c1ded00e")
# lwipopts.h makes the device's first sequence number known.
ISN = 0x1000


def frame(data, wait=0, network=0):
    return struct.pack("<H", len(data) | wait << 11 | network << 15) + data


def ethernet(kind, data, to=DEVICE):
    return to + PEER + struct.pack(">H", kind) + data


def ipv4(protocol, data, to=DEVICE4, source=PEER4, part=0, hardware=DEVICE):
    head = struct.pack(">BBHHHBBH", 0x45, 0, 20 + len(data), 7, part, 64, protocol, 0)
    return ethernet(0x0800, head + source + to + data, hardware)


def ipv6(following, data, to=DEVICE6, hops=255, hardware=DEVICE):
    return ethernet(0x86DD, struct.pack(">IHBB", 6 << 28, len(data), following, hops) + PEER6 + to + data, hardware)


def udp(source, to, data):
    return struct.pack(">HHHH", source, to, 8 + len(data), 0) + data


def tcp(to, sequence, acknowledged, flags, data=b"", options=b"", source=40000):
    size = (20 + len(options)) // 4
    return struct.pack(">HHIIBBHHH", source, to, sequence, acknowledged, size << 4, flags, 8192, 0, 0) + options + data


def ber(tag, data):
    assert len(data) < 128
    return bytes([tag, len(data)]) + data


def snmp(kind, community, names, first=0, second=0, value=b"\x05\x00", version=1):
    items = b"".join(ber(0x30, ber(6, name) + value) for name in names)
    request = ber(2, b"\x07") + ber(2, bytes([first])) + ber(2, bytes([second])) + ber(0x30, items)
    return ber(0x30, ber(2, bytes([version])) + ber(4, community) + ber(kind, request))


def labels(name):
    return b"".join(bytes([len(part)]) + part for part in name.encode().split(b".")) + b"\0"


def question(name, kind, flags=0, number=0):
    return struct.pack(">HHHHHH", number, flags, 1, 0, 0, 0) + labels(name) + struct.pack(">HH", kind, 1)


def answer(name, kind, data, number, asked=b""):
    head = struct.pack(">HHHHHH", number, 0x8180, 1 if asked else 0, 1, 0, 0) + asked
    return head + (b"\xc0\x0c" if asked else labels(name)) + struct.pack(">HHIH", kind, 1, 120, len(data)) + data


def dhcp(kind, options=b""):
    head = struct.pack(">BBBBIHH", 2, 1, 6, 0, 0xABCD0001, 0, 0x8000)
    head += bytes(4) + ip_address("10.0.0.9").packed + ip_address("10.0.0.1").packed + bytes(4)
    head += SECOND + bytes(10) + bytes(192) + bytes.fromhex("63825363")
    options = bytes([53, 1, kind]) + bytes([54, 4, 10, 0, 0, 1, 51, 4, 0, 0, 14, 16, 1, 4, 255, 255, 255, 0]) + options
    data = udp(67, 68, head + options + b"\xff")
    return frame(ipv4(17, data, b"\xff" * 4, ip_address("10.0.0.1").packed, hardware=ALL), network=1)


def opened(port, options=b""):
    return frame(ipv4(6, tcp(port, 1, 0, 2, options=options))) + frame(ipv4(6, tcp(port, 2, ISN + 1, 16)))


def says(port, data, sequence=2, flags=24):
    return frame(ipv4(6, tcp(port, sequence, ISN + 1, flags, data)))


def web(text):
    """A request, an acknowledgement of a part of the answer, time, the end."""
    data = text.replace("\n", "\r\n").encode()
    after = 2 + len(data)
    return (
        says(80, data)
        + frame(ipv4(6, tcp(80, after, ISN + 200, 16)), 3)
        + frame(ipv4(6, tcp(80, after, ISN + 1000, 17)), 5)
    )


get = web("GET /index.html HTTP/1.1\nHost: a\nConnection: keep-alive\n\n")
tagged = web("GET /tags.shtml HTTP/1.0\n\n")
script = web("GET /script?page=tags&b=2 HTTP/1.1\n\n")
form = web("POST /form HTTP/1.1\nContent-Length: 12\n\nname=a&b=cde")
half = says(80, b"GET /", 2) + says(80, b"HTTP/1.0\r\n\r\n", 13) + says(80, b"img/sics", 7) + says(80, b".gif ", 15)
upload = b"POST /form HTTP/1.1\r\nContent-Length: 2400\r\n\r\n" + b"name=a&b=cdefghi&" * 141 + b"end"
upload = b"".join(says(80, upload[at : at + 500], 2 + at) for at in range(0, len(upload), 500))
after = {"upload": upload, "get": get, "tagged": tagged, "script": script, "form": form, "half": half}

options = bytes([2, 4, 5, 0xB4, 4, 2, 8, 10, 0, 0, 0, 1, 0, 0, 0, 0, 1, 3, 3, 2])
begun = opened(80, options)

MIB = bytes([0x2B, 6, 1, 2, 1])
advertised = (
    bytes([134, 0, 0, 0, 64, 0xC0, 7, 8]) + bytes(8) + bytes([1, 1]) + PEER + bytes([5, 1, 0, 0, 0, 0, 5, 0xDC])
    + bytes([3, 4, 64, 0xC0]) + b"\0\1\0\0" * 2 + bytes(4) + ip_address("2001:db8::").packed
    + bytes([25, 3, 0, 0, 0, 0, 1, 0]) + ip_address("2001:db8::53").packed
)
every6 = ip_address("ff02::1").packed
solicited = bytes([135, 0, 0, 0]) + bytes(4) + DEVICE6 + bytes([1, 1]) + PEER
multicast = ip_address("224.0.0.251").packed
echo = bytes([8, 0, 0, 0, 0, 1, 0, 1]) + b"ping" * 18
echo6 = bytes([128, 0, 0, 0, 0, 1, 0, 1]) + b"ping" * 18

# Single datagrams: each is a seed whole and in two fragments.
datagrams = {
    "ping": (1, echo, {}),
    "snmp-get": (17, udp(5000, 161, snmp(0xA0, b"public", [MIB + b"\1\1\0", MIB + b"\1\3\0"])), {}),
    "snmp-next": (17, udp(5000, 161, snmp(0xA1, b"public", [MIB + b"\6\x0d", MIB + b"\2\2\1"])), {}),
    "snmp-bulk": (17, udp(5000, 161, snmp(0xA5, b"public", [MIB + b"\1", MIB + b"\4"], 1, 5)), {}),
    "tftp": (17, udp(5000, 69, b"\0\1file\0octet\0"), {}),
    "netbios": (17, udp(137, 137, struct.pack(">HHHHHH", 1, 0x0110, 1, 0, 0, 0)
        + b"\x20" + b"".join(bytes([65 + (c >> 4), 65 + (c & 15)]) for c in b"DEVICE         \0") + b"\0" + b"\0\x20\0\1"), {}),
    "mdns-host": (17, udp(5353, 5353, question("device.local", 255)), {"to": multicast}),
    "mdns-service": (17, udp(5353, 5353, question("_http._tcp.local", 12)), {"to": multicast}),
    "mdns-answer": (17, udp(5353, 5353, answer("_ipp._tcp.local", 12, labels("p._ipp._tcp.local"), 0)), {"to": multicast}),
    "dns": (17, udp(53, 0xC001, answer("", 1, bytes([1, 2, 3, 4]), 1, question("a.example", 1)[12:])), {"source": GATEWAY4}),
}  # fmt: skip


def fragments(protocol, data, **where):
    half = max(len(data) // 16 * 8, 16)
    first = frame(ipv4(protocol, data[:half], part=0x2000, **where))
    return first + frame(ipv4(protocol, data[half:], part=half // 8, **where), 4)


seeds = {
    "arp": frame(ethernet(0x0806, struct.pack(">HHBBH", 1, 0x800, 6, 4, 1) + PEER + PEER4 + bytes(6) + DEVICE4)),
    "igmp": frame(ipv4(2, bytes([0x11, 20, 0, 0]) + bytes(4), ip_address("224.0.0.1").packed)),
    "ping6": frame(ipv6(58, bytes([128, 0, 0, 0, 0, 1, 0, 1]) + b"ping")),
    "neighbour": frame(ipv6(58, solicited)),
    "router": frame(ipv6(58, advertised, every6)) + frame(ipv6(58, advertised, every6), 4, 1),
    "parts6": frame(ipv6(44, bytes([58, 0, 0, 1, 0, 0, 0, 7]) + echo6[:40]))
    + frame(ipv6(44, bytes([58, 0, 0, 40, 0, 0, 0, 7]) + echo6[40:]), 1),
    "listener": frame(ipv6(0, bytes([58, 0, 5, 2, 0, 0, 1, 0]) + bytes([130, 0, 0, 0, 3, 0xE8, 0, 0]) + bytes(16), every6, 1)),
    "snmp-set": frame(ipv4(17, udp(5000, 161, snmp(0xA3, b"private", [MIB + b"\1\4\0"], value=b"\4\3abc")))),
    "tftp-read": frame(ipv4(17, udp(5000, 69, b"\0\1file\0octet\0")))
    + frame(ipv4(17, udp(5000, 69, b"\0\4\0\1"))) + frame(ipv4(17, udp(5000, 69, b"\0\4\0\2")), 4),
    "tftp-write": frame(ipv4(17, udp(5000, 69, b"\0\2file\0octet\0")))
    + frame(ipv4(17, udp(5000, 69, b"\0\3\0\1" + b"y" * 512))) + frame(ipv4(17, udp(5000, 69, b"\0\3\0\2end"))),
    "dhcp": dhcp(2) + dhcp(5, bytes([3, 4, 10, 0, 0, 1, 6, 4, 10, 0, 0, 1])),
    "fetch": frame(ipv4(6, tcp(0xC001, 1, ISN + 1, 18, source=80)))
    + frame(ipv4(6, tcp(0xC001, 2, ISN + 40, 25, b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello", source=80))),
    "iperf": opened(5001) + says(5001, struct.pack(">IIIIII", 0, 1, 5001, 0, 0, 0xFFFFFF9C) + b"0123456789" * 6),
}
seeds.update({name: frame(ipv4(kind, data, **where), 0) + frame(b"", 5) for name, (kind, data, where) in datagrams.items()})
seeds.update({name + "-parts": fragments(kind, data, **where) for name, (kind, data, where) in datagrams.items()})
seeds.update({"web-" + name: begun + data for name, data in after.items()})
for sample in sorted(Path(sys.argv[2]).glob("*/*.bin")):
    seeds["lwip-" + sample.stem] = frame(sample.read_bytes())

words = [
    b"GET ", b"POST ", b" HTTP/1.1\r\n", b" HTTP/1.0\r\n", b"\r\n\r\n", b"Content-Length: ", b"/index.html", b"/tags.shtml",
    b"/script?", b"/form", b"page=tags", b"/img/sics.gif", b"Connection: keep-alive", b"HTTP/1.1 200 ", b"&", b"=",
    b"public", b"private", MIB, MIB + b"\2\2\1", MIB + b"\6\x0d\1", MIB + b"\7\5\1", MIB + b"\4\x15\1",
    labels("local"), labels("device.local"), labels("_http._tcp.local"), labels("_ipp._tcp.local"),
    labels("_services._dns-sd._udp.local"), labels("a.example"), b"\xc0\x0c", labels("ip6.arpa"), labels("in-addr.arpa"),
    DEVICE4, PEER4, GATEWAY4, multicast, DEVICE6, PEER6, every6, DEVICE, PEER,
    struct.pack(">I", ISN + 1), struct.pack(">I", 0xABCD0001), struct.pack(">I", 0xABCD0002),
    b"\x08\x00\x45\x00", b"\x86\xdd\x60\x00", options, b"file\0octet\0",
]  # fmt: skip

out = Path(sys.argv[1])
steps = [begun[: 2 + struct.unpack("<H", begun[:2])[0]]]
steps.append(begun[len(steps[0]) :])
for name, files in {
    "seeds": seeds,
    "before": {str(i): step for i, step in enumerate(steps)},
    "after": after,
}.items():
    (out / name).mkdir(parents=True, exist_ok=True)
    for file, data in files.items():
        (out / name / file).write_bytes(data)
(out / "words").write_text("".join(word.hex() + "\n" for word in words))
print(f"{len(seeds)} seeds, {len(after)} for behind the handshake, {len(words)} words")
