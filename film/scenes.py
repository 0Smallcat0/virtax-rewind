"""The scenes of the film, in order. Each is a function, so that one can be
swapped or left out alone. Times are taken from the marks of the takes."""
import json
import os

HERE = os.path.dirname(os.path.abspath(__file__))


def marks(take):
    with open(os.path.join(HERE, "casts", take + "-marks.json")) as file:
        return {name: at for at, name in json.load(file)}


def goes_back():
    m = marks("ticks")
    way = [[m["begin"], m["end"], 1]]
    point, first = m["point"] - m["begin"], m["rewind"] - m["begin"]
    return {
        "name": "goes_back",
        "title": "A running Linux guest goes back to a point of its past",
        "panes": [
            {"name": "guest: its shell, over vsock", "cast": "ticks-guest", "way": way},
            {"name": "host: the VMM the guest runs in", "cast": "ticks-host", "way": way},
        ],
        "captions": [
            [0, "Virtax goes back to a point by starting a new machine from it.\n"
                "Here the guest goes back in the machine it runs in."],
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
        "name": "wiped",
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
                           "and every sector of the disk with the point."],
            [on("again"), "The same shell in the same VMM process, and the file is there."],
            [m["fsck"] - begin - skipped,
             "The disk at the point and the disk after the rewind.\n"
             "e2fsck replays the journal, as after a power cut, and then finds nothing wrong."],
        ],
    }


def counters():
    def pane(name, side):
        with open(os.path.join(HERE, "casts", f"counter-{side}.cast")) as file:
            next(file)
            events = [json.loads(line) for line in file]
        begin = next(at for at, _, text in events if "clock" in text)
        return {"name": name, "cast": f"counter-{side}", "way": [[begin, begin + 15, 1]]}
    return {
        "name": "counters",
        "title": "Back to the same point, as often as it goes",
        "panes": [pane("this work", "rewind"), pane("as Virtax v0.1.25 does it", "start")],
        "captions": [
            [0, "One runner, one side after the other, shown together in real time.\n"
                "A round: a 512 MiB Linux guest is at the point again and has written 16 pages."],
            [8, "A machine that was started is also ended in its round.\n"
                "The README's run (52402574236): 741 against 32 a second."],
        ],
    }


def known():
    m = marks("files")
    return {
        "name": "known",
        "title": "How it is known to be right",
        "panes": [
            {"name": "the proof's rewinds", "cast": "proof", "clock": 0,
             "way": [[0, 558.46, 32]]},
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
        "name": "end",
        "seconds": 9,
        "title": "Rewind in place for Virtax",
        "card": [
            (54, "accent", "github.com/0Smallcat0/virtax-rewind"),
            (40, "text", "Run a proof on a hosted runner, from a fork:"),
            (40, "text", "Actions  >  Rewind  >  Run workflow  >  proof: linux"),
            (36, "dim", "README.md has every number with its run and its raw files.\n"
                        "REWIND.md goes through every field: what puts it back, and what is refused."),
            (36, "dim", "Every terminal in this film was recorded on a hosted GitHub runner.\n"
                        "film/ has the recordings and draws the film again."),
        ],
    }


def scenes():
    return [goes_back(), wiped(), counters(), known(), end()]
