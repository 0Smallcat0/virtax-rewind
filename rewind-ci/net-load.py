"""Calls a machine from outside without a pause: half of the callers take bytes
from one port of it, the other half give bytes to another. A call that breaks
off is made anew at once. Every line on stdin is answered with the bytes taken
and given so far, and the calls made."""
import socket
import sys
import threading
import time

address, taken_from, given_to, callers = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), int(sys.argv[4])
moved = [0] * callers
calls = [0] * callers


def call(number):
    takes = number % 2 == 0
    piece = b"x" * 65536
    while True:
        try:
            with socket.create_connection((address, taken_from if takes else given_to), timeout=0.5) as line:
                calls[number] += 1
                while took := len(line.recv(65536)) if takes else line.send(piece):
                    moved[number] += took
        except OSError:
            pass
        time.sleep(0.005)


for number in range(callers):
    threading.Thread(target=call, args=(number,), daemon=True).start()
for _ in sys.stdin:
    print(sum(moved[::2]), sum(moved[1::2]), sum(calls), flush=True)
