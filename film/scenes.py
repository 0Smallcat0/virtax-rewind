"""The scenes of the film, in order. Each is a function, so that one can be
swapped or left out alone. Times are taken from the recordings and numbers from
the runs' files (figures.py): none is written here."""
import csv
import json
import math
import os
import re

import figures
import replay

HERE = figures.HERE
KNOWN_AS = replay.KNOWN_AS


def marks(take):
    of = "made" if os.path.exists(os.path.join(HERE, "made", take + "-marks.json")) else "casts"
    with open(os.path.join(HERE, of, take + "-marks.json")) as file:
        return {name: at for at, name in json.load(file)}


def events(cast, of="casts"):
    return [(at, text) for at, _, text in figures.cast(os.path.join(HERE, of, cast + ".cast"))[1]]


def taken(take):
    with open(os.path.join(HERE, "casts", "runs.json")) as file:
        return "run {}, {}".format(*json.load(file)[take])


def of(run):
    return f"run {run.number}, {run.cpu}"


def slowly(steps, end):
    """Plays a recording at its own speed and holds the picture where a caption
    needs longer to be read. `steps` are (time, seconds at least, caption)."""
    way, captions, film = [], [], 0.0
    for (begin, least, caption), until in zip(steps, [s[0] for s in steps[1:]] + [end]):
        # The picture held is the one just before the next step.
        until = max(begin, until - 0.001)
        captions.append([film, caption])
        way.append([begin, until, 1])
        held = max(0.0, least - (until - begin))
        if held:
            way.append([until, until + held, 0])
        film += until - begin + held
    return way, captions


def film_time(way, at):
    """When a moment of the recording is on the picture."""
    film = 0.0
    for begin, until, speed in way:
        if speed and at <= until:
            return film + max(0.0, at - begin) / speed
        film += (until - begin) / (speed or 1)
    return film


