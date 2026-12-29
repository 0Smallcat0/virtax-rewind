# The film

Every terminal in it is a recording made on a hosted GitHub runner. `record.py`
types into terminals and keeps what they print with its times
([asciicast](https://docs.asciinema.org/manual/asciicast/v2/) files in
`casts/`), `render.py` plays the recordings and draws the pictures, and
`scenes.py` says which part is shown with which caption.

| Scene | Recorded in |
| --- | --- |
| A running Linux guest goes back | [52425839855](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52425839855), AMD EPYC 7763 |
| The guest wipes its own disk | [52427777257](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52427777257), AMD EPYC 9V74 |
| Back to the same point, as often as it goes | [52425839855](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52425839855), AMD EPYC 7763 |
| The fuzzer finds a bug again | [52426194572](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52426194572), Xeon Platinum 8573C |
| How it is known to be right | the files of [52402672197](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52402672197) and [52408674124](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52408674124) in `results/`, read in 52425839855 |

What is not shown as it ran:

- Side by side means one after the other on one runner, drawn together.
- In the second scene the seconds in which the VMM ends and its files are laid
  out for `sha256sum` and `e2fsck` are cut.
- The fuzzer's other side runs at 30 times the speed after 23.5 s, and the
  lines of `linux.csv` at 28 times; both say so.

The counters give 917 rewinds a second where the main README has 741. There the
guest's work changes six times and the first rounds after a change are slow;
here it never changes. The medians, 1.09 and 1.0 ms, are of the same rounds of
16 pages. A machine that was started is ended in its round here, so its median
is 30.04 ms; the README's 15.8 ms leaves the end out.

The fuzzer was tried with seeds 1 to 8 for 90 s or up to the first crash
([seeds.csv](casts/fuzz-seeds.csv)). Four crash on be383effaee3 first, the
others on 3d2f0cb66c90, which is public and fixed as well. The film shows seed 1,
recorded again both ways ([bugs.csv](casts/fuzz-bugs.csv)). A crash counts as a
bug's when Linux 6.6 with nothing but the bug's fix does not have it.

To draw the film again, run the workflow Rewind on this branch with the proof
`film`. `film-takes` records the shells, the counters and the files again, and
`film-fuzz` the fuzzer; their recordings go into `casts/`.
