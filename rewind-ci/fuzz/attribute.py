"""Finds for each crash the public commit that mended it.

attribute.py TARGET REPOSITORY COMMITS FUZZER WORK OUT NAME... [-- FLAGS]
reads the campaigns WORK/NAME.log and WORK/NAME/crash-*, made with the first of
COMMITS, a file with one of the target's commits on each line, and runs their
inputs with the target as it was after later ones. TARGET is the directory with
what the target needs: guest.sh REPOSITORY COMMIT OUTPUT [FIX] builds a guest,
and fixes.txt names the commits that a person chose after reading them.

An input that still crashes or hangs the last of COMMITS, at that place or at
another, is not public: it stays in WORK/private.txt. The others are halved down
to the commit that ended their crash. OUT gets a crash only when that commit is
one of fixes.txt, and when the first with nothing but that commit's change does
not have the crash. It says too whether the campaign had the same crash once
more in a machine started for it.
"""

import bisect
import csv
import re
import shutil
import subprocess
import sys
from pathlib import Path

words = sys.argv[1:]
flags = words[words.index("--") + 1 :] if "--" in words else []
target, repository, listed, fuzzer, work, out, *names = words[: len(words) - len(flags) - bool(flags)]
target, work, out = Path(target), Path(work), Path(out)
commits = Path(listed).read_text().split()
release = commits[0]
inputs = work / "inputs"
guests = work / "guests"


def number(text):
    return int(text, 16)


def functions(guest, crash):
    """The function that crashed and its next two callers, by their names."""
    table = []
    for line in subprocess.run(["nm", "-n", guest], check=True, capture_output=True, text=True).stdout.splitlines():
        at, kind, name = line.split(maxsplit=2) if line[0] != " " else ("0", "", "")
        if kind in ("t", "T"):
            table.append((number(at), name))
    failed = crash["vector"] == "256"
    # What a trace holds is where a call returns to, the instruction after it.
    calls = [number(at) - 1 for at in crash["trace"].split(", ") if at]
    places = calls[:3] if failed else [number(crash["rip"]), *calls[:2]]
    return [table[max(bisect.bisect(table, (at, "~")) - 1, 0)][1] for at in places]


CRASH = re.compile(
    r"file=(?P<file>\S+) ended=crash vector=(?P<vector>\d+) rip=0x(?P<rip>[0-9a-f]+) "
    r"address=0x[0-9a-f]+ trace=\[(?P<trace>[^]]*)\] words=(?P<words>.*)"
)
known = {}


def answers(commit, fix=None):
    """How the target at COMMIT ends each input: None, or where and how it crashes."""
    if (commit, fix) in known:
        return known[commit, fix]
    guest = guests / f"{commit}{'-' + fix if fix else ''}"
    built = subprocess.run(
        ["bash", target / "guest.sh", repository, commit, guest, *([fix] if fix else [])], capture_output=True, text=True
    )
    if built.returncode:
        with (work / "private.txt").open("a") as private:
            print("NOT BUILT", commit, fix, built.stdout, built.stderr, file=private)
        if not fix:
            sys.exit("the target does not build at a commit; the words are with the private results")
        known[commit, fix] = None
        return None
    ran = subprocess.run(
        ["sudo", fuzzer, "--guest", guest, *flags, "--reset", "replay", "--seeds", inputs, "--out", work / "replay"],
        capture_output=True, text=True,
    )  # fmt: skip
    (guests / f"{guest.name}.log").write_text(ran.stdout + ran.stderr)
    if ran.returncode:
        sys.exit("a replay failed; its words are with the private results")
    found = {file.name: None for file in inputs.iterdir()}
    for line in ran.stdout.splitlines():
        if crash := CRASH.search(line):
            found[crash["file"]] = (crash["vector"], *functions(guest, crash), crash["words"])
        elif "ended=hang" in line:
            found[line.split()[1].removeprefix("file=")] = ("hang",)
    known[commit, fix] = found
    return found


inputs.mkdir()
guests.mkdir(exist_ok=True)
crashes = {}
again = {}
for name in names:
    for line in (work / f"{name}.log").read_text().splitlines():
        if at := re.match(r"again execution=(\d+) same=(true|false)$", line):
            again[f"{name}-{at[1]}"] = "yes" if at[2] == "true" else "no"
        if at := re.match(r"crash real=true execution=(\d+) seconds=(\S+) ", line):
            file = f"{name}-{at[1]}"
            shutil.copy(work / name / f"crash-{at[1]}", inputs / file)
            crashes[file] = (name, int(at[1]), float(at[2]))
reviewed = {line.split()[0]: line.split(maxsplit=1)[1] for line in (target / "fixes.txt").read_text().splitlines()}
rows = []
with (work / "private.txt").open("a") as private:
    for file, (name, execution, seconds) in crashes.items():
        how = answers(release)[file]
        today = answers(commits[-1])[file]
        if how is None or today is not None:
            print("PRIVATE", file, how, "today:", today, file=private, flush=True)
            continue
        low, high = 0, len(commits) - 1
        while high - low > 1:
            middle = (low + high) // 2
            if answers(commits[middle])[file] == how:
                low = middle
            else:
                high = middle
        fix = commits[high]
        alone = answers(release, fix)
        ended = "does not apply" if alone is None else "yes" if alone[file] != how else "no"
        print("MENDED", file, how, fix, "alone:", ended, "then:", answers(fix)[file], file=private, flush=True)
        if fix in reviewed and ended == "yes":
            row = [name, execution, f"{seconds:.3f}", " < ".join(how[1:-1]), how[-1].strip('"'), again[file], fix, reviewed[fix]]
            rows.append(row)

# The first crash of each campaign that a commit mended.
rows.sort(key=lambda row: (row[0], row[1]))
taken = set()
with (out / "bugs.csv").open("w", newline="") as file:
    table = csv.writer(file, lineterminator="\n")
    table.writerow(["name", "execution", "seconds", "where", "words", "again", "fix", "subject"])
    for row in rows:
        if (row[0], row[6]) not in taken:
            taken.add((row[0], row[6]))
            table.writerow(row)
            print("found again:", *row)