def shop():
    """`vx machine rewind` on a real server: the opening, and any point it keeps."""
    run, rate, where = figures.run("machine-demo", "demo-1.cast"), figures.MachineRate(), "shop"
    points = figures.Points()
    said = events("demo", "made")
    whole, places = "", []
    for at, text in said:
        places.append((len(whole), at))
        whole += text

    def when(words, after=0):
        """The time at which these words came, and where they end."""
        match = re.compile(words).search(whole, after)
        return next(at for begin, at in reversed(places) if begin <= match.start()), match.end()

    def orders(after):
        """The shop's next answer, and when it came."""
        match = re.compile(r"(\d+) orders\r").search(whole, after)
        return match[1], when(r"\d+ orders\r", after)[0]

    # The three points of the story: morning, noon, and what comes after noon.
    begin, place = when("# A shop")
    first, _ = orders(place)
    point, place = when("# A point")
    kept, place = when(r"The point \S+ is ready", place)
    sells, place = when("# It goes on selling", place)
    second, _ = orders(place)
    kept_too, place = when(r"The point \S+ is ready", place)
    lost, place = when("# Then somebody deletes", place)
    broken, place = when("the shop is broken", place)
    back, place = when("# Back to the point of noon", place)
    done, place = when("is back at the point", place)
    told = place
    assert orders(place)[0] == second
    anywhere, place = when("# Any point it keeps", place)
    morning, place = when("is back at the point", place)
    assert orders(place)[0] == first
    forward, place = when(r"\$\S* vx machine rewind \$M \$NOON", place)
    noon, place = when("is back at the point", place)
    assert orders(place)[0] == second
    next_one, place = when("# It takes the next order", place)
    third, sold = orders(place)
    same, _ = when(r"\$\S* vx machine get", place)
    over = said[-1][0] + 0.5
    # Those of the first rewind; the next ones stand in the terminal.
    held = re.search(r"held still for ([\d.]+) ms", whole[told:])[1]
    took = re.search(r"(\d+) ms for the command", whole[told:])[1]
    right = re.search(r"(\d+) ms from the command", whole[told:])[1]
    figures.shown(where, "held still, ms", held, run, "demo-1.cast", f"held still for {held} ms")
    figures.shown(where, "ms for the command", took, run, "demo-1.cast", f"command took {took} ms")
    figures.shown(where, "ms to the shop's right answer", right, run, "demo-1.cast", f"right answer came {right} ms after")
    for count in (first, second, third):
        figures.shown(where, "orders", count, run, "demo-1.cast", count)
    points.note(where)
    rate.note(where)
    way, captions = slowly([
        (begin, 6.5, "A web shop runs in one virtual machine, with its database. The database gets deleted.\n"
                     "One command takes the whole running machine back: disk, memory, programs."),
        (point, 3, f"Morning, {first} orders. A point is kept: memory and disk at one instant."),
        (sells, 3, f"It goes on selling. Noon, {second} orders: a second point."),
        (lost, 3, "Then somebody deletes the database, and kills it. The shop is broken."),
        (back, 2, "Back to noon: one command, for the same machine."),
        (done, 6, f"The command took {took} ms, and the machine was held still for {held} ms.\n"
                  f"{right} ms after the command the shop gave its right answer again."),
        (anywhere, 3, f"It can go to any point it keeps. Back to the morning: {first} orders."),
        (forward, 3, f"And forward to noon again: {second} orders."),
        (next_one - 0.002, 9, points.caption()),
        (next_one, 3, f"It takes the next order: {third}."),
        (same, 3.5, "It is still the same machine. Its id, address and public port were never let go."),
        (over, 8.5, f"With a small web server, {rate.times} times each: the right answer after {rate.median('rewind')} ms in the\n"
                  f"median. From a new machine, as Virtax v0.1.25 does it, after {rate.median('start')} ms"
                  + (f",\nor {rate.median('ready')} ms with the copy of its disk made beforehand." if rate.with_ready else ".")),
    ], over)
    # Where the machine is, among the points it keeps. Its orders are the shop's own answers.
    on = lambda at: film_time(way, at)
    early, late = ("morning", f"{first} orders", False), ("noon", f"{second} orders", False)
    track = [
        (0, [], 0, "the machine"),
        (on(kept), [early], 1, "the machine"),
        (on(kept_too), [early, late], 2, "the machine"),
        (on(broken), [early, late, ("database deleted", "the shop is broken", True)], 3, "the machine"),
        (on(done), [early, late], 2, "the machine"),
        (on(morning), [early, late], 1, "the machine"),
        (on(noon), [early, late], 2, "the machine"),
        (on(sold), [early, late, ("now", f"{third} orders", False)], 3, "the same machine"),
    ]
    return {
        "title": "A running machine goes back: vx machine rewind",
        "run": of(run),
        "panes": [{"name": "the shop's machine on a Virtax server, by vx and curl", "cast": "demo", "way": way}],
        "captions": captions,
        "track": track,
    }


def goes_back():
    m = marks("ticks")
    way = [[m["begin"], m["end"], 1]]
    point, first = m["point"] - m["begin"], m["rewind"] - m["begin"]
    after = next(at for at, text in events("ticks-host") if "rewound" in text)
    tick = next(text for at, text in events("ticks-guest") if at > after and "tick" in text)
    held = int(tick.split()[1]) - 1
    return {
        "title": "A running Linux guest goes back to a point",
        "run": taken("ticks"),
        "panes": [
            {"name": "guest: its shell, over vsock", "cast": "ticks-guest", "way": way},
            {"name": "host: the VMM the guest runs in", "cast": "ticks-host", "way": way},
        ],
        "captions": [
            [0, "Virtax v0.1.25 goes back to a point by starting a new machine from it.\n"
                "Here the guest goes back in the machine it runs in."],
            [point, f"The point is taken after tick {held}, while the guest runs."],
            [first, "The same VMM process, KVM machine and vCPU thread, the same shell\n"
                    "and the same open connection. The count goes on from the point."],
        ],
    }


def wiped():
    m = marks("wipe")
    begin = m["begin"]
    # With the shop before it there is no time left for the two files of the disk.
    way = [[begin, m["images"], 1], [m["images"], m["images"] + 1, 0]]
    if not figures.WITH_MACHINE:
        way[1:] = [[m["fsck"], m["end"], 1]]
    on = lambda name, more=0: m[name] - begin + more
    return {
        "title": "The guest wipes its own disk",
        "run": taken("wipe"),
        "panes": [
            {"name": "guest", "cast": "wipe-guest", "way": way},
            {"name": "host", "cast": "wipe-host", "way": way},
        ],
        "captions": [
            [0, ("The same step in the VMM alone.\n" if figures.WITH_MACHINE else "")
             + "A file on the guest's disk, and the number of the shell's process."],
            [on("point"), "The point is taken while the guest runs. The hash is of its whole disk."],
            [on("wipe"), "The guest writes zeros over the disk it has mounted."],
            [on("gone"), "The file is gone, and the disk has another hash."],
            [on("rewind"), "The rewind. Every page of the memory and every sector of the disk\n"
                           "are compared with the point before the guest runs on."],
            [on("again"), "The same shell in the same VMM process, and the file is there."],
            [m["images"] - begin,
             "The disk at the point and the disk after the rewind.\n"
             "e2fsck replays the journal, as after a power cut, and then finds nothing wrong."],
        ][:6 if figures.WITH_MACHINE else 7],
    }


