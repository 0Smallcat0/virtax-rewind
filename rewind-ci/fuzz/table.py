"""The tables of the README, out of the raw files of a run.

table.py DIRECTORY reads campaign.csv and bugs.csv of every seed below it. The
pages of a started machine are not counted, and a dash says so.
"""

import csv
import statistics
import sys
from collections import defaultdict
from pathlib import Path

sys.stdout.reconfigure(encoding="utf-8", newline="\n")
called = {"rewind": "Rewind in place", "lazy": "Rewind when needed", "start": "A machine started"}


def rows(name):
    for path in sorted(Path(sys.argv[1]).rglob(name)):
        with open(path, encoding="utf-8") as file:
            for row in csv.DictReader(file):
                _, _, row["way"], row["seed"] = row["name"].split("-")
                yield row


def spread(numbers, form="{:,.0f}".format):
    low, middle, high = (form(at(numbers)) for at in (min, statistics.median, max))
    return f"{middle} ({low} to {high})" if len(numbers) > 1 else middle


def time(seconds):
    if seconds is None:
        return "not found"
    return f"{seconds:.1f} s" if seconds < 100 else f"{seconds / 60:.1f} min"


runs = defaultdict(dict)
for row in rows("campaign.csv"):
    runs[row["way"]][row["seed"]] = row
bugs = defaultdict(lambda: defaultdict(dict))
subjects = {}
for row in rows("bugs.csv"):
    subjects[row["fix"]] = row["subject"]
    first = bugs[row["fix"]][row["way"]]
    if row["seed"] not in first or float(row["seconds"]) < first[row["seed"]]:
        first[row["seed"]] = float(row["seconds"])
ways = list(runs)
heads = " | ".join(called[way] for way in ways)

print("| Median (lowest to highest) of the seeds |", heads, "|\n| --- |", " | ".join(["---:"] * len(ways)), "|")


def line(what, cells):
    print(f"| {what} |", " | ".join(cells), "|")


for what, key in [
    ("Inputs a second, first 10 s", "first_per_second"),
    ("Inputs a second, whole run", "per_second"),
    ("Inputs", "executions"),
    ("Pages written by an input", "pages"),
    ("Edges reached", "edges"),
]:
    counted = {way: [float(row[key]) for row in runs[way].values()] for way in ways}
    line(what, [spread(counted[way]) if any(counted[way]) else "–" for way in ways])

# The parts of one input add up in one seed's run, not in medians of many.
middle = {way: sorted(runs[way].values(), key=lambda row: float(row["per_second"]))[len(runs[way]) // 2] for way in ways}
print("\n| One input of the middle seed, µs |", heads, "|\n| --- |", " | ".join(["---:"] * len(ways)), "|")
parts = [
    ("The way back", "back_us"),
    ("The guest runs the input", "guest_us"),
    ("Its page faults, by the host", "faults_us"),
    ("Reading what it reached", "read_us"),
    ("Taking the old machine down", "clear_us"),
    ("Choosing the next input", "choose_us"),
]
for what, key in parts:
    line(what, [f"{float(middle[way][key]):,.0f}" for way in ways])
line("Together", [f"{sum(float(middle[way][key]) for _, key in parts):,.0f}" for way in ways])
line("Measured: the whole run, by input", [f"{1e6 * float(middle[way]['seconds']) / float(middle[way]['executions']):,.0f}" for way in ways])
firsts = {
    way: {seed: min((first[way][seed] for first in bugs.values() if seed in first[way]), default=None) for seed in runs[way]}
    for way in ways
}
print("\n| Until the first bug, seed |", " | ".join(sorted(runs[ways[0]])), "|\n| --- |", "---: |" * len(runs[ways[0]]))
for way in ways:
    print(f"| {called[way]} |", " | ".join(time(at) for _, at in sorted(firsts[way].items())), "|")
print("\n| Fix | Its words |", " | ".join(f"{called[way]}: seeds | after" for way in ways), "|\n| --- | --- |", "---: | ---: |" * len(ways))
for fix, first in sorted(bugs.items(), key=lambda bug: (-len(bug[1][ways[0]]), statistics.median(bug[1][ways[0]].values() or [1e9]))):
    cells = [f"{len(first[way])} | {spread(first[way].values(), time) if first[way] else ''}" for way in ways]
    print(f"| {fix[:12]} | {subjects[fix]} |", " | ".join(cells), "|")
