#!/usr/bin/env python3
"""TCP rewind proof driver: manages callers (senders, blocked readers,
opened-after-point, idle pools, Postgres v3 clients, and new connections)
across machine rewinds over either a public port or a private network.

Protocol on stdin/stdout (line-based JSON commands) so a shell harness can
coordinate captures and rewinds synchronously while sockets stay open."""

import errno
import json
import select
import socket
import struct
import sys
import threading
import time


def now_ms() -> float:
    return time.monotonic() * 1000.0


def open_tcp(host: str, port: int, timeout: float = 5.0) -> socket.socket:
    s = socket.create_connection((host, port), timeout=timeout)
    s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    return s


def read_line(s: socket.socket, timeout: float = 5.0) -> str:
    s.settimeout(timeout)
    buf = bytearray()
    while True:
        ch = s.recv(1)
        if not ch:
            raise ConnectionResetError(errno.ECONNRESET, "EOF")
        buf.extend(ch)
        if ch == b"\n":
            return buf.decode("utf-8", errors="replace").strip()


def http_ping(s: socket.socket, timeout: float = 5.0) -> str:
    s.settimeout(timeout)
    s.sendall(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: keep-alive\r\n\r\n")
    buf = bytearray()
    while b"\r\n\r\n" not in buf:
        chunk = s.recv(4096)
        if not chunk:
            raise ConnectionResetError(errno.ECONNRESET, "EOF")
        buf.extend(chunk)
    head, rest = bytes(buf).split(b"\r\n\r\n", 1)
    clen = 0
    for line in head.decode("ascii", errors="replace").split("\r\n"):
        if line.lower().startswith("content-length:"):
            clen = int(line.split(":", 1)[1].strip())
    while len(rest) < clen:
        chunk = s.recv(clen - len(rest))
        if not chunk:
            raise ConnectionResetError(errno.ECONNRESET, "EOF")
        rest += chunk
    return rest[:clen].decode("utf-8", errors="replace").strip()


# Minimal Postgres v3 wire protocol (trust auth)
def pg_connect(host: str, port: int, timeout: float = 5.0) -> socket.socket:
    s = open_tcp(host, port, timeout=timeout)
    body = struct.pack("!I", 196608) + b"user\x00postgres\x00database\x00postgres\x00\x00"
    s.sendall(struct.pack("!I", 4 + len(body)) + body)
    _pg_until_ready(s, timeout=timeout)
    return s


def _pg_recv_exact(s: socket.socket, n: int, timeout: float) -> bytes:
    s.settimeout(timeout)
    buf = bytearray()
    while len(buf) < n:
        chunk = s.recv(n - len(buf))
        if not chunk:
            raise ConnectionResetError(errno.ECONNRESET, "EOF")
        buf.extend(chunk)
    return bytes(buf)


def _pg_until_ready(s: socket.socket, timeout: float = 5.0) -> list[str]:
    rows: list[str] = []
    while True:
        hdr = _pg_recv_exact(s, 5, timeout)
        mtype = chr(hdr[0])
        mlen = struct.unpack("!I", hdr[1:5])[0]
        payload = _pg_recv_exact(s, mlen - 4, timeout) if mlen > 4 else b""
        if mtype == "D":
            ncols = struct.unpack("!H", payload[0:2])[0]
            pos = 2
            cols = []
            for _ in range(ncols):
                clen = struct.unpack("!i", payload[pos : pos + 4])[0]
                pos += 4
                if clen < 0:
                    cols.append("NULL")
                else:
                    cols.append(payload[pos : pos + clen].decode("utf-8", errors="replace"))
                    pos += clen
            rows.append("|".join(cols))
        elif mtype == "E":
            raise RuntimeError(f"PG error: {payload!r}")
        elif mtype == "Z":
            return rows


def pg_query(s: socket.socket, sql: str, timeout: float = 5.0) -> list[str]:
    q = sql.encode("utf-8") + b"\x00"
    s.sendall(b"Q" + struct.pack("!I", 4 + len(q)) + q)
    return _pg_until_ready(s, timeout=timeout)


class BlockedReader:
    """Thread sitting in a genuine blocking recv() before the rewind starts."""

    def __init__(self, sock: socket.socket):
        self.sock = sock
        self.done_ms: float | None = None
        self.outcome: str = "pending"
        self.ready = threading.Event()
        self.thread = threading.Thread(target=self._run, daemon=True)
        self.thread.start()
        self.ready.wait(timeout=2.0)

    def _run(self) -> None:
        self.sock.settimeout(3.0)
        self.ready.set()
        try:
            data = self.sock.recv(1024)
            self.done_ms = now_ms()
            if data == b"":
                self.outcome = "eof"
            else:
                self.outcome = f"unexpected_data:{data!r}"
        except ConnectionResetError:
            self.done_ms = now_ms()
            self.outcome = "reset"
        except TimeoutError:
            self.done_ms = now_ms()
            self.outcome = "timeout"
        except OSError as e:
            self.done_ms = now_ms()
            if e.errno in (errno.ECONNRESET, errno.EPIPE, errno.ECONNABORTED):
                self.outcome = "reset"
            else:
                self.outcome = f"oserr:{e.errno}"

    def wait(self, rewind_t0_ms: float, timeout: float = 2.5) -> tuple[str, float]:
        self.thread.join(timeout=timeout)
        if self.done_ms is None:
            return ("timeout", now_ms() - rewind_t0_ms)
        return (self.outcome, max(0.0, self.done_ms - rewind_t0_ms))


def check_sender_reset(sock: socket.socket, is_pg: bool, rewind_t0_ms: float, timeout: float = 1.5) -> tuple[str, float]:
    """After a rewind, send a request on a moved-on socket and measure time until reset."""
    deadline = time.monotonic() + timeout
    # First check if a RST already arrived before we even write
    sock.settimeout(0.05)
    try:
        r, _, _ = select.select([sock], [], [], 0.0)
        if r:
            d = sock.recv(1024)
            t = max(0.0, now_ms() - rewind_t0_ms)
            if d == b"":
                return ("eof", t)
            return (f"unexpected_data:{d!r}", t)
    except ConnectionResetError:
        return ("reset", max(0.0, now_ms() - rewind_t0_ms))
    except OSError as e:
        if e.errno in (errno.ECONNRESET, errno.EPIPE, errno.ECONNABORTED):
            return ("reset", max(0.0, now_ms() - rewind_t0_ms))

    # Send a request and wait for reset/error
    try:
        if is_pg:
            q = b"SELECT 1\x00"
            sock.sendall(b"Q" + struct.pack("!I", 4 + len(q)) + q)
        else:
            sock.sendall(b"PING\n")
        rem = max(0.05, deadline - time.monotonic())
        sock.settimeout(rem)
        data = sock.recv(1024)
        t = max(0.0, now_ms() - rewind_t0_ms)
        if data == b"":
            return ("eof", t)
        return (f"still_alive:{data[:40]!r}", t)
    except (ConnectionResetError, BrokenPipeError):
        return ("reset", max(0.0, now_ms() - rewind_t0_ms))
    except TimeoutError:
        return ("timeout", max(0.0, now_ms() - rewind_t0_ms))
    except OSError as e:
        t = max(0.0, now_ms() - rewind_t0_ms)
        if e.errno in (errno.ECONNRESET, errno.EPIPE, errno.ECONNABORTED):
            return ("reset", t)
        return (f"oserr:{e.errno}", t)


class Gap:
    """Asks on one connection without a pause, and keeps the longest wait."""

    def __init__(self, host: str, port: int):
        self.sock = open_tcp(host, port, timeout=30.0)
        self.longest = 0.0
        self.asks = 0
        self.stop = threading.Event()
        self.thread = threading.Thread(target=self._run, daemon=True)
        self.thread.start()

    def _run(self) -> None:
        while not self.stop.is_set():
            before = now_ms()
            self.sock.sendall(b"PING\n")
            read_line(self.sock, timeout=30.0)
            self.longest = max(self.longest, now_ms() - before)
            self.asks += 1

    def end(self) -> dict:
        self.stop.set()
        self.thread.join(timeout=30.0)
        self.sock.close()
        return {"longest_ms": round(self.longest, 2), "asks": self.asks}


def ones(data: bytes) -> int:
    total = sum(struct.unpack(f"!{len(data) // 2}H", data))
    while total >> 16:
        total = (total & 0xFFFF) + (total >> 16)
    return total


def half_open(host: str, port: int, sources: list[str], each: int) -> int:
    """One SYN from each of `each` ports of each source. Nobody has the sources,
    so the answers of the machine are lost and the connections stay half open."""
    raw = socket.socket(socket.AF_INET, socket.SOCK_RAW, socket.IPPROTO_RAW)
    raw.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 4 << 20)
    to = socket.inet_aton(host)
    sent = 0
    for source in sources:
        of = socket.inet_aton(source)
        ip = struct.pack("!BBHHHBBH4s4s", 0x45, 0, 40, 0, 0x4000, 64, 6, 0, of, to)
        fixed = ones(of + to + struct.pack("!HH", 6, 20)) + port + 0x5002 + 0xFFFF
        for number in range(each):
            own = 10000 + number
            seq = (own * 40503 + sent) & 0xFFFFFFFF
            total = fixed + own + (seq >> 16) + (seq & 0xFFFF)
            while total >> 16:
                total = (total & 0xFFFF) + (total >> 16)
            tcp = struct.pack("!HHIIHHHH", own, port, seq, 0, 0x5002, 0xFFFF, ~total & 0xFFFF, 0)
            raw.sendto(ip + tcp, (host, 0))
            sent += 1
            if sent % 256 == 0:
                time.sleep(0.005)
    raw.close()
    return sent