def counters():
    rate, where = figures.Rate(), "counters"
    rate.note(where)
    longest = max(sum(rate.times(side, rate.pages[0], "wrote")) for side in ("rewind", "start"))
    pages, ways = rate.pages[0], rate.ways
    return {
        "title": "Back to the same point, as often as it goes",
        "run": of(rate.run),
        "panes": [{"name": name, "cast": f"rate-{side}", "way": [[0, longest, 1], [longest, longest + 6.5, 0]]}
                  for name, side in (("rewind in place", "rewind"),
                                     ("started from the point, as v0.1.25 does", "start"))],
        "captions": [
            [0, f"The VMM alone, at the time it took. A round: a Linux guest is back at the point\n"
                f"and has written {pages} pages. A machine started for it is also ended in its round."],
            [longest, f"{ways['rewind'][0]} rounds a second against {ways['start'][0]}.\n"
                      "With more pages to put back the gain is smaller; SESSION.md has that table."],
        ],
    }


def found():
    (run, pair), where = replay.bug(), "found"
    seed = replay.side(pair["rewind"])[1]
    inputs, fix = int(pair["rewind"]["execution"]), pair["rewind"]["fix"][:12]
    soon, late = (float(pair[side]["seconds"]) for side in ("rewind", "start"))

    def said(seconds, side):
        """As the README writes it, if it has this time."""
        ways = [f"{seconds:.{n}f} s" for n in (1, 2, 0)]
        words = next((w for w in ways if figures.in_readme(w)), ways[0])
        return figures.shown(where, f"{fix} found, {side}", words, run, "bugs.csv", words)

    quick, slow = said(soon, "rewind"), said(late, "start")
    seeds, times, spread = figures.fuzz_times()
    figures.shown(where, f"times the inputs a second, median of {seeds} seeds", times, run, "campaign.csv", f"{times} ({spread})")
    figures.shown(where, "at input (in the terminal only)", f"{inputs:,}", run, "bugs.csv")
    for row in run.rows("campaign.csv"):
        if replay.side(row)[1] == seed:
            figures.shown(where, f"{row['name']}: inputs a second; longest input {int(row['longest_us']) / 1e3:.0f} ms; "
                          f"hangs {row.get('hangs', 'not in the file')}", row["per_second"], run, "campaign.csv")
    # At its own speed, if the quick side is done in 8 s; then 7 s to read of it.
    # The first caption has 10 s, those of the quick side among them.
    first = max(1, math.ceil(soon / 8))
    lead = min(6, max(2, 10 - soon / first))
    real = min(late, max(8, soon + 7 * first))
    fast = max(first, math.ceil((late - real) / 13))
    there = lead + real / first + (late - real) / fast
    return {
        "title": "A fuzzer finds a bug of the Linux kernel again",
        "run": of(run),
        "panes": [
            {"name": "rewind in place", "cast": "fuzz-rewind", "clock": 0,
             "way": [[0, lead, 0], [0, soon, first], [soon, soon + there + 7 - lead - soon / first, 0]]},
            {"name": "a machine started for each input", "cast": "fuzz-start", "clock": 0,
             "way": [[0, lead, 0], [0, real, first], [real, late, fast], [late, late + 7, 0]]},
        ],
        "captions": [
            [0, "Each input is a mutated squashfs image that a Linux 6.6 guest mounts and reads.\n"
                "Then the guest goes back to the point. The two ways ran one after the other\n"
                f"on one runner, with the same seed ({seed}) and so the same inputs."],
            [lead + soon / first, f"One input crashes the kernel, after {quick}. The bug is public and fixed:\n"
                          f"{fix}, \u201c{pair['rewind']['subject']}\u201d."],
            [lead + real / first, f"The other way goes on, at {fast} times the speed; its clock is the real one."],
            [there, f"The same input, the same crash: after {slow} against {quick}."
                    + (f"\nThe bug is {KNOWN_AS[fix]}." if fix in KNOWN_AS else "")
                    + f"\nOver {seeds} seeds, the median: {times} times the inputs a second."],
        ],
    }


