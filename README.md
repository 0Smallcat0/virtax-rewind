# Rewind in place for Virtax

`vx machine rewind` takes a running machine of a Virtax server back to a point
you captured of it. Its disks, memory and running programs are those of the point
again. It is still the same machine, with the same id, address, public ports and
VMM process. An open connection goes on if nothing was sent over it since the
point; one that moved on is reset on both ends at once.

```console
$ POINT=$(vx machine capture $M --name before --json | jq -r .id)
$ vx point wait $POINT
$ vx machine exec $M -- sh -c "rm -rf /var/lib/postgresql/*; pkill -9 postgres"
$ vx machine rewind $M $POINT
The machine mch_1dff87875f8652d6d3f1 is back at the point pnt_eb2b488493f26ce015f8. It was held still for 12.1 ms.
```

`capture` returns before the point is taken, so wait for the point before you go on.

[Watch it, or run it in a fork with one command](#see-it).

[Virtax v0.1.25](https://github.com/boxd-sh/virtax/tree/v0.1.25) goes back to a
point by starting another machine from it. That machine has another id and
another address, and the public port has to be moved to it. This is the time from
the command until the public port gives the point's answer again:

| Median (95th percentile), ms | 1 MiB written to disk and 1 to memory | 64 MiB written to each |
| --- | ---: | ---: |
| `vx machine rewind` | **33.7** (43.5) | **50.5** (60.8) |
| v0.1.25, as documented: copy the disk, start a machine, move the port | 129.8 (140.2) | 135.7 (150.6) |
| The same, with the disk copied before the clock starts | 117.5 (130.1) | 122.1 (138.9) |

The three ways took turns, 60 times each, on [one hosted runner](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52501846712)
with a Xeon 6975P-C ([raw times](results/machine-rate-52501846712/machine-rate.csv)).
The machine has 512 MiB and answers with a small web server.

- **A disk goes back by one record** in the log of the storage server, however
  much was written since. No layer is added and nothing is copied.
- **The network device goes back too.** Frames that were waiting for the machine
  are dropped, and TCP connections that moved on since the point are reset on
  both ends within a second so callers reconnect at once.
- **1,000 of 1,000 rewinds were right** with Postgres under load and callers
  outside sending and taking bytes ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52481720945)).
