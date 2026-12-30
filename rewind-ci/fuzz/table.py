"""The tables of FUZZER.md, out of the raw files of a run.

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
    if seconds < 1:
        return f"{seconds:.2f} s"
    return f"{seconds:.1f} s" if seconds < 100 else f"{seconds / 60:.1f} min"


runs = defaultdict(dict)
for row in rows("campaign.csv"):
    runs[row["way"]][row["seed"]] = row
bugs = defaultdict(lambda: defaultdict(dict))
again = defaultdict(list)
subjects = {}
for row in rows("bugs.csv"):
    subjects[row["fix"]] = row["subject"]
    again[row["way"]].append(row["again"] == "yes")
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
    ("The first 10 s without the hangs", "first_ended_per_second"),
    ("The whole run without the hangs", "ended_per_second"),
    ("Inputs", "executions"),
    ("Of these hung", "hangs"),
    ("Seconds waited for them", "hung_seconds"),
    ("Pages written by an input", "pages"),
    ("Edges reached", "edges"),
]:
    counted = {way: [float(row[key]) for row in runs[way].values()] for way in ways}
    line(what, [spread(counted[way]) if any(counted[way]) or key != "pages" else "–" for way in ways])
if ways == ["rewind", "start"]:
    print("\n| Rewinding against starting, each seed on its own runner | Times as many inputs a second |\n| --- | ---: |")
    # From the inputs and seconds themselves: the rates in the file are rounded.
    ended = lambda row: (float(row["executions"]) - float(row["hangs"])) / (float(row["seconds"]) - float(row["hung_seconds"]))
    for what, rate in [("The whole run", lambda row: float(row["executions"]) / float(row["seconds"])), ("The whole run without the hangs", ended)]:
        factors = [rate(row) / rate(runs["start"][seed]) for seed, row in runs["rewind"].items()]
        line(what, [spread(factors, "{:.1f}".format)])

# The parts of one input are of one seed's run, for medians of many do not add
# up. The last line has its own clock: the parts can miss some of it.
middle = {way: sorted(runs[way].values(), key=lambda row: float(row["per_second"]))[len(runs[way]) // 2] for way in ways}
print("\n| One input of the middle seed, µs |", heads, "|\n| --- |", " | ".join(["---:"] * len(ways)), "|")
parts = [
    ("Choosing the input", "choose_us"),
    ("The way back", "back_us"),
    ("The guest runs the input", "guest_us"),
    ("Its page faults, by the host", "faults_us"),
    ("Reading what it reached", "read_us"),
    ("Taking the old machine down", "clear_us"),
    ("Judging what it did", "judge_us"),
]
for what, key in parts:
    line(what, [f"{float(middle[way][key]):,.0f}" for way in ways])
line("Together", [f"{sum(float(middle[way][key]) for _, key in parts):,.0f}" for way in ways])
measured = {way: 1e6 * float(middle[way]["seconds"]) / float(middle[way]["executions"]) for way in ways}
line("Measured: the whole run, by input", [f"{measured[way]:,.0f}" for way in ways])
line("Not accounted for", [f"{measured[way] - sum(float(middle[way][key]) for _, key in parts):,.1f}" for way in ways])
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
print("\n| Crashes tried again from a fresh guest | Of this table, came again | All others that did not |\n| --- | ---: | ---: |")
for way in ways:
    others = sum(int(row["lost"]) for row in runs[way].values()) - again[way].count(False)
    line(called[way], [f"{sum(again[way])} of {len(again[way])}", str(others)])
