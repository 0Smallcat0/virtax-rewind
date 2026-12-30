# The film

Every terminal in it is a recording made on a hosted GitHub runner, or the raw
file of a run played at the times it holds. No number is written by hand:
`figures.py` works each out of the files in `results/` that the tables of the
main README are made of, and the render prints them all beside what the README
says.

- `record.py` types into terminals and keeps what they print with its times
  ([asciicast](https://docs.asciinema.org/manual/asciicast/v2/) files in `casts/`).
- `replay.py` makes such recordings out of the raw files of a run.
- `scenes.py` says which part is shown with which caption, `render.py` draws it.

| Scene | Made of |
| --- | --- |
| `vx machine rewind`, on a real server, to any point it keeps | `results/machine-demo-RUN/demo-1.cast`, `results/machine-points-RUN/machine-points.csv`, `results/machine-across-RUN/machine-across.csv` and `results/machine-rate-RUN/machine-rate.csv` |
| A running Linux guest goes back to a point (only in the cut without the first scene) | `casts/ticks-*`, run [52425839855](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52425839855) |
| The guest wipes its own disk | `casts/wipe-*`, run [52755446964](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52755446964) |
| Back to the same point, as often as it goes | `results/rate-RUN/rate.csv`, its rounds with 16 pages |
| A fuzzer finds a bug of the Linux kernel again | `results/fuzz-film-RUN/` or `results/fuzz-linux-RUN/`: the recordings, `bugs.csv` and `campaign.csv` |
| How it is known to be right | `results/linux-RUN/`, `results/suite-RUN/`, `results/machine-load-RUN/` |

RUN is the first run of its kind that the README links and that has the file,
and the newest if it links none. Each scene shows its run at the top right, and
the last picture lists all of them.

What is not shown as it ran:

- Side by side means one after the other on one runner, drawn together. The rate
  run took the two ways and the numbers of pages by turns; the film puts the
  rounds of one way with 16 pages one after the other, each as long as it took.
- The line with the points under the shop's terminal is drawn. It follows the
  recording: a point stands there once `vx point wait` has said so, and the
  machine moves when `vx machine rewind` has answered.
- The picture is held where a caption needs longer to be read than the recording
  lasts. The times on the picture are those of the recording.
- In the scene with the wiped disk the seconds in which the VMM ends and its
  files are laid out for `sha256sum` and `e2fsck` are cut. The cut that begins
  with `vx machine rewind` ends that scene before these two.
- Parts that run faster than they did say so above the terminal.

To draw the film again, run the workflow Rewind on this branch with the proof
`film`. Its field `film` takes words, all of them optional: `without-machine`
for the cut without `vx machine rewind`, `from=BRANCH` for the README and the
results of another branch than main, `KIND=RUN` for a certain run, such as
`rate=52402574236` or `fuzz=52435438729`, and `seed=N` for the fuzzer's seed. `film-takes` records the shells of `casts/` again.