- **A fuzzer inside the VMM** takes its guest back the same way after every input.
  It found bugs of Linux 6.6 squashfs and of lwIP 2.2.1 again that are already
  fixed upstream. It ran 16.0 and 37.0 times as many inputs a second as with a new
  machine for each one, started without the platform around it
  ([how that was measured](#the-fuzzer)).

## What was changed in Virtax

This repository is Virtax v0.1.25 with the changes below, made during the
hackathon. In a clone, `git diff b04059eb6 -- worker control cli sdk guest` shows
the code.

| Part | Change |
| --- | --- |
| [Host module](worker/kernel/zig/release.zig) | Giving back written pages goes from one written page to the next. It used to ask every page of the machine. |
| VMM | v0.1.25 loads a point's state into a new machine. Here the VMM puts it [into the running one](worker/vmm/src/vm/rewind.rs), and first clears what came after the point in the memory, the processors and [each device](worker/vmm/src/vm/virtio), nets included. Pages the guest writes after every rewind [stay mapped](worker/vmm/src/vm/kept.rs) and get the point's bytes. |
| [Storage server](worker/storage/src/engine/engine.rs) | Has a new record in the log of a layer. It hides everything the layer holds so far, so the whole disk is read from the layers under it again. |
| [Worker](worker/bin/src/work/rewind.rs) | Keeps the order between the VMM and the storage server, finishes a rewind that a program's end cut short, and resets the TCP connections that went on after the point. For [another machine's point](worker/bin/src/work/rewind/across.rs) it gets ready what the two do not share while the machine still runs. |
| [Tap observer](worker/ebpf/src/tcp_rewind.rs) | Attached to a machine's tap once it has a kept point. Tracks TCP sequence numbers per flow so a rewind resets connections that moved on since the point without touching idle ones or loopback. |
| [Control plane](control/api/proto/virtax/control/machine.proto) | Has a new call, `Rewind`, on the machine service. For a point it cannot go to in place, a [new change of the cluster](cluster/src/apply/go_to_point.rs) puts its record there, and the machine starts from it. |
| [`vx`](cli/src/machine.rs) and the SDKs for [Rust](sdk/rust/src/machines.rs), [TypeScript](sdk/typescript/src/machine.ts) and [Python](sdk/python/src/virtax/_async/machine.py) | `vx machine rewind MACHINE POINT` and `machine.rewind(point)`. They say how long the machine was held still, and after a failure what the machine is left in. |
| [Guest init](guest/init/src/told.rs) | After a rewind the worker tells it the machine's settings again. It writes them to the disk only if they differ, so the disk stays the point's. |
| [Fuzzer](worker/vmm/src/bin/virtax-fuzz) | A new program built from [the VMM's own rewind](worker/vmm/src/vm/rewind/fuzz.rs). It has no storage server: its guest's disk is kept in the VMM. |

## See it

![A terminal. The shop has 1234 orders. Its database is deleted and killed, and the shop is broken. After vx machine rewind it answers with the 1000 orders of the point, and takes order 1001.](.github/assets/rewind-shop.gif)

This is a shop on Postgres that loses its database, recorded on
[a hosted runner](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52497234371)
with an AMD EPYC 9V74 ([the whole recording](results/machine-demo-52497234371/demo-1.cast),
[the script](rewind-ci/demo.sh)). The command took 23 ms, and the shop's right
answer came 161 ms after it was given. Every answer of this shop starts a `psql`
that asks the database, so it takes longer than the web server in the table above.

To run the same demo yourself, fork this repository, enable Actions in the fork,
and start it there:

```sh
gh workflow run rewind.yml -R YOU/virtax-rewind -f proof=machine-demo -f host=ubuntu-26.04
```

It builds every program of this tree, installs a cluster of one on the runner and
works with `vx` alone. It takes about 18 minutes, most of them the build.

## What comes back and what stays

| Of the machine | After a rewind |
| --- | --- |
| Id, name, address, public ports, console, VMM process | The same ones. They are never let go. |
| Disks, memory, running programs, devices | As at the point. |
| Clock and random numbers | The time it is now, and new random numbers, as in a machine started from the point. |
| Open TCP connections | One that was idle since the point goes on, and loopback connections inside the machine go on. One crossing the machine's edge that moved on since the point—whether the caller sends, waits on a blocked read, or opened it afterwards—is reset on both ends within a second, and listening sockets take new ones at once ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52629204635)). |
| Points | All of them stay. The machine can go to any point of its own that is kept, an earlier one and then a later one again, and to those of the other machines of its tree. |
| Whatever cannot go back | Is refused with a sentence that says why, and the machine runs on. |

## How a rewind goes

1. The worker checks that the machine still stands on the point. It holds back
   every other order for the machine.
2. The VMM pauses the machine and waits until the reads and writes its disks and
   nets have begun are over. Then it answers whether everything can go back.
3. The storage server writes one record to the log of each disk. From there on
   the whole disk is read from the point's layers again.
4. The VMM puts the memory, devices, interrupt controllers, processors and clocks
   back.
5. Moved-on TCP connections are reset on both ends and the machine runs on.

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

Of the 33.7 ms at the top, the command takes 11.8. In 4.2 of those the machine is
held still, which means paused. Step 3 takes 0.3 of them and step 4 takes 2.0. The
others go to pausing, to the wait in step 2 and to the messages between the
programs. After the command, the time passes until the web server in the machine
has answered. A slower runner, a Xeon 8573C,
[took 51.7 ms](results/machine-rate-52481717066/machine-rate.csv), against 124.1
with a new machine whose disk was copied before.

[REWIND.md](REWIND.md) lists every field of the machine and how it goes back.

## The proofs

Each row is a run on a hosted GitHub runner, and its raw files are in
[results](results). Those named `machine-` work on an installed server through `vx`. The
others test the VMM or the module by itself.

| Proof | What it shows | Result |
| --- | --- | --- |
| Wrecked and taken back<br>`machine-rewind` | Every block of the disk, files held in memory, the programs, the id, the address and the answer at the port are the point's. Each refusal names its reason. | Right the first time and 20 times after it, and 5 times for a machine made from a point ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52613947067), EPYC 9V74) |
| Any point it has<br>`machine-points` | A shop on Postgres has five points and jumps from one to another, earlier and later. The checks are the same, with the database's rows. A new machine from each point is right afterwards. | **200 of 200**, the right answer after [140 ms in the median](results/machine-points-52638467955/machine-points.txt) ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52638467955), EPYC 7763) |
| Any point of its tree<br>`machine-tree` | Two machines of one tree go to each other's points, to merged ones and to those from before a stop or a hibernation. The checks are the same, on two disks. Then a program of the server is killed 18 times on the way. | [Right every time](results/machine-tree-52638456423/machine-tree.log), with id, address and port. All of [30 jumps at random](results/machine-tree-52638456423/machine-tree.csv) were in place ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52638456423), EPYC 9V45) |
| How long to another's point<br>`machine-across` | Four amounts of memory and disk lie between two machines, 30 jumps each. | [53 ms with 1 MiB, 226 with 64](results/machine-across-52633985972/machine-across.txt) ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52633985972), EPYC 9V74) |
| Under load<br>`machine-load` | Postgres runs pgbench while 64 MiB of disk and of memory are being written over (6 MiB of disk per round in the median). The database's rows, those bytes and the programs are compared each time, and every block of the disk each 100th time. | **1,000 of 1,000**, held still for [27.4 ms in the median, 50.9 at most](results/machine-load-52481720945/machine-load.csv) ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52481720945), EPYC 7763) |
| An hour without a pause<br>`machine-soak` | A shop on Postgres at work goes to any of four points while a second machine is captured 270 times and a machine is started from each point. | [1,539 of 1,539](results/machine-soak-52590095376/machine-soak.log). The kernel's own memory grew [by 14 MB](REWIND.md#the-proofs-on-a-server), no faster than with the rewinds left out ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52590095376), EPYC 9V45) |
| Slow storage<br>`machine-held` | The storage is slowed to 250 kB/s, its reads alone or its writes too, or it is stopped, with 11 to 29 reads and writes under way. The rewind waits until they are over, and none lands later. | 30 of 30 ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52617130890), EPYC 9V74) |
| A program killed on the way<br>`machine-cut` | The worker or the storage server is killed during a rewind, 18 times at a chosen step and 40 times at any moment. The next one finishes the rewind, or the machine had never set out. | [No machine ended](results/machine-cut-52579716360/machine-cut.log), and none ran on with memory and disks that do not belong together ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52579716360), EPYC 9V74) |
| Open TCP connections<br>`machine-tcp` | Public port and private net between two machines, with a plain web server and Postgres: active senders, blocked readers, connections opened after the point, idle pools, loopback, 12-connection burst, same point twice, and jumps between two points. | **200 of 200** rewinds, [1,213 of 1,213 resets](results/machine-tcp-52629204635/machine-tcp.txt) in 15.9 ms median (68.4 p95, 82.6 worst), 0 lingering guest sockets, packet path 67.7 to 66.4 µs public and 63.4 to 62.6 µs private ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52629204635), Xeon 6975P-C) |
| Each step taken out<br>`machine-mutant` | The proofs above fail when a step of the rewind is missing. | [19 of 19](#what-happens-without-a-step) |
| A Linux guest<br>`linux` | Every page, every saved field and every sector of the disk are compared 2,200 times. After each of 5,000 more only the guest's programs are checked: they have to go on within 100 ms. | [7,200 of 7,200](results/linux-52496533430/linux.csv) ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52496533430), Xeon 8573C), and the same with [two](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52496549697) and [four](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52496555165) processors (Xeon 6975P-C) |
| Open vsock connections<br>`linux` | A program on the host asks on over the same connection and gets the answer that follows from the point. | [Every round](results/linux-52496533430/vsock.csv), within 35 ms (the same run) |
| Every saved field<br>`c` | A small guest is compared after each rewind. An interrupt that was pending at the point arrives once. | [10,000 of 10,000](results/c-52481668363/c.csv) ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52481668363), EPYC 7763) |
| The cost of the memory<br>`d` | Giving back 21 written pages costs about the same in a machine of 8 MiB and of 2,048 MiB. | [61 and 72 µs](SESSION.md#the-cost-of-the-memory), in v0.1.25 312 and 69,841 ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52268512715), EPYC 7763) |
| Speed inside the VMM<br>`rate` | A Linux guest goes back and writes 16 pages, again and again. A new machine from the point does the same. | [910 times a second against 39](SESSION.md#against-a-new-machine-from-the-same-point) ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52481712607), EPYC 9V74) |
| The module's own tests<br>`suite` | What the module did before, it still does. | [128 of 128](results/suite-52641430017/suite-tree-1.log) ([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52641430017), Xeon 6975P-C) |

[REWIND.md](REWIND.md#the-proofs-on-a-server) and [SESSION.md](SESSION.md#what-stands)
describe each proof in full. SESSION.md also tells
[what went wrong on the way](SESSION.md#what-went-wrong-on-the-way).

### What happens without a step

Each run below builds Virtax with [one step taken out](rewind-ci/mutate.py) and
runs the proof that should notice.

| Without | The proof says |
| --- | --- |
| [the record on the disk](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52580543655) | the disks are not the point's |
| [the memory](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52580548402), [the devices](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52580563421) or [the processors](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52580569247) | the machine does not answer (three runs) |
| [new random numbers](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52580575122) | the machine is not given new random numbers |
| [the wait for reads and writes under way](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52585523387) | the memory is not the point's, in the first round |
| [the VMM's note that a rewind has begun](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52580585910) | the machine ran on |
| [the rule that a disk without an answer may have gone back](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52580592664) | the machine ran on |
| the right point, for [the disk](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52580553300) or [the memory](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52580558559) | the disks are not the earlier point's; the port does not answer |
| [the freeze agreed on for a copy of the disk](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52597172537) | a copy of the disk has not the file written before it |
| [the difference between a new hardware address and a lost net](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52641419398) | a machine made from a point is refused the way to its own, as if its net were lost |
| the point's disks in [a start from it](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52642383162), or the look at [whose point it is](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52635708849) and at [which disks](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52635716074) | the machine is not at the point; a point of a machine it has nothing in common with is taken; the other disk is written over |
| what another machine wrote up to its point, in [the memory](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52635686360) or on [the disks](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52635694298) | the machine does not answer; the machine is not at that point |
| [the point in the log's checkpoints](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52580599145) or [the cleaning of passed over layers](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52580605053) | the disks are not what they were; the room does not come back |
| [the TCP reset of moved-on connections](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52629208923) | a moved-on connection over the public port times out instead of resetting |

## The fuzzer

Every input meets the same guest, because the guest goes back to the point after
each one. To compare, the same fuzzer starts a new machine from the point for each
input, in the VMM process that is already there and without the platform around
it. Each number is the median of five seeds over the whole run, and each seed had a
runner of its own.

| | Linux 6.6, squashfs | lwIP 2.2.1 |
| --- | ---: | ---: |
| An input is | a disk image | the frames that arrive |
| Inputs a second, with the rewind | 260 | 2,251 |
| Inputs a second, with a machine started | 18 | 60 |
| Times as many: median of each seed's own ratio (lowest to highest) | **16.0** (14.2 to 21.3) | **37.0** (35.5 to 45.6) |
| Known bugs found again, with the rewind | 4, each by all five seeds | 11, of which 8 by all five seeds |
| Known bugs found again, with a machine started | 4, one of them by four seeds | 10 |
| Crashes that came again from a fresh guest, both ways | 20 of 20, 19 of 19 | 46 of 46, 43 of 43 |
| Run | [run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52477205809), [raw files](results/fuzz-linux-52477205809) | [run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52477200748), [raw files](results/fuzz-lwip-52477200748) |

One of the Linux bugs is [CVE-2024-26982](https://nvd.nist.gov/vuln/detail/CVE-2024-26982).
With seed 1, on an EPYC 9V74, it came at input 7,166 both ways: after 7.2 s with
the rewind and after 329.0 s with machines started. That gap is wider than 16.0,
because the rate falls during a run, and more with the rewind.
[FUZZER.md](FUZZER.md) has every bug with its fix, where the time goes, and
[how much to believe](FUZZER.md#how-much-to-believe).

## What it does not do

- **Not every point in place.** To a point from before the machine was last
  stopped and started, and to another machine's with over 512 MiB of memory or
  64 MiB of a disk between them, the machine
  [is started](REWIND.md#a-point-it-cannot-go-to-in-place). It keeps its id,
  address and ports, but the VMM process is new and open connections are cut. So
  it is past 32 layers of memory for all but the newest 16 points, and for
  machines with firmware or with room for more memory or processors.
- **Only with the disks and nets of the point.** With another disk plugged in, a
  rewind is refused.
- **Only x86-64.** On other architectures a rewind is refused.
- **Every server of the cluster has to run this build.** v0.1.25 does not know
  the new record. It must not serve such a disk again, because it would lose what
  was written after the rewind. A rewind is refused if the machine's own server is
  too old. The other servers are not asked. A start from a point also waits until
  the cluster has [raised its rules](REWIND.md#a-point-it-cannot-go-to-in-place).
- **A power cut of the host** right after a rewind may leave the disk as it was
  before the rewind. [REWIND.md](REWIND.md#a-machine-on-a-server) says until when.
  The storage server's own tests of a power cut fail now and then, on v0.1.25 as
  on this tree: [23 and 19 times in 1,600](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52635653944).
- **All numbers are from hosted runners**, which are virtual machines themselves,
  with a cluster of one.

## Run it

Every proof runs in GitHub Actions of a fork, with the command under
[See it](#see-it). Its name in the table above goes after `proof=`, and its files
are kept as an artifact. The [workflow](.github/workflows/rewind.yml) clears disks
and changes the network of its runner, so use a disposable one. The fuzzer is
`fuzz`, and its command is in [FUZZER.md](FUZZER.md#run-it).

For a server of your own, take a disposable x86-64 one with Ubuntu 26.04, KVM,
50 GB of free disk, `sudo` without a password, `jq` and a signed-in `gh`. `RUN` is
the number of your fork's `machine-demo` run. Its programs are kept for seven days.

```sh
git clone https://github.com/YOU/virtax-rewind && cd virtax-rewind
source rewind-ci/caller.sh        # a caller outside the server, in a network namespace
bash rewind-ci/one-server.sh      # installs Virtax 0.1.25 as a cluster of one
curl -fsSL https://storage.googleapis.com/virtax-releases/install-vx.sh | sh
gh run download RUN -R YOU/virtax-rewind -n programs -D programs
bash rewind-ci/ours.sh programs   # puts this tree's programs in
export PATH="$HOME/.local/bin:$PATH" VIRTAX_API="$ADDR" VIRTAX_API_KEY="$(cat ~/one/.virtax-state/api-key)"
CALL="sudo ip netns exec caller curl" bash rewind-ci/demo.sh
```

It has to be 0.1.25. A cluster of the newer 0.1.26 has rules these programs do not
know, and `virtax-control` stops. `bash rewind-ci/build.sh programs` builds the
programs instead of fetching them, with the tools a hosted runner has.

## Licence

The [license terms](LICENSE) of Virtax apply: GPL-2.0-only for the module, and
PolyForm Noncommercial with the Virtax exception for the VMM. The README of
Virtax v0.1.25 is in [UPSTREAM.md](UPSTREAM.md).

Required Notice: Copyright (c) 2026 Azin Tech Operating Company B.V.
