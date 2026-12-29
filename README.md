# Rewind in place for Virtax

`vx machine rewind` takes a running machine of a Virtax server back to a point
you captured of it. Its disks, memory and running programs are those of the
point again. It is still the same machine, with the same id, address, public
ports and VMM process. An open connection goes on if neither end has moved since
the point.

```console
$ POINT=$(vx machine capture $M --name before --json | jq -r .id)
$ vx machine exec $M -- sh -c "rm -rf /var/lib/postgresql/*; pkill -9 postgres"
$ vx machine rewind $M $POINT
The machine mch_1dff87875f8652d6d3f1 is back at the point pnt_eb2b488493f26ce015f8. It was held still for 12.1 ms.
```

[Watch it, or run it in a fork with one command](#see-it).

[Virtax v0.1.25](https://github.com/boxd-sh/virtax/tree/v0.1.25) goes back to a
point by starting another machine from it. That machine has another id and
another address, and the public port has to be moved to it. This is the time from
the command until the public port gives the point's answer again:

| Median (95th percentile), ms | 1 MiB written since the point | 64 MiB written |
| --- | ---: | ---: |
| `vx machine rewind` | **33.7** (43.5) | **50.5** (60.8) |
| v0.1.25, as documented: copy the disk, start a machine, move the port | 129.8 (140.2) | 135.7 (150.6) |
| The same, with the disk copied before the clock starts | 117.5 (130.1) | 122.1 (138.9) |

The three ways took turns, 60 times each, on [one hosted runner](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52501846712)
with a Xeon 6975P-C ([raw times](results/machine-rate-52501846712/machine-rate.csv)).

- **A disk goes back by one record** in the log of the storage server, however
  much was written since. No layer is added and nothing is copied.
- **The network device goes back too.** Frames that were waiting for the machine
  are dropped.
- **1,000 of 1,000 rewinds were right** with Postgres under load and callers
  outside sending and taking bytes ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52481720945)).
