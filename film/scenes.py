"""The scenes of the film, in order. Each is a function, so that one can be
swapped or left out alone. Times are taken from the marks of the takes."""
import json
import os
import re

HERE = os.path.dirname(os.path.abspath(__file__))


def marks(take):
    with open(os.path.join(HERE, "casts", take + "-marks.json")) as file:
        return {name: at for at, name in json.load(file)}


def events(cast):
    with open(os.path.join(HERE, "casts", cast + ".cast")) as file:
        next(file)
        return [(at, text) for at, _, text in map(json.loads, file)]


def goes_back():
    m = marks("ticks")
    way = [[m["begin"], m["end"], 1]]
    point, first = m["point"] - m["begin"], m["rewind"] - m["begin"]
    after = next(at for at, text in events("ticks-host") if "rewound" in text)
    tick = next(text for at, text in events("ticks-guest") if at > after and "tick" in text)
    held = int(tick.split()[1]) - 1
    return {
        "title": "A running Linux guest goes back to a point of its past",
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
    way = [[begin, m["images"], 1], [m["fsck"], m["end"], 1]]
    skipped = m["fsck"] - m["images"]
    on = lambda name, more=0: m[name] - begin + more
    return {
        "title": "The guest wipes its own disk",
        "panes": [
            {"name": "guest", "cast": "wipe-guest", "way": way},
            {"name": "host", "cast": "wipe-host", "way": way},
        ],
        "captions": [
            [0, "A file on the guest's disk, and the number of the shell's process."],
            [on("point"), "The point is taken while the guest runs. The hash is of its whole disk."],
            [on("wipe"), "The guest writes zeros over the disk it has mounted."],
            [on("gone"), "The file is gone, and the disk has another hash."],
            [on("rewind"), "The rewind. This one is held to compare every page of the memory\n"
                           "and every sector of the disk with the point; its times leave that out."],
            [on("again"), "The same shell in the same VMM process, and the file is there."],
            [m["fsck"] - begin - skipped,
             "The disk at the point and the disk after the rewind.\n"
             "e2fsck replays the journal, as after a power cut, and then finds nothing wrong."],
        ],
    }


def counters():
    def pane(name, side):
        said = events(f"counter-{side}-{side}")
        begin = next(at for at, text in said if "clock" in text)
        end = next(at for at, text in said if "median" in text)
        return {"name": name, "cast": f"counter-{side}-{side}", "way": [[begin, end, 1], [end, end + 4, 0]]}
    return {
        "title": "Back to the same point, as often as it goes",
        "panes": [pane("this work", "rewind"), pane("as Virtax v0.1.25 does it", "start")],
        "captions": [
            [0, "One runner, one side after the other, shown together in real time.\n"
                "A round: a 512 MiB Linux guest is at the point again and has written 16 pages."],
            [7.5, "A machine that was started is also ended in its round. Here the guest's work never\n"
                  "changes; in the README's run it does, six times: 741 against 32 a second."],
        ],
    }


def found():
    def crash(side):
        said = events(f"fuzz-{side}")
        begin = next(at for at, text in said if "clock" in text)
        at, text = next((at, text) for at, text in said if "crashed" in text)
        inputs = int(re.search(r"inputs +(\d+)", text)[1])
        return begin, at, inputs, float(re.search(r"clock +([\d.]+)", text)[1])
    begin, back, inputs, soon = crash("rewind")
    start, crashed, same, late = crash("start")
    assert inputs == same
    # Real time until the rewinding side is there and its caption is read.
    real, fast = back - begin + 6, 30
    there = real + (crashed - start - real) / fast
    return {
        "title": "What it is for: a fuzzer finds a bug of the Linux kernel again",
        "panes": [
            {"name": "this work", "cast": "fuzz-rewind",
             "way": [[begin, back, 1], [back, back + there + 7 - (back - begin), 0]]},
            {"name": "started from the point each time", "cast": "fuzz-start",
             "way": [[start, start + real, 1], [start + real, crashed, fast], [crashed, crashed + 7, 0]]},
        ],
        "captions": [
            [0, "Each input is a mutated squashfs image that a Linux 6.6 guest mounts and reads.\n"
                "Then the guest goes back to the point. One runner, the same seed on both sides."],
            [9, "The two sides ran one after the other and are shown together in real time.\n"
                "Both get the same inputs in the same order."],
            [back - begin, f"Input {inputs:,} crashes the kernel, after {soon:.1f} s. The bug is public and fixed:\n"
                           "be383effaee3, \u201cSquashfs: check the inode number is not the invalid value of zero\u201d."],
            [real, f"The other side goes on at {fast} times the speed; its clock is the real one.\n"
                   "Linux 6.6 with only that fix takes the same input without the crash."],
            [there, f"The same input, the same crash: {late:.1f} s against {soon:.1f} s. The bug is CVE-2024-26982.\n"
                    "Eight seeds were tried; four of them, this one too, crash on this bug first."],
        ],
    }


def known():
    m = marks("files")
    return {
        "title": "How it is known to be right",
        "panes": [
            {"name": "linux.csv, line by line", "cast": "proof", "clock": 0,
             "way": [[0, 558.46, 28]]},
            {"name": "the raw files in the repository", "cast": "files-files",
             "way": [[m["begin"], m["end"], 1]]},
        ],
        "captions": [
            [0, "7,200 of 7,200 rewinds of a Linux guest: 2,200 with every page, every saved field\n"
                "and every sector compared, then 5,000 without a comparison."],
            [m["mutation"] - m["begin"],
             "With the release of the written pages taken out, or the disk's way back,\n"
             "the same proof fails in its first round."],
            [m["suite"] - m["begin"], "The kernel module's own suite: 123 of 123 tests pass."],
        ],
    }


def end():
    return {
        "seconds": 9,
        "title": "Rewind in place for Virtax",
        "card": [
            (72, "accent", "github.com/0Smallcat0/virtax-rewind"),
            (46, "text", "Run a proof on a hosted runner, from a fork:"),
            (46, "text", "Actions  >  Rewind  >  Run workflow  >  proof: linux"),
            (40, "dim", "README.md has the measurements, each with its run and its raw files.\n"
                        "REWIND.md goes through every field: what puts it back, and what is refused."),
            (40, "dim", "Everything in this film ran on hosted GitHub runners.\n"
                        "On the branch film, film/README.md names the run of every scene."),
        ],
    }


FILM = [goes_back, wiped, counters, found, known, end]