def serve_stream(rfile, wfile) -> None:
    sockets: dict[str, tuple[socket.socket, str]] = {}
    readers: dict[str, BlockedReader] = {}
    listeners: dict[str, socket.socket] = {}
    gap: Gap | None = None

    for raw in rfile:
        raw = raw.strip()
        if not raw:
            continue
        cmd = json.loads(raw)
        op = cmd["op"]
        try:
            if op == "open":
                name = cmd["name"]
                kind = cmd["kind"]  # "tcp" | "http" | "pg"
                host, port = cmd["host"], int(cmd["port"])
                if kind == "pg":
                    s = pg_connect(host, port)
                else:
                    s = open_tcp(host, port)
                if cmd.get("keepalive"):
                    s.setsockopt(socket.SOL_SOCKET, socket.SO_KEEPALIVE, 1)
                    s.setsockopt(socket.IPPROTO_TCP, socket.TCP_KEEPIDLE, 1)
                    s.setsockopt(socket.IPPROTO_TCP, socket.TCP_KEEPINTVL, 1)
                sockets[name] = (s, kind)
                resp = {"ok": True, "local_port": s.getsockname()[1]}
            elif op == "use":
                name = cmd["name"]
                s, kind = sockets[name]
                if kind == "pg":
                    rows = pg_query(s, cmd.get("sql", "SELECT count(*) FROM items"))
                    resp = {"ok": True, "reply": ",".join(rows)}
                elif kind == "http":
                    reply = http_ping(s)
                    resp = {"ok": True, "reply": reply}
                else:
                    msg = cmd.get("msg", "PING\n").encode("utf-8")
                    s.sendall(msg)
                    reply = read_line(s)
                    resp = {"ok": True, "reply": reply}
            elif op == "listen":
                # For what the machine opens outward: accept makes it a
                # connection like any other here.
                s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
                s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
                s.bind((cmd["host"], int(cmd["port"])))
                s.listen(4)
                s.settimeout(5.0)
                listeners[cmd["name"]] = s
                resp = {"ok": True}
            elif op == "accept":
                name = cmd["name"]
                s, _ = listeners[name].accept()
                s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                sockets[name] = (s, "tcp")
                resp = {"ok": True}
            elif op == "half_open":
                resp = {"ok": True, "sent": half_open(cmd["host"], int(cmd["port"]), cmd["sources"], int(cmd["each"]))}
            elif op == "gap_start":
                gap = Gap(cmd["host"], int(cmd["port"]))
                resp = {"ok": True}
            elif op == "gap_end":
                assert gap is not None
                resp = {"ok": True} | gap.end()
            elif op == "start_blocked_read":
                name = cmd["name"]
                s, _ = sockets[name]
                readers[name] = BlockedReader(s)
                resp = {"ok": True}
            elif op == "mark_t0":
                resp = {"ok": True, "t0_ms": now_ms()}
            elif op == "wait_blocked_read":
                name = cmd["name"]
                t0 = float(cmd["t0_ms"])
                outcome, ms = readers.pop(name).wait(t0)
                resp = {"ok": outcome in ("reset", "eof"), "outcome": outcome, "ms": round(ms, 2)}
            elif op == "check_reset":
                name = cmd["name"]
                t0 = float(cmd["t0_ms"])
                s, kind = sockets[name]
                outcome, ms = check_sender_reset(s, kind == "pg", t0)
                resp = {"ok": outcome in ("reset", "eof"), "outcome": outcome, "ms": round(ms, 2)}
            elif op == "check_reset_batch":
                names = cmd["names"]
                t0 = float(cmd["t0_ms"])
                results = {}
                all_ok = True
                for name in names:
                    s, kind = sockets[name]
                    outcome, ms = check_sender_reset(s, kind == "pg", t0)
                    ok = outcome in ("reset", "eof")
                    if not ok:
                        all_ok = False
                    results[name] = {"ok": ok, "outcome": outcome, "ms": round(ms, 2)}
                    try:
                        sockets.pop(name)[0].close()
                    except OSError:
                        pass
                resp = {"ok": all_ok, "results": results}
            elif op == "close":
                name = cmd["name"]
                if name in sockets:
                    try:
                        sockets.pop(name)[0].close()
                    except OSError:
                        pass
                resp = {"ok": True}
            elif op == "close_all":
                for s, _ in list(sockets.values()):
                    try:
                        s.close()
                    except OSError:
                        pass
                sockets.clear()
                readers.clear()
                resp = {"ok": True}
            elif op == "bench":
                # Measure latency (20 warm-up + 500 PING/PONG RTTs)
                host, port = cmd["host"], int(cmd["port"])
                s = open_tcp(host, port)
                for _ in range(20):
                    s.sendall(b"PING\n")
                    s.recv(128)
                rtts = []
                for _ in range(500):
                    t0 = time.perf_counter()
                    s.sendall(b"PING\n")
                    read_line(s)
                    rtts.append((time.perf_counter() - t0) * 1e6)
                s.close()
                rtts.sort()
                resp = {
                    "ok": True,
                    "rtt_median_us": round(rtts[len(rtts) // 2], 1),
                    "rtt_p95_us": round(rtts[int(len(rtts) * 0.95)], 1),
                }
            elif op == "quit":
                wfile.write(json.dumps({"ok": True}) + "\n")
                wfile.flush()
                break
            else:
                resp = {"ok": False, "error": f"unknown op {op}"}
        except Exception as e:
            resp = {"ok": False, "error": f"{type(e).__name__}: {e}"}
        wfile.write(json.dumps(resp) + "\n")
        wfile.flush()


def main() -> None:
    if len(sys.argv) == 3 and sys.argv[1] == "--listen":
        port = int(sys.argv[2])
        srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        srv.bind(("0.0.0.0", port))
        srv.listen(4)
        conn, _ = srv.accept()
        conn.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        serve_stream(conn.makefile("r", encoding="utf-8"), conn.makefile("w", encoding="utf-8"))
        conn.close()
        srv.close()
    elif len(sys.argv) == 4 and sys.argv[1] == "--relay":
        host, port = sys.argv[2], int(sys.argv[3])
        s = open_tcp(host, port, timeout=15.0)
        rf = s.makefile("r", encoding="utf-8")
        wf = s.makefile("w", encoding="utf-8")
        for line in sys.stdin:
            wf.write(line)
            wf.flush()
            reply = rf.readline()
            if not reply:
                break
            sys.stdout.write(reply)
            sys.stdout.flush()
        s.close()
    else:
        serve_stream(sys.stdin, sys.stdout)


if __name__ == "__main__":
    main()
