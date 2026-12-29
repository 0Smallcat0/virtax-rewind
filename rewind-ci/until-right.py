"""Calls a page again and again, on a new connection each time, until it says
what is asked for, and tells when that was. Reads lines "ADDRESS PORT WORDS",
writes the time in nanoseconds of the first right answer, or "none" after a
minute. A call that is not answered in 50 ms is given up and made again."""
import socket
import sys
import time


def page(address, port):
    with socket.create_connection((address, port), timeout=0.05) as call:
        call.sendall(b"GET / HTTP/1.0\r\n\r\n")
        said = b""
        while piece := call.recv(4096):
            said += piece
    head, _, body = said.partition(b"\r\n\r\n")
    return body.decode().strip() if b" 200 " in head.split(b"\r\n")[0] else None


for line in sys.stdin:
    address, port, words = line.split(maxsplit=2)
    end = time.monotonic() + 60
    when = "none"
    while time.monotonic() < end:
        try:
            if page(address, int(port)) == words.strip():
                when = time.time_ns()
                break
        except OSError:
            pass
        time.sleep(0.001)
    print(when, flush=True)
