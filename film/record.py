#!/usr/bin/env python3
"""Records real terminals into asciicast v2 files, with one clock for all.

record.py TAKE OUT   where TAKE is a Python file that defines
  terminals = {name: (command, columns, rows)}
  steps = [(name, "wait", regex, seconds) | (name, "type", text) |
           (name, "key", text) | (name, "start") | ("-", "sleep", seconds) |
           ("-", "mark", label)]
A terminal starts at its "start" step. What is typed is typed at an even pace;
nothing else is made up, and no time is cut out here."""
import fcntl
import json
import os
import pty
import re
import runpy
import select
import signal
import struct
import sys
import termios
import time

PACE = 0.045


class Terminal:
    def __init__(self, command, columns, rows):
        self.size = columns, rows
        self.events = []
        self.said = ""
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.environ["TERM"] = "xterm-256color"
            os.execvp("bash", ["bash", "-c", command])
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, columns, 0, 0))
        self.open = True
        self.rest = b""


def main(take, out):
    take = runpy.run_path(take)
    running = {}
    marks = []
    begin = time.monotonic()

    def pump(seconds):
        end = time.monotonic() + seconds
        while True:
            left = end - time.monotonic()
            fds = [t.fd for t in running.values() if t.open]
            ready = select.select(fds, [], [], max(0, min(left, 0.05)))[0]
            for t in running.values():
                if t.fd not in ready:
                    continue
                try:
                    some = os.read(t.fd, 65536)
                except OSError:
                    some = b""
                if not some:
                    t.open = False
                    continue
                t.rest += some
                try:
                    text, t.rest = t.rest.decode(), b""
                except UnicodeDecodeError as wrong:
                    if len(t.rest) - wrong.start > 3:
                        raise
                    text, t.rest = t.rest[: wrong.start].decode(), t.rest[wrong.start :]
                t.events.append((time.monotonic() - begin, text))
                t.said += text
            if left <= 0:
                return

    try:
        for name, what, *rest in take["steps"]:
            if what == "sleep":
                pump(rest[0])
            elif what == "mark":
                marks.append((time.monotonic() - begin, rest[0]))
            elif what == "start":
                running[name] = Terminal(*take["terminals"][name])
            elif what in ("type", "key"):
                t = running[name]
                # Only what comes after this is waited for.
                t.said = ""
                for char in rest[0]:
                    os.write(t.fd, char.encode())
                    pump(PACE)
                if what == "type":
                    pump(0.25)
                    t.said = ""
                    os.write(t.fd, b"\r")
            elif what == "wait":
                t = running[name]
                end = time.monotonic() + rest[1]
                while not re.search(rest[0], t.said):
                    if time.monotonic() > end or not t.open:
                        sys.exit(f"{name} does not say {rest[0]!r}, but:\n{t.said[-3000:]}")
                    pump(0.02)
            else:
                sys.exit(f"no such step: {what}")
    finally:
        for name, t in running.items():
            columns, rows = t.size
            with open(f"{out}-{name}.cast", "w") as file:
                head = {"version": 2, "width": columns, "height": rows, "title": name}
                file.write(json.dumps(head) + "\n")
                for at, text in t.events:
                    file.write(json.dumps([round(at, 4), "o", text]) + "\n")
            if t.open:
                os.kill(t.pid, signal.SIGHUP)
        with open(f"{out}-marks.json", "w") as file:
            json.dump(marks, file)
        print(f"{out}: {time.monotonic() - begin:.1f} s")


main(*sys.argv[1:])
