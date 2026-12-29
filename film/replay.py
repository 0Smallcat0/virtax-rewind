#!/usr/bin/env python3
"""Makes film/casts/proof.cast from the raw file of the proof with the Linux
guest: one line for each rewind, at the time the proof noted for it."""
import csv
import json
import os

HERE = os.path.dirname(os.path.abspath(__file__))
SAYS = {"whole": "compared", "wiped": "compared, wiped", "slow": "compared, held IO", "plain": "not compared"}
names = "round phase fresh pages pause memory devices processors resume goes_on lag since".split()
with open(os.path.join(HERE, "../results/linux-52402672197/linux.csv")) as file:
    rows = [dict(zip(names, row)) for row in csv.reader(file)]
with open(os.path.join(HERE, "casts/proof.cast"), "w", newline="\n") as file:
    file.write(json.dumps({"version": 2, "width": 50, "height": 20, "title": "proof"}) + "\n")
    file.write(json.dumps([0, "o", "\x1b[?25l"]) + "\n")
    for row in rows:
        spent = sum(int(row[n]) for n in ("pause", "memory", "devices", "processors", "resume")) / 1e6
        text = f"\r\n{int(row['round']):5} {int(row['pages']):6} pages {spent:6.1f} ms  {SAYS[row['phase']]}"
        file.write(json.dumps([round(int(row["since"]) / 1e9, 4), "o", text]) + "\n")
print(len(rows), "rewinds")
