"""Every number of the film, worked out of the raw files in results/ that the
README's tables are made of. Nothing here or in scenes.py holds one itself.

A kind of run is a directory results/KIND-RUN. The one taken is
  1. what FILM_RUNS names ("rate=123 machine-demo=456"), if it does;
  2. the first that the README links and that has the file asked for;
  3. the one with the highest number, if the README links none.
The fuzzer's may be called fuzz-film or fuzz-linux, and hold a directory for
each seed (seed-N); "fuzz=RUN" and "seed=N" choose among them.
README and results are read in FILM_FROM: film/render.sh puts those of main
there, and beside them the runs that only this branch has."""
import csv
import functools
import glob
import json
import os
import re
import statistics

HERE = os.path.dirname(os.path.abspath(__file__))
FROM = os.environ.get("FILM_FROM") or os.path.dirname(HERE)
FORCED = dict(pair.split("=") for pair in os.environ.get("FILM_RUNS", "").split())
# The other cut has nothing of `vx machine rewind`.
WITH_MACHINE = os.environ.get("FILM_CUT") != "without-machine"
SHOWN = []


def read(path):
    with open(path, encoding="utf-8", errors="replace") as file:
        return file.read()


@functools.cache
def documents():
    """The README, then what else on the branch has numbers of this work."""
    paths = ["README.md", "REWIND.md", "SESSION.md", "FUZZER.md", "fuzz/README.md", "rewind-ci/fuzz/README.md"]
    return [read(os.path.join(FROM, p)) for p in paths if os.path.exists(os.path.join(FROM, p))]


@functools.cache
def plain():
    """The README alone, without bold, code and links, as a reader sees it."""
    words = documents()[0]
    words = re.sub(r"\]\([^)]*\)", "", words)
    return re.sub(r"\s+", " ", re.sub(r"[*`\[\]]", "", words))


class Run:
    def __init__(self, kind, number, path, linked, sub=""):
        self.kind, self.number, self.path, self.linked = kind, number, path, linked
        self.sub = sub and sub + "/"

    def file(self, name):
        return os.path.join(self.path, name)

    def name(self, name):
        return f"results/{self.kind}-{self.number}/{self.sub}{name}"

    def rows(self, name, names=None):
        with open(self.file(name), encoding="utf-8", newline="") as file:
            return list(csv.DictReader(file, names))

    @property
    def cpu(self):
        model = re.search(r"Model name: +(.*)", read(self.file("host.txt")))[1]
        model = re.sub(r"\((R|TM)\)|CPU|Processor|Platinum|\d+-Core|@.*", "", model)
        return " ".join(model.replace("Intel", "").split())


@functools.cache
def run(kind, needs):
    there = {}
    for path in glob.glob(os.path.join(FROM, "results", f"{kind}-*")):
        number = os.path.basename(path)[len(kind) + 1:]
        if number.isdigit() and glob.glob(os.path.join(path, needs)):
            there[number] = path
    linked = [n for text in documents() for n in re.findall(rf"results/{kind}-(\d+)\b", text) if n in there]
    if kind in FORCED:
        number = FORCED[kind]
        assert number in there, f"FILM_RUNS: no results/{kind}-{number} with {needs}"
    elif linked:
        number = linked[0]
    elif there:
        number = max(there, key=int)
    else:
        return None
    return Run(kind, number, there[number], number in linked)


def fuzz_runs():
    """The fuzzer's run, as one Run for each directory of it with recordings:
    its own, or those of its seeds."""
    there = {}
    for path in glob.glob(os.path.join(FROM, "results", "fuzz-*")):
        kind, number = re.fullmatch(r"(.*?)-?(\d*)", os.path.basename(path)).groups()
        if kind not in ("fuzz-film", "fuzz-linux") or not number:
            continue
        for sub in ["", *sorted(os.path.basename(d) for d in glob.glob(os.path.join(path, "seed-*")))]:
            inside = os.path.join(path, sub) if sub else path
            if glob.glob(os.path.join(inside, "*.cast")) and os.path.exists(os.path.join(inside, "bugs.csv")):
                there.setdefault(number, []).append((kind, sub, inside))
    linked = [n for text in documents() for n in re.findall(r"results/fuzz-(?:film|linux)-(\d+)\b", text) if n in there]
    number = FORCED.get("fuzz") or (linked or sorted(there, key=int)[-1:] or [None])[0]
    assert number in there, f"no recordings of the fuzzer's run {number}"
    return [Run(kind, number, inside, number in linked, sub) for kind, sub, inside in there[number]]


def fuzz_times():
    """How many times the inputs a second the fuzzer has with the rewind: the
    median of each seed's own ratio, over all seeds of the run shown."""
    ratios = []
    for path in sorted(glob.glob(os.path.join(os.path.dirname(fuzz_runs()[0].path), "seed-*", "campaign.csv"))):
        speed = {}
        with open(path, encoding="utf-8", newline="") as file:
            for row in csv.DictReader(file):
                speed["-start-" in row["name"]] = int(row["executions"]) / float(row["seconds"])
        ratios.append(speed[False] / speed[True])
    return len(ratios), f"{statistics.median(ratios):.1f}", f"{min(ratios):.1f} to {max(ratios):.1f}"


def in_readme(words):
    """Whether the README has these words, and not only as a part of others."""
    return bool(re.search(r"(?<![\w.,])" + re.escape(words) + r"(?![\w]|[.,]\d)", plain()))


def shown(where, what, value, run, file, readme=None):
    """Notes a number of the picture, for the table beside the film. `readme`
    is how the README writes it, None if it is not a number of the README."""
    row = (where, what, str(value), run.name(file), readme, None if readme is None else in_readme(readme))
    if row not in SHOWN:
        SHOWN.append(row)
    return value


