"""The tables of the README, out of the raw files of a run.

table.py DIRECTORY reads campaign.csv and bugs.csv of every seed below it.
"""

import csv
import statistics
import sys
from collections import defaultdict
from pathlib import Path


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

print("| Median (lowest to highest) of the seeds |", " | ".join(ways), "|\n| --- |", " | ".join(["---:"] * len(ways)), "|")
for what, key in [
    ("Inputs a second", "per_second"),
    ("Inputs", "executions"),
    ("Way back, µs", "back_us"),
    ("The input itself, µs", "run_us"),
    ("Taking the old machine down, µs", "clear_us"),
    ("Pages written by an input", "pages"),
    ("Edges reached", "edges"),
]:
    print(f"| {what} |", " | ".join(spread([float(row[key]) for row in runs[way].values()]) for way in ways), "|")
firsts = {
    way: {seed: min((first[way][seed] for first in bugs.values() if seed in first[way]), default=None) for seed in runs[way]}
    for way in ways
}
print("\n| Until the first bug, seed |", " | ".join(sorted(runs[ways[0]])), "|\n| --- |", "---: |" * len(runs[ways[0]]))
for way in ways:
    print(f"| {way} |", " | ".join(time(at) for _, at in sorted(firsts[way].items())), "|")
print("\n| Fix | Its words |", " | ".join(f"{way}: seeds | after" for way in ways), "|\n| --- | --- |", "---: | ---: |" * len(ways))
for fix, first in sorted(bugs.items(), key=lambda bug: (-len(bug[1][ways[0]]), statistics.median(bug[1][ways[0]].values() or [1e9]))):
    cells = [f"{len(first[way])} | {spread(first[way].values(), time) if first[way] else ''}" for way in ways]
    print(f"| {fix[:12]} | {subjects[fix]} |", " | ".join(cells), "|")
