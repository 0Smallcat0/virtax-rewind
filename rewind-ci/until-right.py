"""Calls a page until it says what is asked for, and tells when that was.
Reads lines "ADDRESS PORT WORDS", writes the time in nanoseconds of the first
right answer, or "none" after a minute. A new call on a connection of its own
goes out every 4 ms, or as many as the argument says, whatever became of those before it: a call that was lost
while the machine was held still does not hold up the next."""
import asyncio
import sys
import time

EVERY = float(sys.argv[1] if len(sys.argv) > 1 else 4) / 1000


async def page(address, port):
    reader, writer = await asyncio.open_connection(address, port)
    try:
        writer.write(b"GET / HTTP/1.0\r\n\r\n")
        said = await reader.read()
    finally:
        writer.transport.abort()
    head, _, body = said.partition(b"\r\n\r\n")
    return body.decode().strip() if b" 200 " in head.split(b"\r\n")[0] else None


async def until_right(address, port, words):
    first = asyncio.get_running_loop().create_future()

    async def call():
        try:
            if await asyncio.wait_for(page(address, port), 1) == words and not first.done():
                first.set_result(time.time_ns())
        except (OSError, asyncio.TimeoutError):
            pass

    calls = set()
    end = time.monotonic() + 60
    while not first.done() and time.monotonic() < end:
        one = asyncio.create_task(call())
        calls.add(one)
        one.add_done_callback(calls.discard)
        await asyncio.wait([first], timeout=EVERY)
    for one in list(calls):
        one.cancel()
    await asyncio.gather(*calls, return_exceptions=True)
    return first.result() if first.done() else "none"


for line in sys.stdin:
    address, port, words = line.split(maxsplit=2)
    print(asyncio.run(until_right(address, int(port), words.strip())), flush=True)