def new():
    """What the fuzzer found unfixed in current code, in the words of the README."""
    return {
        "seconds": 7.0,
        "middle": True,
        "card": [
            (54, "text", "The fuzzer found three unfixed bugs in mainline Linux."),
            (54, "text", "Our patch for one is applied to the erofs fixes branch."),
            (54, "text", "It found five more in lwIP, reported with patches."),
        ],
    }


def known():
    m, where = marks("files"), "known"
    run, suite = replay.linux(), figures.run("suite", "suite-tree-1.log")
    names = ["round", "phase"]
    with open(run.file("linux.csv"), newline="") as file:
        rows = [dict(zip(names, row)) | {"since": row[-1]} for row in csv.reader(file)]
    plain = sum(r["phase"] == "plain" for r in rows)
    for value, what in ((len(rows), "rewinds"), (len(rows) - plain, "compared"), (plain, "not compared")):
        figures.shown(where, what, f"{value:,}", run, "linux.csv", f"{value:,}")
    passed = re.findall(r"(\d+) passed; 0 failed", figures.read(suite.file("suite-tree-1.log")))[-1]
    figures.shown(where, "tests of the module", passed, suite, "suite-tree-1.log", f"{passed} of {passed}")
    seconds, whole = m["end"] - m["begin"], int(rows[-1]["since"]) / 1e9
    captions = [
        [0, f"{len(rows):,} of {len(rows):,} rewinds of a Linux guest: {len(rows) - plain:,} with every page, every saved\n"
            f"field and every sector compared, then {plain:,} without a comparison."],
        [m["mutation"] - m["begin"],
         "With the release of the written pages taken out, or the disk's way back,\n"
         "the same proof fails in its first round."],
        [m["suite"] - m["begin"], f"The kernel module's own suite: {passed} of {passed} tests pass."],
    ]
    if "load" in m:
        load = figures.run("machine-load", "machine-load.txt")
        rounds = len(load.rows("machine-load.csv"))
        assert f"{rounds} rewinds in the middle of work, none missed" in figures.read(load.file("machine-load.txt"))
        figures.shown(where, "rewinds of a machine at work", f"{rounds:,}", load, "machine-load.csv",
                      f"{rounds:,} of {rounds:,}")
        captions.append([m["load"] - m["begin"],
                         f"vx machine rewind on a server, with Postgres at work: {rounds:,} of {rounds:,} right."])
    return {
        "title": "How it is known to be right",
        "run": of(run),
        "panes": [
            {"name": "linux.csv, line by line", "cast": "proof", "clock": 0,
             "way": [[0, whole + 0.1, math.ceil(whole / (seconds - 2))]]},
            {"name": "the raw files in the repository", "cast": "files-files",
             "way": [[m["begin"], m["end"], 1]]},
        ],
        "captions": captions,
    }


def end():
    proof = "machine-demo" if figures.WITH_MACHINE else "linux"
    seen = {}
    for scene in FILM[:-1]:
        for number in re.findall(r"run (\d+)", scene().get("run", "")):
            seen[number] = True
    for row in figures.SHOWN:
        seen[re.search(r"-(\d+)/", row[3])[1]] = True
    return {
        "seconds": 9,
        "title": "Rewind in place for Virtax",
        "card": [
            (72, "accent", "github.com/0Smallcat0/virtax-rewind"),
            (46, "text", "Run a proof on a hosted runner, from a fork:"),
            (46, "text", f"Actions  >  Rewind  >  Run workflow  >  proof: {proof}"),
            (38, "dim", "README.md has the measurements, each with its run and its raw files.\n"
                        "REWIND.md goes through every field: what puts it back, and what is refused."),
            (38, "dim", "Everything in this film ran on hosted GitHub runners, in the runs\n" + ", ".join(seen) + "."),
        ],
    }


FILM = [shop if figures.WITH_MACHINE else goes_back, wiped, counters, found, new, known, end]
