#!/usr/bin/env python3
"""Makes recordings out of the raw files of the runs: every line stands at the
time the file has for it. They go to film/made/, before the film is drawn."""
import csv
import json
import os
import re
import textwrap

import figures

HERE = figures.HERE
MADE = os.path.join(HERE, "made")
COLUMNS = 50
# Bugs by the commit that mended them.
KNOWN_AS = {"be383effaee3": "CVE-2024-26982"}


def write(name, columns, rows, events):
    with open(os.path.join(MADE, name + ".cast"), "w", encoding="utf-8", newline="\n") as file:
        file.write(json.dumps({"version": 2, "width": columns, "height": rows, "title": name}) + "\n")
        for at, text in events:
            file.write(json.dumps([round(at, 5), "o", text]) + "\n")


def proof():
    """One line for each rewind of the proof with the Linux guest."""
    says = {"whole": "compared", "wiped": "compared, wiped", "slow": "compared, held IO", "plain": "not compared"}
    names = "round phase fresh pages pause memory devices processors resume goes_on lag since".split()
    events = [(0, "\x1b[?25l")]
    for row in linux().rows("linux.csv", names):
        spent = sum(int(row[n]) for n in ("pause", "memory", "devices", "processors", "resume")) / 1e6
        text = f"\r\n{int(row['round']):5} {int(row['pages']):6} pages {spent:6.1f} ms  {says[row['phase']]}"
        events.append((int(row["since"]) / 1e9, text))
    write("proof", COLUMNS, 20, events)


def linux():
    return figures.run("linux", "linux.csv")


def counters(rate):
    """The rounds of the rate run with the fewest pages, one after the other.
    The run took the two ways by turns; here those of one way follow each other."""
    pages = rate.pages[0]
    for side in ("rewind", "start"):
        took = 0.0
        events = [(0, "\x1b[2J\x1b[?25l\x1b[2;1H rounds\x1b[4;1H seconds\x1b[6;1H rounds a second")]
        for n, one in enumerate(rate.times(side, pages, "wrote"), 1):
            took += one
            events.append((took, f"\x1b[2;18H{n:6}\x1b[4;18H{took:6.2f}\x1b[6;18H\x1b[32m{n / took:6.0f}\x1b[0m"))
        write(f"rate-{side}", 25, 8, events)


def side(row):
    """The way and the seed of a campaign, out of its name."""
    found = re.search(r"-(rewind|start)-(\d+)$", row["name"])
    return found.groups() if found else (None, None)


def bug():
    """The crash the film shows, as found both ways on one runner, and its run:
    with a seed that has recordings, the one the README has the times of, or
    else the bug with a name of its own and the lowest seed."""
    pairs = {}
    for at, run in enumerate(figures.fuzz_runs()):
        for row in run.rows("bugs.csv"):
            way, seed = side(row)
            if row.get("again") == "no":  # not once more in a machine started for it
                continue
            if way and seed == figures.FORCED.get("seed", seed) and os.path.exists(run.file(row["name"] + ".cast")):
                pair = pairs.setdefault((int(seed), int(row["execution"]), row["fix"], at), (run, {}))[1]
                pair.setdefault(way, row)

    def rank(key):
        times = [float(row["seconds"]) for row in pairs[key][1].values()]
        told = all(any(figures.in_readme(f"{t:.{n}f} s") for n in (0, 1, 2)) for t in times)
        return not told, key[2][:12] not in KNOWN_AS, key
    return pairs[min((key for key in pairs if len(pairs[key][1]) == 2), key=rank)]


def fuzz():
    """The recordings of the fuzzer's campaigns, their long lines broken
    between words for the narrower picture."""
    run, pair = bug()
    for way, row in pair.items():
        events = []
        for at, _, text in figures.cast(run.file(row["name"] + ".cast"))[1]:
            lines = []
            for line in text.rstrip().split("\r\n"):
                line = re.sub(r"^   ", "", line)
                if len(line) > COLUMNS and line.endswith(" edges"):  # a longer time: less room before it
                    line = line.lstrip().rjust(COLUMNS)
                inner = " " * (len(line) - len(line.lstrip()) + 2)
                lines += textwrap.wrap(line, COLUMNS, subsequent_indent=inner, drop_whitespace=True,
                                       initial_indent="") if len(line) > COLUMNS else [line]
            shown = "\r\n".join(lines)
            if "CRASH" in shown:
                shown = f"\x1b[31m{shown}\x1b[0m"
            events.append((at, "\r\n" + shown))
        write(f"fuzz-{way}", COLUMNS, 18, [(0, "\x1b[?25l"), *events])


def demo():
    """The shop, from its first line on: what the setting up said is left out."""
    run = figures.run("machine-demo", "demo-1.cast")
    head, events = figures.cast(run.file("demo-1.cast"))
    begin = next(i for i, event in enumerate(events) if "# A shop" in event[2])
    write("demo", 96, 17, [(at, text) for at, _, text in events[begin:]])


def files():
    """What film/record.py is to type into a shell: the raw files' own words."""
    run, suite = linux(), figures.run("suite", "suite-tree-1.log")
    cuts = figures.run("linux", "no-release.log")
    names = ["round", "phase"]
    rows = run.rows("linux.csv", names)
    plain = sum(r["phase"] == "plain" for r in rows)
    take = f'''terminals = {{"files": ("PS1='$ ' exec bash --norc --noprofile -i", {COLUMNS}, 20)}}


def asked(command, answer, pause):
    return [("files", "type", command), ("files", "wait", answer + r"[\\s\\S]*\\$ ", 10), ("-", "sleep", pause)]


steps = [
    ("files", "start"),
    ("files", "wait", r"\\$ ", 10),
    ("files", "type", "cd {run.path}"),
    ("files", "type", "clear"),
    ("-", "sleep", 0.5),
    ("-", "mark", "begin"),
    *asked("grep -vc plain linux.csv", "{len(rows) - plain}", 1),
    *asked("grep -c plain linux.csv", "{plain}", 1.5),
    ("-", "mark", "mutation"),
    *asked("cd ../{os.path.basename(cuts.path)}", "", 0.2),
    *asked("grep -o '.* differ in round 1' no-release.log", "pages", 1),
    *asked("grep -o '.* differs in round 1' no-disk.log", "disk", 2),
    ("-", "mark", "suite"),
    *asked("cd ../{os.path.basename(suite.path)}", "", 0.2),
    *asked("grep -o '[1-9][0-9]* passed; . failed' suite-tree-1.log | tail -n 1", "passed", 3.5),
    MACHINE
    ("-", "mark", "end"),
]
'''
    load = figures.WITH_MACHINE and figures.run("machine-load", "machine-load.txt")
    take = take.replace("    MACHINE\n", f'''    ("-", "mark", "load"),
    *asked("cd ../{os.path.basename(load.path)}", "", 0.2),
    *asked("head -n 1 machine-load.txt", "none missed", 4.5),
''' if load else "")
    if cuts.path == run.path:
        take = take.replace(f'    *asked("cd ../{os.path.basename(cuts.path)}", "", 0.2),\n', "", 1)
    with open(os.path.join(MADE, "files.py"), "w", encoding="utf-8", newline="\n") as file:
        file.write(take)


if __name__ == "__main__":
    os.makedirs(MADE, exist_ok=True)
    counters(figures.Rate())
    proof()
    fuzz()
    files()
    if figures.WITH_MACHINE:
        demo()