def table():
    lines = ["scene | what | in the film | file | in the README"]
    for where, what, value, file, readme, there in SHOWN:
        says = "not a number of the README" if readme is None else f"yes: {readme}" if there else f"NOT THERE: {readme}"
        lines.append(f"{where} | {what} | {value} | {file} | {says}")
    return "\n".join(lines) + "\n"


# The rate run -------------------------------------------------------------

class Rate:
    """rate.csv: rounds by turns, for each number of pages and each way."""

    def __init__(self):
        self.run = run("rate", "rate.csv")
        self.rounds = {}
        for row in self.run.rows("rate.csv"):
            self.rounds.setdefault((row["side"], int(row["pages"])), []).append(row)
        self.pages = sorted({pages for _, pages in self.rounds})
        self.ways = {"rewind": self.row("rewind", "wrote"), "start": self.row("start", "wrote")}

    def times(self, side, pages, until):
        """What each round took: until its pages are written, or its disk has
        answered as well; a machine that was started is ended in its round."""
        return [(int(r[until]) + int(r["end"])) / 1e9 for r in self.rounds[side, pages]]

    def row(self, side, until):
        return [f"{len(t) / sum(t):.0f}" for t in (self.times(side, p, until) for p in self.pages)]

    def note(self, where):
        """The README has the fewest pages only; SESSION.md has the others."""
        fast, slow = self.ways["rewind"][0], self.ways["start"][0]
        for words, value in (("rewind in place", fast), ("a machine started", slow)):
            shown(where, f"rounds a second, {words}, {self.pages[0]} pages", value, self.run, "rate.csv",
                  f"{fast} times a second against {slow}")


# A machine on a server ----------------------------------------------------

def p95(values):
    values = sorted(values)
    return values[max(0, -(-95 * len(values) // 100) - 1)]


class MachineRate:
    """machine-rate.csv: from the command to the right answer, both ways."""

    def __init__(self):
        self.run = run("machine-rate", "machine-rate.csv")
        rows = self.run.rows("machine-rate.csv")
        self.ways = sorted({r["way"] for r in rows})
        self.mib = min(int(r["written_mib"]) for r in rows)
        self.took = {way: [float(r["answers_ms"]) for r in rows
                           if r["way"] == way and int(r["written_mib"]) == self.mib] for way in self.ways}
        self.times = len(self.took["rewind"])
        # The new machine's disk copied before the clock runs: shown as soon as the README has it.
        self.with_ready = "ready" in self.ways and in_readme(self.words("ready"))

    def words(self, way):
        return f"{self.median(way)} ({p95(self.took[way]):.1f})"

    def note(self, where):
        ways = {"rewind": "vx machine rewind", "start": "a machine from the point"}
        if self.with_ready:
            ways["ready"] = "a machine from the point, its disk copied beforehand"
        for way, words in ways.items():
            shown(where, f"median ms to the right answer, {words}, {self.mib} MiB written", self.median(way), self.run,
                  "machine-rate.csv", self.words(way))
        for way in set(self.ways) - set(ways):
            shown(where, f"NOT SHOWN: a way called {way}", f"{statistics.median(self.took[way]):.1f}", self.run,
                  "machine-rate.csv")
        shown(where, "rounds of each way", self.times, self.run, "machine-rate.csv", f"{self.times} times each")

    def median(self, way):
        return f"{statistics.median(self.took[way]):.1f}"


class Points:
    """machine-points.csv, jumps among the points of one machine; and
    machine-across.csv, jumps to a point of another machine of its tree."""

    def __init__(self):
        self.run, self.other = run("machine-points", "machine-points.csv"), run("machine-across", "machine-across.csv")
        rows = self.run.rows("machine-points.csv")
        self.jumps = len(rows)
        self.points = len({row[end] for row in rows for end in ("from", "to")})
        # 126.502 ms, which the README has as 126.
        self.median = str(int(statistics.median(float(row["answers_ms"]) for row in rows)))
        far = {}
        for row in self.other.rows("machine-across.csv"):
            if row["way"] == "across" and row["memory_mib"] == row["disk_mib"]:
                far.setdefault(int(row["memory_mib"]), []).append(float(row["answers_ms"]))
        self.far = {mib: f"{statistics.median(far[mib]):.0f}" for mib in (min(far), max(far))}

    def note(self, where):
        shown(where, "jumps among the points of a machine", self.jumps, self.run, "machine-points.csv",
              f"{self.jumps} of {self.jumps}")
        shown(where, "points", self.points, self.run, "machine-points.csv", "five points")
        shown(where, "median ms to the right answer after such a jump", self.median, self.run, "machine-points.csv",
              f"{self.median} ms in the median")
        (near, soon), (much, late) = self.far.items()
        for mib, ms in self.far.items():
            shown(where, f"median ms to another machine's point, {mib} MiB of memory and of disk between", ms, self.other,
                  "machine-across.csv", f"{soon} ms with {near} MiB, {late} with {much}")

    def caption(self):
        assert self.points == 5
        (near, soon), (much, late) = self.far.items()
        return (f"Among five points, {self.jumps} of {self.jumps} jumps were right: {self.median} ms to the right answer in the\n"
                f"median. To a point of another machine of its tree: {soon} ms with {near} MiB of memory\n"
                f"and of disk between the two, {late} ms with {much}.")


def cast(path):
    with open(path, encoding="utf-8") as file:
        head = json.loads(file.readline())
        return head, [json.loads(line) for line in file if line.strip()]
