"""What a campaign said, as a recording for asciinema.

cast.py WORK OUT NAME... reads WORK/NAME.log of a campaign run with --say, whose
lines carry the time they were said at, and OUT/bugs.csv, and writes
OUT/NAME.cast. A crash is shown by the commit that mended it, which was found
after the campaign; one that no public commit has mended is left out.
"""

import csv
import json
import re
import sys
from pathlib import Path

work, out, *names = sys.argv[1:]
with open(Path(out) / "bugs.csv", encoding="utf-8", newline="") as file:
    bugs = {(row["name"], row["execution"]): row for row in csv.DictReader(file)}
for name in names:
    shown = []
    for line in (Path(work) / f"{name}.log").read_text(encoding="utf-8").splitlines():
        if at := re.match(r"\s*(\d+\.\d) s ", line):
            shown.append((float(at[1]), line))
        elif at := re.match(r"crash real=true execution=(\d+) seconds=(\S+) ", line):
            if bug := bugs.get((name, at[1])):
                words = f"CRASH at input {int(at[1]):,} in {bug['where']}\r\n  mended by {bug['fix'][:12]} {bug['subject']}"
                shown.append((float(at[2]), words))
    shown.sort(key=lambda line: line[0])
    with open(Path(out) / f"{name}.cast", "w", encoding="utf-8", newline="\n") as cast:
        print(json.dumps({"version": 2, "width": 100, "height": 30, "title": name}), file=cast)
        for at, line in shown:
            print(json.dumps([at, "o", line + "\r\n"], ensure_ascii=False), file=cast)
