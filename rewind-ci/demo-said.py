"""Whether a recording of demo.sh shows every step, in its order, on one and
the same machine. Says the first one that is missing, and else the numbers."""
import json
import re
import sys

MOST_SECONDS = 60
with open(sys.argv[1], encoding="utf-8") as file:
    head = json.loads(file.readline())
    events = [json.loads(line) for line in file if line.strip()]
said = re.sub(r"\x1b\[[0-9;]*m", "", "".join(text for _, kind, text in events if kind == "o")).replace("\r\n", "\n")


def fail(why):
    sys.exit(f"FAILED: {sys.argv[1]}: {why}")


place = 0


def then(what, words):
    """The next place at or after the last one where these words stand."""
    global place
    found = re.compile(words, re.MULTILINE).search(said, place)
    if not found:
        fail(f"it does not show {what}")
    place = found.end()
    return found


MACHINE = r"ID: (mch_\w+)$(?:\n.*)*?\n +eth0 +net +net_\w+ +([\d.]+) "
WAITED = r"(?:.*Waiting for the point .*\n)?The point (pnt_\w+) is ready\.$"
page = r"^\$ curl -s http://([\d.]+:\d+)/\n"
first = then("the machine", MACHINE).groups()
ports = {then("the shop at work", page + "1000 orders$")[1]}
points = {"MORNING": then("the point morning", r"--name morning .*\n\$ vx point wait \$MORNING\n" + WAITED)[1]}
ports.add(then("the shop going on", page + "1234 orders$")[1])
points["NOON"] = then("the point noon", r"--name noon .*\n\$ vx point wait \$NOON\n" + WAITED)[1]
then("the database deleted", r"rm -rf /var/lib/postgresql/\*; pkill -9 postgres")
then("the broken shop", r"^the shop is broken: ")
for name, orders in (("NOON", 1234), ("MORNING", 1000), ("NOON", 1234)):
    step = f"the way to {name.lower()}"
    back = then(
        step,
        rf"^\$ vx machine rewind \$M \${name}\n"
        r"The machine (mch_\w+) is back at the point (pnt_\w+)\. It was held still for ([\d.]+) ms\.\n"
        r"(\d+) ms for the command\n(\d+) ms from the command to the shop's right answer$",
    )
    if back[1] != first[0] or back[2] != points[name]:
        fail(f"{step} went elsewhere: {back[1]} to {back[2]}")
    ports.add(then(f"{orders} orders after {step}", page + f"{orders} orders$")[1])
    print(f"{name}: held still {back[3]} ms, command {back[4]} ms, right answer {back[5]} ms")
ports.add(then("a new order", r"insert into orders values \(1235\)\"\n" + page.replace("^", "") + "1235 orders$")[1])
last = then("the machine at the end", MACHINE).groups()
if first != last or len(ports) != 1:
    fail(f"it is not the same machine: {first}, {last}, {ports}")
seconds = events[-1][0] if head["version"] == 2 else sum(event[0] for event in events)
if seconds > MOST_SECONDS or (head.get("width"), head.get("height")) != (96, 22):
    fail(f"it is {seconds:.0f} s long and {head.get('width')} x {head.get('height')}")
print(f"the same machine {first[0]} at {first[1]} and {ports.pop()} from the start to the end, {seconds:.0f} s")
