# Rewind in place for Virtax

`vx machine rewind` takes a running machine of a Virtax server back to a point
you captured of it. Its disks, memory and running programs are those of the point
again. It is still the same machine, with the same id, address, public ports and
VMM process. An open connection goes on if nothing was sent over it since the
point. One that was used since is reset on both ends.

```console
$ POINT=$(vx machine capture $M --name before --json | jq -r .id)
$ vx point wait $POINT
$ vx machine exec $M -- sh -c "rm -rf /var/lib/postgresql/*; pkill -9 postgres"
$ vx machine rewind $M $POINT
The machine mch_d40706cc59455ad0bbf8 is back at the point pnt_a08d9eebd240e71f7158. It was held still for 8.1 ms.
```

`$M` is the id of a running machine with Postgres in it, made as in [the demo](rewind-ci/demo.sh). The machine of
Virtax's [quickstart](https://docs.virtax.dev/quickstart.md) has none: there, let `rm /index.html` do the damage.
`capture` returns before the point is taken, so wait for the point before you go on.
[Watch it, or run it in a fork with one command](#see-it).

[Virtax v0.1.25](https://github.com/boxd-sh/virtax/tree/v0.1.25) goes back to a
point by starting another machine from it. That machine has another id and
another address, and the public port has to be moved to it. This is the time from
the command until the public port gives the point's answer again:

| Median (95th percentile), ms | 1 MiB written to disk and 1 to memory | 64 MiB written to each |
| --- | ---: | ---: |
| `vx machine rewind` | **56.6** (70.4) | **84.6** (99.1) |
| v0.1.25, as documented: copy the disk, start a machine, move the port | 183.0 (232.0) | 196.5 (239.8) |
| The same, with the disk copied before the clock starts | 174.0 (204.3) | 173.4 (211.8) |

The three ways took turns, 60 times each, on [one hosted runner](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52691530619)
with an EPYC 7763 ([raw times](results/machine-rate-52691530619/machine-rate.csv)), on a small web server with 512 MiB.
All numbers here were measured on [one commit](https://github.com/0Smallcat0/virtax-rewind/commit/9c4812d3b2da3c7f33b7c8b70d5f225ebaa86a0b), `9c4812d3b`, but for the one marked otherwise. Of the code, the words of one error message and the last lines of the demo [have changed since then](https://github.com/0Smallcat0/virtax-rewind/compare/9c4812d3b...472067c54).

- **A disk goes back by one record** in the log of the storage server, however
  much was written since. No layer is added and nothing is copied.
- **The network device goes back too.** Frames that were waiting for the machine
  are dropped, and TCP connections used since the point are reset, so that nobody
  waits on them in vain.
- **1,000 of 1,000 rewinds were right** with Postgres under load and callers
  outside sending and taking bytes ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52693132596)).
- **A fuzzer inside the VMM** takes its guest back the same way after every input.
  It found known bugs of Linux 6.6 squashfs and lwIP 2.2.1 again, at 17.0 and 54.3
  times the inputs a second of a [new machine for each](#the-fuzzer).
  It also found an unfixed bug in erofs on mainline Linux, the file system a Virtax machine boots from ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52440544536), [files](results/fuzz-erofs-52440544536), [patch](https://lore.kernel.org/all/20261231070400.1549757-1-noiroao@gmail.com/)). Of two fixes sent for it, the maintainer of erofs [preferred ours](https://lore.kernel.org/all/azU0ELLC4_uG_r2s@MacBookPro.fritz.box/) and [applied it](https://git.kernel.org/pub/scm/linux/kernel/git/xiang/erofs.git/commit/?id=d7037fc42ef0439d7ae793d756ddbb5b40262fb8) to the erofs fixes branch.
  In ufs on the same Linux it found two more unfixed bugs: mounting a bad image ends in a kernel oops ([patch](https://lore.kernel.org/all/20261231070407.1549962-1-noiroao@gmail.com/)), and one lookup of a name in a bad directory still runs 60 seconds after SIGKILL ([patch](https://lore.kernel.org/all/20261231070413.1550085-1-noiroao@gmail.com/)).
  In current lwIP it found five bugs that can be reached from the network ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52389663011)). They are reported privately, with causes and patches.

## What was changed in Virtax

This repository is Virtax v0.1.25 with the changes below, made during the
hackathon. In a clone, `git diff b04059eb6 -- worker control cli sdk guest` shows
the code.

| Part | Change |
| --- | --- |
| [Host module](worker/kernel/zig/release.zig) | Giving back written pages goes from one written page to the next. It used to ask every page of the machine. |
| VMM | v0.1.25 loads a point's state into a new machine. Here the VMM puts it [into the running one](worker/vmm/src/vm/rewind.rs), and first clears what came after the point in the memory, the processors and [each device](worker/vmm/src/vm/virtio), nets included. Pages the guest writes after every rewind [stay mapped](worker/vmm/src/vm/kept.rs) and get the point's bytes. |
| [Storage server](worker/storage/src/engine/engine.rs) | Has a new record in the log of a layer. It hides everything the layer holds so far, so the whole disk is read from the layers under it again. |
| [Worker](worker/bin/src/work/rewind.rs) | Keeps the order between the VMM and the storage server, finishes a rewind that a program's end cut short, and ends the TCP connections used since the point. For [another machine's point](worker/bin/src/work/rewind/across.rs) it gets ready what the two do not share while the machine still runs. |
| [Tap observer](worker/ebpf/src/tcp_rewind.rs) | Attached to a machine's tap once it has a kept point. Notes when each TCP connection was opened and last used, so that a rewind ends those used since the point and leaves the idle ones alone. |
| [Control plane](control/api/proto/virtax/control/machine.proto) | Has a new call, `Rewind`, on the machine service. Some points cannot be gone to in place. Then the control plane stops the machine, [gives it the disks of the point](cluster/src/apply/go_to_point.rs) and starts it from there. |
| [`vx`](cli/src/machine.rs) and the SDKs for [Rust](sdk/rust/src/machines.rs), [TypeScript](sdk/typescript/src/machine.ts) and [Python](sdk/python/src/virtax/_async/machine.py) | `vx machine rewind MACHINE POINT`. In Rust it is `machine.rewind(point)`, in TypeScript and Python `client.machine.rewind(machine, point)` ([how to get them](#run-it)). All of them say how long the machine was held still, and after a failure what the machine is left in. |
| [Guest init](guest/init/src/told.rs) | After a rewind the worker tells it the machine's settings again. It writes them to the disk only if they differ, so the disk stays the point's. |
| [Fuzzer](worker/vmm/src/bin/virtax-fuzz) | A new program built from [the VMM's own rewind](worker/vmm/src/vm/rewind/fuzz.rs). It has no storage server: its guest's disk is kept in the VMM. |

## See it

![A terminal. A shop has two points: morning with 1000 orders, noon with 1234. Its database is deleted and killed, and the shop is broken. After vx machine rewind it answers with noon's 1234 orders. It goes back to the morning's 1000, forward to 1234 again, and takes order 1235. Id and address are the same.](.github/assets/rewind-shop.gif)

This is a shop on Postgres that loses its database, recorded on
[a hosted runner](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52697162061)
with an Intel Xeon 6975P-C ([the whole recording](results/machine-demo-52697162061/demo-1.cast),
[the script](rewind-ci/demo.sh)). The first rewind's command took 18 ms, and the
shop's right answer came 116 ms after it was given: each answer starts a `psql`.

To run the same demo yourself, fork this repository, enable Actions in the fork,
and start it there:

```sh
gh workflow run rewind.yml -R YOU/virtax-rewind -f proof=machine-demo -f host=ubuntu-26.04
```

It builds every program of this tree, installs a cluster of one on the runner and
works with `vx` alone. In a new fork it takes about 18 minutes, most of them the build. Later runs of the same tree take the programs from the cache and need about 6.

## What comes back and what stays

| Of the machine | After a rewind |
| --- | --- |
| Id, name, address, public ports, console, VMM process | The same ones. They are never let go. |
| Disks, memory, running programs, devices | As at the point. |
| Clock and random numbers | The time it is now, and new random numbers, as in a machine started from the point. Timers go on from where they were at the point ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52699041835)). |
| Open TCP connections | One that was idle since the point goes on, and so do those inside the machine. One used or opened since is [reset on both ends](REWIND.md#tcp-connections). New ones are taken at once ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52703709692)). |
| What is under way: a download, `vx machine exec`, a file copy | Ends with an error. A download cut off never looks like a whole file ([10 of 10](results/machine-more-52699041835/machine-more.log)). `vx` names the rewind as a possible cause. |
| Points | All of them stay. The machine can go to any point of its own that is kept, an earlier one and then a later one again, and to those of the other machines of its tree. Of two orders at once, to two points, the disk and the memory are of the same one, [10 of 10 times](results/machine-more-52699041835/machine-more.log). |
| Whatever cannot go back | Is refused with a sentence that says why, and the machine runs on. |

## How a rewind goes

1. The worker checks that the machine can go to the point. It holds back every
   other order for the machine.
2. The VMM pauses the machine and waits until the reads and writes its disks and
   nets have begun are over. Then it answers whether everything can go back.
3. The storage server writes one record to the log of each disk. From there on
   the whole disk is read from the point's layers again.
4. The VMM puts the memory, devices, interrupt controllers, processors and clocks
   back.
5. TCP connections used since the point are reset, and the machine runs on.

**No write from before the rewind can land after it.** In step 2 the storage server
says that a queue has stopped only when it has answered every request it took from
it. The VMM then checks the queues itself. In step 3 the storage server refuses if
a queue of the disk still runs. So an old write stands in the log before the
record, and the record hides it. An old answer reached the memory before step 4,
and step 4 drops it.

**A machine that went back only in part never runs on.** Until step 3 a refusal
changes nothing. After it, the VMM resumes the machine only when all of it is
back. If the storage server or the worker's program dies in between, the machine
is held still, and the next one finishes the same rewind. Only if that cannot be
done is the machine ended. It says why, and starts again from its disks.

Of the 56.6 ms at the top, the command takes 20.7. In 8.7 of those the machine is
held still, which means paused: step 3 takes 0.4 of them and step 4 takes 5.3. The
time after the command is the web server's.

[REWIND.md](REWIND.md) lists every field of the machine and how it goes back.

## The proofs

Each row is a run on a hosted GitHub runner, and its raw files are in
[results](results). Those named `machine-` work on an installed server through `vx`. The
others test the VMM or the module by itself. The proof on three servers came later, on
[the same code of Virtax](https://github.com/0Smallcat0/virtax-rewind/compare/9c4812d3b...d1a033896).

| Proof | What it shows | Result |
| --- | --- | --- |
| Wrecked and taken back<br>`machine-rewind` | Every block of the disk, files held in memory, the programs, the id, the address and the answer at the port are the point's. Each refusal names its reason. | Right the first time and 20 times after it, and 5 times for a machine made from a point ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52687796984), EPYC 9V74) |
| Any point it has<br>`machine-points` | A shop on Postgres has five points and jumps from one to another, earlier and later. The checks are the same, with the database's rows. A new machine from each point is right afterwards. | **200 of 200**, the right answer after [126 ms in the median](results/machine-points-52701340741/machine-points.txt) ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52701340741), EPYC 9V74) |
| Any point of its tree<br>`machine-tree` | Two machines of one tree go to each other's points, to merged ones and to those from before a stop or a hibernation. The checks are the same, on two disks. Then a program of the server is killed 18 times on the way. | [Right every time](results/machine-tree-52701672413/machine-tree.log), with id, address and port. All of [30 jumps at random](results/machine-tree-52701672413/machine-tree.csv) were in place ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52701672413), EPYC 9V74) |
| How long to another's point<br>`machine-across` | Four amounts of memory and disk lie between two machines, 30 jumps each. | [47 ms with 1 MiB, 171 with 64](results/machine-across-52702587623/machine-across.txt). A new machine from the point takes 134 both times. In place the machine keeps its id, address and VMM process ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52702587623), Xeon 6975P-C) |
| Under load<br>`machine-load` | Postgres runs pgbench while 64 MiB of disk and of memory are being written over (7 MiB of disk per round in the median). The database's rows, those bytes and the programs are compared each time, and every block of the disk each 100th time. | **1,000 of 1,000**, held still for [25.5 ms in the median, 64 at most but for one of 400](results/machine-load-52693132596/machine-load.csv). The shop's right answer comes after 705 ms in the median, 1,087 at most: the callers cut off come back at once and are served beside it ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52693132596), EPYC 9V74) |
| An hour without a pause<br>`machine-soak` | A shop on Postgres at work goes to any of four points while a second machine is captured 251 times and a machine is started from each point. | [776 of 776](results/machine-soak-52695577511/machine-soak.log), held still for [157 ms in the median, 409 at most](results/machine-soak-52695577511/machine-soak.csv). That is 55 to the newest point and 177 to 205 to the older three. The kernel's own memory grew [by 13 MB](REWIND.md#the-proofs-on-a-server), no faster than with the rewinds left out ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52695577511), EPYC 7763) |
| Right after a large one<br>`machine-again` | A machine writes 400 MiB, goes back, and at once goes back again. | Held still for 97.6 ms, then for [5.1 in the median, 7.9 at the 95th percentile, 8.5 at most](results/machine-again-52687816562/machine-again.txt) ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52687816562), EPYC 7763) |
| Slow storage<br>`machine-held` | The storage is slowed to 250 kB/s, its reads alone or its writes too, or it is stopped, with 16 to 29 reads and writes under way. The rewind waits until they are over, and none lands later. | 30 of 30 ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52699827698), EPYC 9V45) |
| A program killed on the way<br>`machine-cut` | The worker or the storage server is killed during a rewind, 18 times at a chosen step and 40 times at any moment. The next one finishes the rewind, or the machine had never set out. | [No machine ended](results/machine-cut-52699509129/machine-cut.log), and none ran on with memory and disks that do not belong together ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52699509129), EPYC 7763) |
| Three servers<br>[`machine-three`](rewind-ci/machine-three.sh) | A shop on Postgres moves live from worker A to worker B, then goes back in place on B to a point taken on A. Later [either worker is killed during a rewind](REWIND.md#the-proofs-on-a-server). | [20 of 20](results/machine-three-52767949771/three.txt). After the move: held still for 32.1 ms, the right answer after 148.5 ms, both in the median. If the other worker dies, the same command finishes. If the shop's own worker dies, its memory is lost, but its disk is wholly at one point, never a mixture ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52767949771), EPYC 9V74) |
| Open TCP connections<br>`machine-tcp`, `machine-tcp-cases` | A web server and Postgres, behind public ports and on the private net: callers that send, wait, came after the point or are idle. Then keepalives, jumps between points, connections the machine opened itself, a worker started again or killed on the way, and 120,000 connections begun since the point. | 200 of 200 rewinds, [1,213 of 1,213 resets](results/machine-tcp-52703709692/machine-tcp.txt), 21 ms in the median and 191 at most ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52703709692), Xeon 8573C). [All seven cases](results/machine-tcp-cases-52704760306/machine-tcp-cases.log) hold ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52704760306), EPYC 9V74) |
| Each step taken out<br>`machine-mutant` | The proofs above fail when a step of the rewind is missing. | [26 of 26](#what-happens-without-a-step) |
| A Linux guest<br>`linux` | Every page, every saved field and every sector of the disk are compared 2,200 times. After each of 5,000 more only the guest's programs are checked: they have to go on within 100 ms. A program on the host asks on over the same vsock connection. | [7,200 of 7,200](results/linux-52706046547/linux.csv) ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52706046547), Xeon 8573C), and the same with [two](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52706215931) and [four](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52706851312) processors (Xeon 6975P-C). vsock: [every round](results/linux-52706046547/vsock.csv), within 35 ms |
| Every saved field<br>`c` | A small guest is compared after each rewind. An interrupt that was pending at the point arrives once. | [10,000 of 10,000](results/c-52709350977/c.csv) ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52709350977), Xeon 8573C) |
| The cost of the memory<br>`d` | Giving back 21 written pages costs about the same in a machine of 8 MiB and of 2,048 MiB. | [37 and 40 µs](SESSION.md#the-cost-of-the-memory), in v0.1.25 85 and 12,764 ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52709681400), Xeon 6973P-C) |
| Speed inside the VMM<br>`rate` | A Linux guest goes back and writes 16 pages, again and again. A new machine from the point does the same. | [874 times a second against 32](SESSION.md#against-a-new-machine-from-the-same-point) ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52708849656), EPYC 7763) |
| The module's own tests<br>`suite` | What the module did before, it still does. | [129 of 129](results/suite-52687835299/suite-tree-1.log) ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52687835299), Xeon 8573C), and [on an EPYC 7763](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52706023994) |

[REWIND.md](REWIND.md#the-proofs-on-a-server) and [SESSION.md](SESSION.md#what-stands) describe each in full, with [what went wrong on the way](SESSION.md#what-went-wrong-on-the-way).

### What happens without a step

Each of 26 runs builds Virtax with [one step taken out](rewind-ci/mutate.py), and the proof that should notice fails. Such a run is green when the proof failed as it
should, and its log ends in `PROVED mutant` with the name of the step. Without [the record on the disk](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52712879674)
the disks are not the point's. Without [the wait for reads and writes under way](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52716745093)
an old read lands late, and the machine does not answer after its first rewind. Without [the VMM's note that a rewind has begun](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52718655038)
the machine runs on half gone back. [REWIND.md](REWIND.md#the-proofs-on-a-server) has all of them.

## The fuzzer

Every input meets the same guest, because the guest goes back to the point after
each one. To compare, the same fuzzer starts a new machine from the point for each
input, in the same VMM process and without the platform around it. Each number is
the median of five seeds, each on a runner of its own.

| | Linux 6.6, squashfs | lwIP 2.2.1 |
| --- | ---: | ---: |
| An input is | a disk image | the frames that arrive |
| Inputs a second, with the rewind | 307 | 3,398 |
| Inputs a second, with a machine started | 17 | 63 |
| Times as many: median of each seed's own ratio (lowest to highest) | **17.0** (15.1 to 21.4) | **54.3** (37.0 to 55.5) |
| Known bugs found again, in 20 / 10 minutes with the rewind | 4, each by all five seeds | 11, of which 8 by all five seeds |
| Known bugs found again, in 4.4 / 4.7 hours with a machine started | 4, one of them by four seeds | 10, of which 8 by all five seeds |
| Crashes that came again from a fresh guest, both ways | 20 of 20, 19 of 19 | 47 of 47, 43 of 43 |
| Run | [run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52687856324), [raw files](results/fuzz-linux-52687856324) | [run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52690558145), [raw files](results/fuzz-lwip-52690558145) |

One of the Linux bugs is [CVE-2024-26982](https://nvd.nist.gov/vuln/detail/CVE-2024-26982):
seed 1 finds it after 7.7 s with the rewind and after 295.8 s with a machine started.
In a fork, `gh workflow run rewind.yml -R YOU/virtax-rewind -f proof=fuzz -f host=ubuntu-26.04 -f filter="linux seed=2 seconds=300"`
runs one seed of it in about 16 minutes. [FUZZER.md](FUZZER.md) has every bug of this table with its fix, where the time goes, and
[how much to believe](FUZZER.md#how-much-to-believe).

On [mainline Linux](https://github.com/torvalds/linux/commit/ec4bfec84a86) the fuzzer found an unfixed bug in erofs at input 1,788,515, after 3.7 hours: a read past the end of a metadata page ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52440544536), [the kernel's report](results/fuzz-erofs-52440544536)). That was on 29 December 2026, the day [another developer's fix](https://lore.kernel.org/all/20261229055945.677287-2-cui.tao@linux.dev/) went to the list. The maintainer of erofs [preferred our patch](https://lore.kernel.org/all/20261230083850.696126-1-noiroao@gmail.com/) of 30 December ([the mail](https://lore.kernel.org/all/azU0ELLC4_uG_r2s@MacBookPro.fritz.box/)) and [asked us to drop one more line](https://lore.kernel.org/all/azUx_TaqPZRp7R99@MacBookPro.fritz.box/). [Version 2](https://lore.kernel.org/all/20261231070400.1549757-1-noiroao@gmail.com/) without it was sent on 31 December. Both the other developer ([mail](https://lore.kernel.org/all/20261231093245.1488336-1-cui.tao@linux.dev/)) and the maintainer ([mail](https://lore.kernel.org/all/azYqCNPMZ9LBD887@MacBookPro.fritz.box/)) gave it a Reviewed-by, and the maintainer [applied it](https://git.kernel.org/pub/scm/linux/kernel/git/xiang/erofs.git/commit/?id=d7037fc42ef0439d7ae793d756ddbb5b40262fb8) to the erofs fixes branch the same day.
In ufs on the same Linux the fuzzer found two more unfixed bugs. Mounting an image whose superblock calls itself 512 or 1,024 bytes long ends in a kernel oops, and all four seeds of [one run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52450874849/job/162256405671) met it. In a directory that claims 2^48 bytes, one lookup of a name still ran 60 seconds after SIGKILL; a seed of [60 seconds](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52445200797) found it. A patch for each was sent on 31 December: [the mount is refused](https://lore.kernel.org/all/20261231070407.1549962-1-noiroao@gmail.com/), and [the lookup ends at once with an error](https://lore.kernel.org/all/20261231070413.1550085-1-noiroao@gmail.com/).
On current lwIP [three seeds of 4 hours each](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52389663011) tried 60.4 million inputs and found five bugs that can be reached from the network, four with no public report and one open since 2019. The maintainers got the cause and a patch for each on 30 December 2026. The details are held back until the bugs are mended. [FUZZER.md](FUZZER.md#new-bugs) covers every hunt.

## What it does not do

- **Not every point in place.** To some points the machine
  [is started](REWIND.md#a-point-it-cannot-go-to-in-place) instead. It keeps its id,
  address and ports. The VMM process is new and open connections are cut. This
  holds for a point from before the machine's last stop and start, and for another
  machine's with over 512 MiB of memory or 64 MiB of a disk between the two. It
  holds for every point if the machine has firmware or room for more memory or
  processors, and for all but the newest 16 once its memory has 32 layers.
- **Only on x86-64, and only with the disks and nets of the point.** On another
  architecture, or with another disk plugged in, a rewind is refused.
- **Every server of the cluster has to run this build.** v0.1.25 does not know
  the new record, and would lose what was written after the rewind. A rewind is
  refused if the machine's own server is too old; the others are not asked. A start
  from a point waits until the cluster has [raised its rules](REWIND.md#a-point-it-cannot-go-to-in-place).
- **A power cut of the host** right after a rewind may leave the disk as it was
  before the rewind. [REWIND.md](REWIND.md#a-machine-on-a-server) says until when.
  The storage server's own tests of a power cut fail now and then, on v0.1.25 as
  on this tree: [23 and 19 times in 1,600](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52635653944) (`6937bb72c`).
- **All numbers are from hosted runners**, which are virtual machines themselves.
  Only `machine-three` uses several servers, and all three are on one runner and
  share its Linux kernel. Each worker there has its own network namespace and its
  own copy of the host module.

## Run it

Every proof runs in GitHub Actions of a fork, with the command under
[See it](#see-it): its name in the table above goes after `proof=`, and its files
are kept as an artifact. The [workflow](.github/workflows/rewind.yml) clears disks
and changes the network of its runner, so use a disposable one.

For a server of your own, take a disposable x86-64 one with Ubuntu 26.04, KVM,
50 GB of free disk and `sudo` without a password. Install the tools and sign in to
GitHub first:

```sh
sudo apt-get update && sudo apt-get install -y jq unzip zstd gcc rustup gh && gh auth login
```

Then set `YOU` to your GitHub name and `RUN` to the number of your fork's
`machine-demo` run, and paste the rest. That run's programs are kept for seven days.

```sh
YOU=... RUN=...
git clone https://github.com/$YOU/virtax-rewind && cd virtax-rewind
source rewind-ci/caller.sh        # a caller outside the server, in a network namespace
bash rewind-ci/one-server.sh      # installs Virtax 0.1.25 as a cluster of one
curl -fsSL https://storage.googleapis.com/virtax-releases/install-vx.sh | sh
gh run download $RUN -R $YOU/virtax-rewind -n programs -D programs
bash rewind-ci/ours.sh programs   # puts this tree's programs in
export PATH="$HOME/.local/bin:$PATH" VIRTAX_API="$ADDR" VIRTAX_API_KEY="$(cat ~/one/.virtax-state/api-key)"
CALL="sudo ip netns exec caller curl" bash rewind-ci/demo.sh
```

`one-server.sh` installs 0.1.25. Do not upgrade it: a cluster of the newer 0.1.26 has
rules these programs do not know. `ours.sh` builds the host module again if your
kernel is not the runner's, which takes about a minute. To build all programs
yourself, run `bash rewind-ci/build.sh programs` in place of the download. A public port answers
callers from outside the server, so on the server write `sudo ip netns exec caller curl` where the quickstart has `curl`.

The packages `virtax` of npm and PyPI cannot rewind. With [uv](https://docs.astral.sh/uv/) and [Bun](https://bun.sh) installed, these lines rewind a machine `$M` with the SDKs of this tree ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52759095509)):

```sh
(cd sdk/python && ./generate)
uv run --with ./sdk/python python -c 'import sys, virtax; print(virtax.Client().machine.rewind(*sys.argv[1:]))' "$M" "$POINT"
cd sdk/typescript && bun install
bun -e 'import { connect } from "virtax"; const client = await connect(); console.log(await client.machine.rewind(...process.argv.slice(1))); await client.close()' "$M" "$POINT"
```

## Licence

The [license terms](LICENSE) of Virtax apply: GPL-2.0-only for the module, and
PolyForm Noncommercial with the Virtax exception for the VMM. The README of
Virtax v0.1.25 is in [UPSTREAM.md](UPSTREAM.md).

Required Notice: Copyright (c) 2026 Azin Tech Operating Company B.V.