- **A fuzzer in the VMM uses the same rewind** after every input. It found bugs
  of Linux 6.6 squashfs and of lwIP 2.2.1 again that are already fixed upstream.
  It ran 15.8 and 36.8 times as many inputs a second as with a bare machine
  started for each one ([how that was measured](#the-fuzzer)).

## What was changed in Virtax

This repository is Virtax v0.1.25 with the changes below, made during the
hackathon.

| Part | Change |
| --- | --- |
| [Host module](worker/kernel/zig/release.zig) | Giving back written pages goes from one written page to the next. It used to ask every page of the machine. |
| VMM | Puts [memory, devices, interrupt controllers, processors and clocks](worker/vmm/src/vm/rewind.rs) back in the same process. Pages the guest writes every round [stay mapped](worker/vmm/src/vm/kept.rs) and get the point's bytes. |
| [Storage server](worker/storage/src/engine/engine.rs) | Has a new record in the log of a layer: read the whole disk from the layers under this one again. |
| [Worker](worker/bin/src/work/rewind.rs) | Keeps the order between the VMM and the storage server, and ends a machine that went back only in part. |
| [Control plane](control/api/proto/virtax/control/machine.proto) | Has a new call, `Rewind`, on the machine service. |
| [`vx`](cli/src/machine.rs) and the [Rust SDK](sdk/rust/src/machines.rs) | `vx machine rewind MACHINE POINT` and `machine.rewind(point)`. Both say how long the machine was held still. |
| [Guest init](guest/init/src/told.rs) | Writes nothing to the disk when it is told what it already knows, so the disk stays the point's. |
| [Fuzzer](worker/vmm/src/bin/virtax-fuzz) | A new program beside the VMM, built on [the same rewind](worker/vmm/src/vm/rewind/fuzz.rs). |

## See it

![A terminal. The shop has 1234 orders. Its database is deleted and killed, and the shop is broken. After vx machine rewind it answers with the 1000 orders of the point, and takes order 1001.](.github/assets/rewind-shop.gif)

This is a shop on Postgres that loses its database, recorded on
[a hosted runner](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52497234371)
with an AMD EPYC 9V74 ([the whole recording](results/machine-demo-52497234371/demo-1.cast),
[the script](rewind-ci/demo.sh)). The command took 23 ms, and the shop's right
answer came 161 ms after it was given.

To run the same demo yourself, fork this repository, enable Actions in the fork,
and start it there:

```sh
gh workflow run rewind.yml -R YOU/virtax-rewind -f proof=machine-demo -f host=ubuntu-26.04
```

It builds every program of this tree, installs a cluster of one on the runner and
works with `vx` alone.

## What comes back and what stays

| Of the machine | After a rewind |
| --- | --- |
| Id, name, address, public ports, console, VMM process | The same ones. They are never let go. |
| Disks, memory, running programs, devices | As at the point. |
| Clock and random numbers | The time it is now, and new random numbers, as in a machine started from the point. |
| Open TCP connections | One goes on if neither end has moved since the point. The others are reset. |
| Points | The last one taken of the machine is the one it can go back to, as often as you like. |
| Whatever cannot go back | Is refused with a sentence that says why, and the machine runs on. |

## How a rewind goes

1. The worker checks that the machine still stands on the point. It holds back
   every other order for the machine.
2. The VMM pauses the machine and ends what its disks and nets have in hand. Then
   it answers whether everything can go back.
3. The storage server writes one record to the log of each disk. From there on
   the whole disk is read from the point's layers again.
4. The VMM puts the memory, devices, interrupt controllers, processors and clocks
   back.
5. The machine runs on.

**No write from before the rewind can land after it.** The storage server refuses
step 3 while a queue of the disk still runs, and a queue counts as stopped only
when every request taken from it has been answered. The VMM looks for that
itself as well. So an old write stands in the log before the record, and the
record hides it. An old answer reached the memory before step 4, and step 4
drops it.

**A machine that went back only in part never runs on.** Until step 3 a refusal
changes nothing. After it, the VMM resumes the machine only when all of it is
back. If a program dies in between, the machine is ended and says why.

In the 33.7 ms above the command takes 11.8, and the machine is held still for
4.2 of those: 0.3 for the disk and 2.0 for the memory. The rest passes until the
web server in the machine has answered. A slower runner, a Xeon 8573C,
[took 51.7 ms](results/machine-rate-52481717066/machine-rate.csv), against 124.1
with a new machine whose disk was copied before.

[REWIND.md](REWIND.md) lists every field of the machine and how it goes back.

## The proofs

Each row is a run on a hosted GitHub runner, and its raw files are in
[results](results). The first six work on an installed server through `vx`. The
others test the VMM or the module by itself.

| Proof | What it shows | Result |
| --- | --- | --- |
| Wrecked and taken back<br>`machine-rewind` | Every block of the disk, files held in memory, the programs, the id, the address and the answer at the port are the point's. Each refusal names its reason. | Right at once, and 20 times more ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52481681428), Xeon 6973P-C) |
| Under load<br>`machine-load` | Postgres runs pgbench while 64 MiB of disk and 64 MiB of memory are written over. The rows, those bytes and the programs are the point's each time, and every block of the disk each 100th time. | **1,000 of 1,000**, held still for [27.4 ms in the median, 50.9 at most](results/machine-load-52481720945/machine-load.csv) ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52481720945), EPYC 7763) |
| Slow storage<br>`machine-held` | The storage is slowed to 250 kB/s or stopped, with 8 to 28 reads and writes under way. The rewind waits for them, and none lands later. | 20 of 20 ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52481725292), Xeon 6975P-C) |
| A program killed on the way<br>`machine-cut` | The worker or the storage server is killed during a rewind, 12 times at a chosen step and 40 times at any moment. No machine ran on with a memory that was not that of its disks. | Held in all three runs ([1](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52493816780) Xeon 6975P-C, [2](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52493812203) EPYC 9V45, [3](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52493807459) EPYC 7763) |
| Each step taken out<br>`machine-mutant` | The proofs above fail when a step of the rewind is missing. | [Eight of eight](#what-happens-without-a-step) |
| Time to the right answer<br>`machine-rate` | The table at the top. | 33.7 ms against 129.8 ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52501846712), Xeon 6975P-C) |
| A Linux guest, compared whole<br>`linux` | Every page, every saved field and every sector of the disk are compared 2,200 times. Then 5,000 rewinds follow without a comparison. | [7,200 of 7,200](results/linux-52496533430/linux.csv) ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52496533430), Xeon 8573C), and the same with [two](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52496549697) and [four](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52496555165) processors (Xeon 6975P-C) |
| Open vsock connections<br>`linux` | A program on the host asks on over the same connection and gets the answer that follows from the point. | [Every round](results/linux-52496533430/vsock.csv), within 35 ms (the same run) |
| Every saved field<br>`c` | A small guest is compared after each rewind. An interrupt that was pending at the point arrives once. | [10,000 of 10,000](results/c-52481668363/c.csv) ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52481668363), EPYC 7763) |
| The cost of the memory<br>`d` | Giving back 21 written pages no longer costs more in a larger machine. | At 512 MiB [70 µs, and 17,141 in v0.1.25](SESSION.md#the-cost-of-the-memory) ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52268512715), EPYC 7763) |
| The module's own tests<br>`suite` | What the module did before, it still does. | [123 of 123](results/suite-52495953673/suite-tree-1.log) ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52495953673), EPYC 9V45) |

[REWIND.md](REWIND.md#the-proofs-on-a-server) and [SESSION.md](SESSION.md#what-stands)
describe each proof in full. SESSION.md also tells
[what went wrong on the way](SESSION.md#what-went-wrong-on-the-way).

### What happens without a step

Each run below builds Virtax with [one step taken out](rewind-ci/mutate.py) and
runs the proof that should notice.

| Without | The proof says |
| --- | --- |
| [the record on the disk](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52493835432) | the disks are not the point's |
| [the memory](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52493840302), [the devices](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52493844929) or [the processors](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52493849396) | the machine does not answer (three runs) |
| [new random numbers](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52493854063) | the machine is not given new random numbers |
| [the wait for reads and writes under way](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52493859082) | a file in the machine can no longer be read, in the first round |
| [the mark on a machine half gone back](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52493863721) | the machine ran on |
| [care with an order whose end is not known](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52493868376) | the machine ran on |

### Rounds a second

Here the rewind is measured inside the VMM, with no server around it. A 512 MiB
Linux guest goes back and writes some pages, again and again
([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52481712607),
EPYC 9V74, [raw times](results/rate-52481712607/rate.csv)).

| Rounds a second | 16 pages | 512 pages | 8,192 pages |
| --- | ---: | ---: | ---: |
| Rewind, until the pages are written | **910** | **409** | **83** |
| A new machine from the point, the same | 39 | 28 | 8 |
| Rewind, until the disk has answered too | **641** | **353** | **78** |
| A new machine from the point, the same | 35 | 26 | 8 |

## The fuzzer

Every input meets the same guest, because the guest goes back to the point after
each one. The other column starts a bare machine from the point for each input,
in the VMM process that is already there and without the platform around it. All
rates are medians of five seeds over the whole run, each seed on a runner of its
own.

| | Linux 6.6, squashfs | lwIP 2.2.1 |
| --- | ---: | ---: |
| An input is | a disk image | the frames that arrive |
| Inputs a second, with the rewind | 260 | 2,251 |
| Inputs a second, with a machine started | 18 | 60 |
| Times as many (lowest to highest seed) | **15.8** (13.9 to 21.8) | **36.8** (35.5 to 45.9) |
| Known bugs found again, with the rewind | 4, each by all five seeds | 11, of which 8 by all five seeds |
| Known bugs found again, with a machine started | 4, one of them by four seeds | 10 |
| Crashes that came again from a fresh guest, both ways | 20 of 20, 19 of 19 | 46 of 46, 43 of 43 |
| Run | [run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52477205809), [raw files](results/fuzz-linux-52477205809) | [run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52477200748), [raw files](results/fuzz-lwip-52477200748) |

One of the Linux bugs is [CVE-2024-26982](https://nvd.nist.gov/vuln/detail/CVE-2024-26982).
With seed 1, on an EPYC 9V74, it came at input 7,166 both ways: after 7.2 s with
the rewind and after 329.0 s with machines started. [FUZZER.md](FUZZER.md) has
every bug with its fix, where the time goes, and
[how much to believe](FUZZER.md#how-much-to-believe).

## What it does not do

- **Only the last point.** A machine goes back to the last point taken of it and
  to no earlier one. That ends when the machine moves, hibernates or starts
  again, or when its worker's program does.
- **Only the same machine.** Its processors, memory, disks and nets have to be
  those of the point.
- **Some machines are refused:** those that boot from firmware, those with room
  for more memory or processors to be plugged in, and those set up to run
  virtual machines of their own.
- **Only x86-64.** On other architectures a rewind is refused.
- **Every server of the cluster has to run this build.** v0.1.25 does not know
  the new record. It must not serve such a disk again, because it would lose what
  was written after the rewind.
- **A power cut of the host** right after a rewind may leave the disk as it was
  before the rewind. [REWIND.md](REWIND.md#a-machine-on-a-server) says until when.
- **Only `vx` and the Rust SDK** have the command.
- **TCP is not in the proofs.** That an open TCP connection goes on follows from
  the memory being the point's. The proofs test connections over vsock.
- **All numbers are from hosted runners**, which are virtual machines themselves,
  with a cluster of one.

## Run it

Every proof runs in GitHub Actions of a fork, with the command under
[See it](#see-it). Its name in the table above goes after `proof=`, and its files
are kept as an artifact. The [workflow](.github/workflows/rewind.yml) clears disks
and changes the network of its runner, so use a disposable one. The words for the
fuzzer's targets are in [FUZZER.md](FUZZER.md#run-it).

If you have a Virtax server that runs this tree's programs, set up `vx` for it and
run `bash rewind-ci/demo.sh` from another computer.

## Licence

The [license terms](LICENSE) of Virtax apply: GPL-2.0-only for the module, and
PolyForm Noncommercial with the Virtax exception for the VMM. The README of
Virtax v0.1.25 is in [UPSTREAM.md](UPSTREAM.md).

Required Notice: Copyright (c) 2026 Azin Tech Operating Company B.V.
