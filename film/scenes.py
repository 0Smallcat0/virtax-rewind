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


def shop():
    """`vx machine rewind` on a real server."""
    run, rate, where = figures.run("machine-demo", "demo-1.cast"), figures.MachineRate(), "shop"
    said = events("demo", "made")
    whole, places = "", []
    for at, text in said:
        places.append((len(whole), at))
        whole += text

    def when(words, after=0):
        """The time at which these words came, and where they end."""
        match = re.compile(words).search(whole, after)
        return next(at for begin, at in reversed(places) if begin <= match.start()), match.end()

    begin, _ = when("# A shop")
    point, _ = when("# A point")
    sells, _ = when("# It goes on selling")
    lost, _ = when(r"\$\S* vx machine exec \$M -- \\\s+sh -c \"rm")
    back, place = when("# Back to the point")
    done, place = when("is back at the point", place)
    again, place = when(r"\$\S* curl", place)
    same, _ = when(r"\$\S* vx machine get", place)
    over = said[-1][0] + 0.5
    held = re.search(r"held still for ([\d.]+) ms", whole)[1]
    right = re.search(r"(\d+) ms from the command", whole)[1]
    took = re.search(r"(\d+) ms for the command", whole)
    figures.shown(where, "held still, ms", held, run, "demo-1.cast", f"held still for {held} ms")
    figures.shown(where, "ms to the shop's right answer", right, run, "demo-1.cast", f"{right} ms from the command")
    if took:
        figures.shown(where, "ms for the command", took[1], run, "demo-1.cast", f"{took[1]} ms for the command")
    rate.note(where)
    command = f"The command took {took[1]} ms, and the machine" if took else "The machine"
    # The command is to be on the picture within the first 15 seconds, as it is in the README's first lines.
    way, captions = slowly([
        (begin, 4, "A shop in one machine of a Virtax server. curl asks from outside."),
        (point, 3, "A point is taken while it runs: its memory and its disk at one instant."),
        (sells, 2.5, "It goes on selling."),
        (lost, 3.5, "Somebody deletes the files of the database, and kills it.\nThe shop is broken."),
        (back, 2, "One command, for the same machine."),
        (done, 6, f"{command} was held still for {held} ms.\n"
                  f"{right} ms after the command the shop gave its right answer again."),
        (again, 3.5, "The same address, with the rows of the point. The shop goes on selling."),
        (same, 3.5, "The same machine. Its id, address and public port were never let go."),
        (over, 7, f"With a small web server, {rate.times} times each: the right answer after {rate.median('rewind')} ms in the\n"
                  f"median. From a new machine, as Virtax v0.1.25 does it, after {rate.median('start')} ms"
                  + (f",\nor {rate.median('ready')} ms with the copy of its disk made beforehand." if rate.with_ready else ".")),
    ], over)
    return {
        "title": "vx machine rewind, on a real server",
        "run": of(run),
        "panes": [{"name": "the shop's machine, by vx and curl", "cast": "demo", "way": way}],
        "captions": captions,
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
            [on("rewind"), "The rewind. This one is held to compare every page of the memory\n"
                           "and every sector of the disk with the point; its times leave that out."],
            [on("again"), "The same shell in the same VMM process, and the file is there."],
            [m["images"] - begin,
             "The disk at the point and the disk after the rewind.\n"
             "e2fsck replays the journal, as after a power cut, and then finds nothing wrong."],
        ][:6 if figures.WITH_MACHINE else 7],
    }


def counters():
    rate, where = figures.Rate(), "counters"
    rate.note(where)
    begins, _ = replay.schedule(rate)
    way, captions, film, fast = [], [], 0.0, []
    for pages, begin in zip(rate.pages, begins):
        longest = max(sum(rate.times(side, pages, "wrote")) for side in ("rewind", "start"))
        speed = 1 if longest <= 7 else math.ceil(longest / 6)
        if speed > 1:
            fast.append([film, f"{pages:,} pages a round, at {speed} times the speed."])
        way += [[begin, begin + longest, speed], [begin + longest, begin + longest + replay.GAP, 1]]
        film += longest / speed + replay.GAP
    way.append([way[-1][1], way[-1][1] + 5.5, 0])
    row = lambda values: ", ".join(values[:-1]) + " and " + values[-1]
    last = f"Rounds a second: {row(rate.ways['rewind'])} against {row(rate.ways['start'])}."
    if rate.with_disk:
        last += (f"\nUntil the disk has answered as well: {row(rate.disk['rewind'])}"
                 f" against {row(rate.disk['start'])}.")
    return {
        "title": "Back to the same point, as often as it goes",
        "run": of(rate.run),
        "panes": [{"name": name, "cast": f"rate-{side}", "way": way}
                  for name, side in (("rewind in place", "rewind"),
                                     ("started from the point, as v0.1.25 does", "start"))],
        "captions": [
            [0, "Every round of the README's rate run, at the time it took. A round: a Linux guest\n"
                "is back at the point and has written its pages; a machine started is also ended in it."],
            *fast,
            [film - replay.GAP, last],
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
    figures.shown(where, "at input", f"{inputs:,}", run, "bugs.csv", f"{inputs:,}")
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
            [lead + soon / first, f"Input {inputs:,} crashes the kernel, after {quick}. The bug is public and fixed:\n"
                          f"{fix}, \u201c{pair['rewind']['subject']}\u201d."],
            [lead + real / first, f"The other way goes on, at {fast} times the speed; its clock is the real one."],
            [there, f"The same input, the same crash: after {slow} against {quick}."
                    + (f"\nThe bug is {KNOWN_AS[fix]}." if fix in KNOWN_AS else "")],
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


FILM = [shop if figures.WITH_MACHINE else goes_back, wiped, counters, found, known, end]
