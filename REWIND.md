# Every field, and how it goes back

What a point holds is a saved state as v0.1.25 packs one, plus the few things
such a state leaves out because a new machine does not need them. A machine
that goes back in place does need them: it has them already, with later values.

*Put back*: takes the value it had at the point. *Cleared*: has no place in the
point, and what came after it is removed first. *Cannot be*: refused when the
point is taken, or excluded by what a session accepts.

## A machine on a server

`vx machine rewind MACHINE POINT` takes a machine that was made with
`vx machine create` to any point of it that is still kept: the last one, an
earlier one, and a later one again after that. It also takes the machine to a
point of another machine of its tree: one that began from a point of this one,
or from one this one came from. Every other point stays as it is.

As long as the memory it runs on lies over that of the point, the machine goes
back in place, and most of this chapter is about that. It goes in place to
[a point of another machine](#a-point-of-another-machine) too, once what the
two do not share is ready to be copied. To any other point it is
[started from there](#a-point-it-cannot-go-to-in-place), and it is still the
same machine.

In place, four programs have a part in it, and
[the worker](worker/bin/src/work/rewind.rs) keeps their order:

| Step | Who | What | What it makes sure of |
| --- | --- | --- | --- |
| 1 | worker | Looks whether the machine's memory still stands on the layers it had at the point, and holds back every other order for it. A freeze of a disk that the cluster agreed on, for a copy or a point, is done first. | A refusal here has not touched the machine, and nothing that follows is written into a layer that something else reads. |
| 2 | VMM | Pauses the machine, ends what its devices have in hand, disks and nets, and answers whether all of it can go back to that point. It keeps the saved state of every point it took. | From this answer until step 5 no device reads or writes the memory or the disks. |
| 3 | storage server | Writes one record to the log of each disk's live layer. It names the last layer the disk had at the point: from here on the whole disk is read from that layer and those under it, and from none between. It refuses while a queue of the disk still runs. | A write from before the rewind is in the log before this record, so it is gone. None can come after it. |
| 4 | VMM | Memory, devices, interrupt controllers, processors and clocks go to the point. Of the memory, every page written in a layer after the point's is given back, and where an earlier point is passed on the way to a later one, the later one's layers lie on top again. | An answer from before the rewind was written to the memory before this step, so it is gone too. |
| 5 | worker, VMM | The VMM writes caller-bound RST frames to the tap before resuming; the worker sends matching RST frames into the guest tap and marks those flows resetting so any late guest packet is reflected with a RST. | Connections that moved on since the point end on both sides within a second; idle ones and loopback go on. |

A disk goes back by a record and not by a new layer, so the layer the machine
writes to, the chain under it and what the cluster knows of both stay as they
are. What was written since the point still takes its room in the pool until the
layer is cleaned up, as any block that was written over. The layers of the
points it passed over stay for as long as one of those points does. After that
nothing reads them any more, and [the worker](worker/bin/src/work/passed_over.rs)
has them taken out, so that their room comes back. The layers under the one the
machine writes to keep theirs, as v0.1.25 has it, until the disk itself is
removed: it does not merge the layers of a disk, whatever happens to the points.

The record is as safe as any write of a machine here. It outlives the end of the
storage server and of the worker's program. A loss of the host's power it
outlives once it is in the pool, where the storage server takes it in the
background; before that, the disk may be found as it was before the rewind.

The wait in step 2 is seen to twice. The storage server answers that a queue has
stopped only when every request it took from it has been answered, and the VMM
then looks for itself whether they have been.

A refusal before step 3 leaves the machine running as it was. From the first
order to a disk on there is no way but forward, for its memory may not be the
memory of its disks. If the storage server or the worker's program dies between
that order and the end of step 4, the machine is held still, and the VMM lets it
run on from no other place than the point it is on its way to, whoever asks.
Every step done twice leaves what it left the first time, so the worker does all
of them again as soon as it can, and so does the next worker that finds the
machine that way. Only when the way cannot be finished, as the VMM itself failed
in step 4 or the storage server refuses for a minute, is the machine ended. A
point that is removed while the machine is on its way to it is still reached,
unless the worker's program dies as well before the machine is there.
Each of its disks may then be at the point or as it was before the rewind, and
the machine starts again from them.

A rewind that fails says what the machine is left in. `vx` has it as `left` with
`--json`, and so have the errors of the Rust, TypeScript and Python SDKs
([the tests of the last two](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52710800822)):

| `left` | The machine |
| --- | --- |
| `untouched` | Is as it was, and runs on if it ran. |
| `held` | Is held still on its way to the point, goes on by itself, and runs from there. |
| `paused` | Is whole and held still, and runs on as soon as its worker can have it. |
| `ended` | Does not run: a part of it had gone back and the rest could not, or it was stopped to start from the point and did not. The reason says what its disks hold. |
| `unknown` | The answer was lost on its way, or did not come in time. The machine is as it was, or goes on to the point by itself, or was told something else meanwhile. |

| Of the machine | After a rewind in place |
| --- | --- |
| Id, name, addresses, ports, disks, points, console, VMM process | The same. None of them is made anew. |
| Memory, processors, devices, disks | As at the point. |
| Wall clock | The time it is now, as in a machine started from the point. |
| Random numbers | New: the generation ID changes, and the guest's kernel seeds itself again. |
| Frames waiting for the machine | Dropped. They were sent to a machine that is no more. |
| A TCP connection | The machine has its end as it was at the point. One that was idle since goes on, and so do loopback connections inside the machine. Any other that crosses the machine's edge, whichever side opened it, is ended [on both sides](#tcp-connections): sent on, waited on or opened since the point. Listening sockets take new ones at once. |
| `vx machine exec` in progress | Ends: its connection over vsock is reset. |

### A point of another machine

Two machines of one tree share layers, of the memory and of each disk, up to
where they parted. [The worker](worker/bin/src/work/rewind/across.rs) finds the
last layer both have. The machine goes back to that one as it goes to a point of
its own, and what the other had written from there to its point is copied over
it. So the VMM process stays, and so do the machine's own layers, the ids of its
disks and the way to each of its own points.

What that needs is got ready while the machine still runs. The worker makes a
second memory out of the point's layers, which nothing runs on, and the storage
server reads what each disk lacks. Then the steps are those above, with this
added:

- In step 2 the VMM holds the state the point was saved with against the machine
  it runs: the same devices, processors, memory and features of the processors.
- In step 3 the blocks copied go into the log in one append with the record that
  takes the disk back, and [they count only with it](worker/storage/src/engine/across.rs).
  A disk is as it was, or at the point, and never between.
- In step 4 the pages are [copied over the memory](worker/vmm/src/vm/rewind/other.rs)
  once that is back at the shared layer, by up to four threads. Processors and
  devices are set from the saved state.

If a program dies on the way, the next worker makes all of it ready again and
finishes it. The point has to be kept until then.

At most 512 MiB of memory and 64 MiB of each disk are copied. With more between
the two, the machine is started from the point, which copies nothing. A machine
that was started from another point goes to its own from before that the same
way. So does one that was hibernated and woken: its VMM is a new one, which is
given the state of the point, and nothing has to be copied.

### TCP connections

A machine that goes back has each of its connections as it was at the point. The
other end does not go back. If nothing new passed since, the two still agree, and
the connection goes on. If something did, neither can go on, and without being
told, whoever waits on it waits until it gives up.

So from its first point on, [two programs in the kernel](worker/ebpf/src/tcp_rewind.rs)
on the machine's device note two times for each connection: when it was opened,
and when something new last passed on it. A keepalive is nothing new, nor is
what the other end has acknowledged already. Of each point the worker notes when
it was taken. A point costs one entry, however many connections there are, and
all of it stays in the kernel when the worker ends.
As the machine goes back, [the worker](worker/network/src/tcp.rs) compares the
times:

- **Not used since the point:** nothing is done, and it lives on.
- **Used since, or opened since:** the caller gets a reset with the number it
  waits for, as if from the machine.
- **The machine has it at the point, and it was used or closed since:** the
  machine's own end is closed too. It is sent an acknowledgement that cannot be
  right, answers with its own number, as every Linux does, and that answer
  comes back to it as the reset for just that number. This is so each time the
  machine goes to a point that has the connection.

A machine that went back has its clock of then as well, and TCP drops what comes
with an earlier time than it has seen on that connection. An answer to a
keepalive since the point is enough for that: an idle connection would stand
still for as long as the point is old. So the same programs keep the last time
each caller has seen, and what the machine sends carries that one until its own
clock is past it.

What this does not do:

- One record holds 65,536 connections for all machines of a server. Roughly, the one that
  was used longest ago goes first, and is not reset.
- Data that was sent before the point and that the machine had not yet
  acknowledged at the point counts as used, so that connection is ended.
- After hibernation the record starts anew. A connection used after a point and
  not since the machine woke is not known.
- If the worker dies in the moment between the memory going back and the machine
  running on, a caller that only waits is not told. One that sends is.
- The time is carried on where a packet has it at the place Linux puts it. A
  guest whose TCP puts it elsewhere may have idle connections that stand still.
- A firewall in the guest that drops what belongs to no connection drops that
  acknowledgement too. The machine's end then closes when it next sends.

### A point it cannot go to in place

In place a machine cannot go to a point

- of another machine, when there is more than that to copy;
- from before it was last stopped and started again by itself: it began with
  empty memory. A [live move](#the-proofs-on-a-server) keeps the memory;
- whose memory was merged with that of later ones, so that the two share no
  layer any more. Merging begins once a machine's memory has 32 layers, and the
  newest 16 points can always be reached in place. v0.1.25 merges those too;
- while it is paused, hibernated or stopped;
- when it boots from firmware, has room for memory or processors to be plugged
  in, or is set up to run virtual machines of its own (VMX is on, or on an AMD
  processor interrupts are held off for a switch between machines). The proofs
  below have no such machine.

`vx machine rewind` sees that by itself and starts the machine from the point,
in [three steps](control/bin/src/machine/to_point.rs). It is stopped at once,
if it runs. When its worker has let its disks go, one change that the cluster
agrees on puts [its record at the point](cluster/src/apply/go_to_point.rs): each
disk keeps its id and gets the layers it had there, and the machine is to run
from the point's memory. Then a worker starts it, as v0.1.25 starts a new
machine from a point. The answer says `started`.

It is still the machine it was: id, name, addresses, ports, ids of its disks,
points. The VMM process is a new one, so what was open to the machine is cut:
its TCP connections, its console, `vx machine exec`. The layers its disks had
since the point go, unless a point or another disk needs them.

All that can be looked up is looked up before the machine is stopped: whether
the point is of its tree, whether each disk is the one the point was taken with
or comes from the same one, whether the devices match, whether a worker has
room. A refusal there leaves the machine running. If a program of the cluster
dies on the way, the machine is stopped with the disks it had, or runs at the
point, or is on its way there. The same command, given again, takes it there.

For the last step the cluster has to have its rules raised to 14, which are new
here. It raises them by itself when every server has run this build for as long
as `raise_after` in the configuration says, an hour if it says nothing. Until
then such a point is refused, and in place a machine goes back all the same.
A cluster at these rules cannot go back to v0.1.25, and not on to v0.1.26,
which has other rules under the same number.

### What is refused

Each with a sentence of its own, and the machine is left as it was:

- a point that is not there any more, or of a machine it has nothing in common
  with. What an image holds does not count as in common;
- another disk in the place of one of the point's, for it would be written over;
- disks or nets that are not those of the point. Processors and memory of
  another size are the point's again after a start from there;
- another point than the one a machine is on its way to, while it is held still;
- a machine that is moving, or a point of it that is being taken;
- in place, a storage server of a build that does not know the record.

The storage server of v0.1.25 does not know the record either. It takes it for
the end of the log, and what was written after the rewind is lost. The build is
asked of the server the machine runs on and of no other. So every server of the
cluster has to run this build before a machine goes back on one of them, and
none may be given the older release again while there are disks of such a
machine: any server can take a disk over.

### How long it takes

From the command until a public port gives the point's answer again, on
[one hosted runner](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52691530619)
(EPYC 7763), 60 times each, asked every 4 ms from outside
([raw times](results/machine-rate-52691530619/machine-rate.csv)). The table is
in the [README](README.md). Which disk is the point's is looked up before the
clock starts. As much was written to memory as to disk. Of the 56.6 ms with
1 MiB written the command takes 20.7, and in 8.7 of those the machine is held
still: 0.4 for the disk and 5.3 for the memory. The rest passes until the web
server in the machine has answered. It depends on the runner:
[on an EPYC 9V45](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52693108380)
the rewind took [46.7 and 67.9](results/machine-rate-52693108380/machine-rate.txt),
the documented way 133.2 and 400.9, and a machine with its copy made before
120.3 and 177.9.

It does not depend on which point. In
[machine-points](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52701340741)
(EPYC 9V74) the shop with its database gave the right answer 126 ms after the
command in the median, [whether none, one, two or three points](results/machine-points-52701340741/machine-points.txt)
lay between the one it was at and the one it went to. Over four, 17 times, it was
163, though the machine was held still for less there, 30 ms against 46 to 48. After
0, 1, 16 or 64 MiB written it was 126, 127, 126 and 128. The disk took 0.4 ms in
the median. How long the machine is held still goes by the
memory given back, 47 ms here in the median.

A second rewind right after a large one does not wait for it either. What a
rewind hides stays in the log of the disk until the storage server has given it
back, and while that log is over its bound the machine's writes wait. Before
[layer.rs](worker/storage/src/engine/layer.rs) left the hidden part out, a second
rewind right after one that hid 400 MiB was held still for
[928 ms in the median and 1,946 at most](results/machine-again-52680765785/machine-again.txt)
([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52680765785),
EPYC 9V74, on 5a61142bb). Now it is
[5.1 and 8.5](results/machine-again-52687816562/machine-again.txt) (EPYC 7763).
All that one rewind hides is left out, and up to
1 GiB of what several hide together. Beyond that the writes wait until the
disk has caught up.

To a point of another machine it depends on how much lies between the two. From
the command until the public port gives the right answer, 30 times each, median
and 95th percentile in ms
([machine-across](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52702587623),
Xeon 6975P-C, [raw times](results/machine-across-52702587623/machine-across.csv)):

| MiB of memory and of disk | To the other's point, in place | To its own, in place | A new machine from the point, its disk copied before |
| --- | ---: | ---: | ---: |
| 1 and 1 | 46.6 / 51.8 | 36.2 / 41.3 | 133.7 / 147.1 |
| 16 and 16 | 75.1 / 80.9 | 38.0 / 52.2 | 131.5 / 141.3 |
| 64 and 64 | 171.3 / 178.6 | 49.4 / 58.1 | 133.9 / 144.6 |
| 256 and 64 | 325.7 / 332.3 | 64.0 / 68.7 | 140.3 / 151.9 |

So from 64 MiB on a new machine is faster. What going there in
place still gives is the same VMM process. Most of the time is the memory, which
is copied while the machine is held still: 12, 29, 79 and 225 ms in the median.
The disk takes 1, 8, 29 and 30.

### The proofs on a server

These proofs use this tree's programs and `vx` on a hosted runner. The logs
and raw files are beside each run. All but one use a cluster of one.

**[Three servers](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52767949771).**
A shop on Postgres moves live from worker A to worker B. There it goes back in
place to a point taken on A, and gives the right answer after 148.5 ms.

The [cluster](rewind-ci/three-servers.sh) is on one hosted runner (EPYC 9V74). One
server runs the control plane and ingress, the other two are the workers. Each
worker has its own network namespace, host module and local store. They share one
storage pool over NVMe/TCP and the runner's Linux kernel.

The shop has 1,000 orders at point 1 and 1,234 at point 2. After every rewind
[the proof](rewind-ci/machine-three.sh) compares with the point: a 4 MiB file read
directly from the disk, a file in RAM, the boot id, process ids and start times,
the number and sum of orders, the machine and disk ids, the address and the public port.

Each case ran [20 times](results/machine-three-52767949771/three.csv), with the same
outcome every time. Times are [medians](results/machine-three-52767949771/three.txt),
and answers are read at the public port.

| Case | Outcome, 20 of 20 |
| --- | --- |
| On A, the database is destroyed, then back to point 1 | Held still for 34.1 ms, right answer after 110.2 ms |
| On A, forward to point 2 | Held still for 20.2 ms, right answer after 187.5 ms |
| Moved live from A to B, then back on B to point 1, taken on A | Held still for 32.1 ms, right answer after 148.5 ms, 234.5 ms at most |
| Worker B is killed while the machine on A goes back. A disk write is slowed so that the kill lands in the middle | The same command finishes. Held still for 310.9 ms, right answer after 379.4 ms |
| The machine is paused. Its worker A is killed after the control plane has agreed to stop the machine | The [same command](control/bin/src/machine/to_point.rs) starts it from point 1 once A is back. Held still for 3.9 s, right answer after 4.1 s |
| Worker A is killed while its running machine goes back from point 2 to point 1 | The memory is lost, and the command ends with an error that says the state is unknown. The machine [boots by itself from its disk](results/machine-three-52767949771/cold.csv). The file and Postgres are both at point 2 if the kill came before the rewind's record on the disk (10 of 10), both at point 1 if it came after (10 of 10). Asking again brings back the memory and programs of point 1 too |

[A second full run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52769261610)
on a Xeon 6975P-C passed too. With the disk step left out on B (`-f mutant=three-disk`),
the proof [catches the first rewind after the move](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52767989919)
([files](results/machine-three-mutant-52767989919)).

**One server.**

| Proof | Result |
| --- | --- |
| [machine-rewind · back whole](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52687796984) | A machine with a web server is wrecked and taken back, then 20 times more, then to an earlier point and to the later one again. [Compared with the point](results/machine-rewind-52687796984/machine-rewind.log): every block of its disk, files held in memory, the running programs, what `vx machine get` says, the VMM process, the answer at the public port. Ten times a file is written, and the worker hears of a copy of the disk and of a rewind at once: a machine from each copy has the file, byte for byte. A machine made from a point goes back five times to a point of its own. With a disk plugged in since, the rewind is refused, says why, and the machine runs on. Stopped, started again, and for a point of the other machine, it is started from the point. |
| [machine-points · any point](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52701340741) | A shop on Postgres with five points, each with rows, files, memory and programs of its own. [200 jumps](results/machine-points-52701340741/machine-points.csv) to a random one, 81 to an earlier point and 79 to a later one: each time every block of the disk, the memory, the rows and the programs are that point's. Then a new machine from each of the five is right, and so is one from a point taken after a jump. With 50 points taken it goes to [the first six](results/machine-points-52701340741/machine-points.log), which are merged with later ones: to five in place, and from one it is started. Each time it is right. Hibernated and woken, it goes in place to a point from before that. |
| [machine-tree · any point of its tree](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52701672413) | Two machines of one tree, each with two disks. One goes in place to [a point of the other](results/machine-tree-52701672413/machine-tree.log) and back to its own, to those of before it was hibernated, and to one merged with 40 later ones. While it is hibernated, paused or stopped, and to a point from before it was stopped and started again, it is started from the point. Then either of them [30 times](results/machine-tree-52701672413/machine-tree.csv) to any of their points, 30 times in place. The command took 199 ms in the median and 995 at most, with up to 40 points taken since. What differs is read from the disk while the machine runs on, so most of it goes by the runner's disk. The machine stood still for 41 ms in the median and 216 at most. The module looks at each layer passed over once for 64 pages. In [its own test](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52730719242) going back past 50 layers takes 1.1 to 1.3 times as long as past 2; when it looked once for [each page](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52642970679), on `0efccf95e`, it was 6.9 times. Each time every block of both disks, the memory and the programs are the point's, and the id, the address and the public port are the machine's own. A point of a machine it has nothing in common with is refused, and so is a rewind with another disk in the place of the point's. 18 times the worker, the storage server or `virtax-control` is killed within 0.9 s of the command: each time the machine ends up running with the memory and the disks of one point. |
| [machine-across · how long to another's point](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52702587623) | Two machines that parted with 1, 16, 64 or 256 MiB of memory and up to 64 MiB of disk between them. One goes 30 times to the other's point, 30 times to its own, and 30 machines are made from the point, for [each amount](results/machine-across-52702587623/machine-across.txt). The table is above. |
| [suite · a million times back](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52706023994) | A memory goes back [a million times](results/suite-52706023994/suite-tree-1.log) on this module, which then keeps no more of the host's memory than before. With [a page](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52711352104) or [eight bytes](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52711851450) forgotten each time, the test fails. |
| [machine-kept · the storage server's own work](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52703057285) | After a rewind to the last point and one to an earlier point, [1.5 GiB are written](results/machine-kept-52703057285/machine-kept.log) over one place of the disk, so that the server writes 8 checkpoints and cleans its log. It is killed and started again. The points passed over are removed, and 2,112 of the 4,608 MiB in the pool come back. After each of these every block of the disks is what it was. The machine then still goes to every point left, and a new machine from each is right. Nothing was set for this but the detail of the server's log. |
| [machine-after · a machine like any other](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52703366829) | [50 times](results/machine-after-52703366829/machine-after.csv) two points are taken, work is done over them and the machine goes back to one of the two. Then a point is taken of it, a new machine is made from that point, and the machine itself is hibernated and woken. Each time the memory, the files, a program that has run all along and every block of the second disk are what they were at the point, on the machine and on the new one. |
| [machine-load · 1,000 times at work](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52693132596) | 1,000 of 1,000 with Postgres under pgbench, two processors, 64 MiB of its disk and 64 MiB of its memory being written over (7 MiB of disk per round in the median), and eight callers outside sending and taking bytes. Each time those, the rows and the programs running are the point's; every 100th time every block of the disk is. At the end another machine mounts a copy of its disk, which plays the journal, and `e2fsck` then finds nothing wrong. Held still for [25.5 ms in the median, 64 at most but for one of 400](results/machine-load-52693132596/machine-load.csv). The shop's right answer comes 705 ms after the command in the median. The eight callers are cut off by the rewind and come back at once, so they are served beside it. [Callers that wait half a second first](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52709776002), by turns with those that do not, 100 times each on one machine: [191 ms against 751](results/machine-load-callers-52709776002/machine-load.csv). That run has these programs, and only its callers are changed. [An earlier run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52580532119), on ce224e275 and an EPYC 9V45: 1,000 of 1,000, held still for [24.6 ms, 45.3 at most](results/machine-load-52580532119/machine-load.csv). |
| [machine-soak · an hour without a pause](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52695577511) | [776 rewinds](results/machine-soak-52695577511/machine-soak.log) of the shop at work to any of four points, with callers outside sending and taking bytes. Meanwhile 251 points are taken of a machine beside it, and a machine is started from each. Every rewind gives the point's memory, rows, files and programs, and eight times every block of the disks is compared. Held still for [55 ms in the median](results/machine-soak-52695577511/machine-soak.csv) to the newest point and for 177 to 205 to the other three, 409 at most. The VMM holds [880 KiB before and 1,052 after](results/machine-soak-52695577511/machine-soak.txt). The kernel memory that cannot be reclaimed, with the module's records among it, grew from 99 to 111 MiB in the hour, which is 4.1 in 20 minutes, and the storage server from 0.49 to 0.54 GB. Two more runs of 20 minutes leave one half out, and only the script differs for them. [With the rewinds left out](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52720117454) the first grew by [12.8 MiB, and the storage server from 0.95 to 1.88 GB](results/machine-soak-52720117454/machine-soak.txt). There the shop works and the points beside it are taken all the same. The [596 rewinds](results/machine-soak-52720117454/machine-soak.log) which that log counts are rounds of two seconds without one: the machine goes back only once before each of the two readings. [With the rewinds and no machine beside](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52720136427) they grew by [3.0 MiB and from 0.42 to 0.60 GB](results/machine-soak-52720136427/machine-soak.txt). |
| [machine-held · writes held back](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52699827698) | The disk of the storage server is slowed to 250 kB/s, for reads alone or for writes too, or the storage server stopped, while [16 to 29 reads and writes](results/machine-held-52699827698/machine-held.log) of the machine are under way. The rewind waits for them, 30 of 30 times, and both then and a second later every block of the disk and the 200 MiB of memory the reads could land in are the point's. |
| [machine-cut · a program dies on the way](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52699509129) | The worker's program or the storage server is killed while a rewind is under way. [18 times](results/machine-cut-52699509129/machine-cut.log) with a step held open: in 15 of them a disk had been told to go back, and the next worker or storage server finished the same rewind, 3 to 5 seconds after the kill and in the same VMM process; in 3 none had, and the machine ran on as it was. Then 40 times at any moment: each machine was at the point with all it has, and none was ended. 17 of the 40 commands had failed by the kill, and the next worker or storage server finished what they had begun. |
| [machine-tcp · open TCP connections](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52703709692) | A web server and Postgres behind public ports, and a second machine on the private net, over [200 rewinds](results/machine-tcp-52703709692/machine-tcp.csv) to two points, also to the same one twice. [1,213 of 1,213](results/machine-tcp-52703709692/machine-tcp.txt) connections used since the point are reset, after 21.3 ms in the median, 80.4 at the 95th percentile and 191 at most. Callers behind the public port that only wait: 19.4 ms (206 of them, 33.3 at most), and 19.5 on Postgres (200, 33.2); that send: 22.7 (206, 39.1), over HTTP 22.7 (199, 30.3). On the private net: 17.3 (200, 29.7) and 78.8 (200, 191). Before the first rewind the machine holds 12 connections that were used since, and after it and after the second to the same point none of them is left in `/proc/net/tcp`. The 8 idle ones live on, 21 of 21 checks inside the machine and 200 of 200 new connections work. A packet to the machine and back took 75 µs before the first point and 102 with the programs attached, on the private net 99 and 111. In [an earlier run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52656042369), on 32b3d13e9, it was 112 and 87, and 120 and 107, so the runner changes it as much as the programs do. |
| [machine-tcp-cases · the harder ones](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52704760306) | [Seven cases](results/machine-tcp-cases-52704760306/machine-tcp-cases.log). A connection older than the first point, with keepalives each second from both ends, lives on over three points and three rewinds. So does one whose last answer had arrived without the machine knowing it at the first point: back there it sends the answer again. After a jump between two points the machine's own end of a connection is closed too. So are both ends of one the machine opened itself, and of one used before its worker was started again. The worker is killed 20 times within 0.09 s of the command: each time the machine had gone back and the caller was reset. With no point left nothing is attached to its device. With 120,000 connections begun since the point, more than the record holds, the machine goes back and runs on, 65,218 are ended, and one that only waits hears of it after 0.48 s. A point then holds the machine as long as with few: 12.1 and 13.8 ms was the longest wait of a caller, in the median. |
| machine-mutant · each step taken out | With [the steps](rewind-ci/mutate.py) for [the disk](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52712879674), [the memory](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52713395417), [the devices](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52715553101), [the processors](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52715756715) and [the new random numbers](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52716110782) taken out one by one, machine-rewind fails each time: the disks are not the point's, the machine does not answer (three times), no new random numbers are given. It also fails when [the disk](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52715353928) or [the memory](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52715376498) goes to the last point where an earlier one was asked for, and when [the freeze agreed on for a copy](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52718874873) is not done before the rewind, or a machine made from a point, [taken for one that has lost its net](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52721817170), is refused the way to its own. Without [the wait for what is under way](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52716745093), machine-held fails in its first round: the machine does not answer any more after the rewind. In [an earlier run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52585523387), on 0888e316f, it still answered, and a read that came late lay in its memory. The storage server and the VMM each wait by themselves, so that one takes the wait out of both. Without [the mark on a machine half gone back](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52718655038), or with [an order whose end is not known taken for one that did nothing](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52718849935), machine-cut fails: the machine runs on. machine-tree fails when [the disks stay as they are](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52718899285), when [a point of any machine](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52719260916) is taken, and when [another disk with the same name](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52719456793) is written over. It also fails when what the other machine wrote up to its point is not copied, in [the memory](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52722182307) or on [the disks](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52722373447). With [a checkpoint that leaves out where the disk went back to](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52722739807), or [the layers passed over never taken out](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52724897542), machine-kept fails: the disks are not what they were, the room does not come back. machine-tcp fails when [the callers are not told](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52725103670). machine-tcp-cases fails when [the VMM takes no more than 4 MiB](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52725127306) of what is to be told at once, when [the machine's own end is not closed](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52725317259), when [a keepalive counts as use](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52727519622), when [an answer sent again counts as new](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52727898925), when [the caller sees the clock go back](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52727709696), and when [the programs stay attached](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52727923114) after the last point. |
| [machine-more · three questions of an owner](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52699041835) | Two rewinds ordered at the same moment, to two points, while the machine writes: both are carried out, one after the other, and [10 of 10 times](results/machine-more-52699041835/machine-more.log) the disk and the memory are of the same point (5 times the one, 5 times the other). A timer of 20 s, set 3 s before the point, rings 17.0 to 17.1 s after a rewind that came 10 s after the point: it goes on from where it was, and the clock says the time it is now. A download of 200 MiB is cut off by a rewind ten times, with its length announced and without. Each time `curl` ends with error 56, never with a short file that looks whole. |
| [machine-again · right after a large one](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52687816562) | A machine writes 400 MiB to its disk and goes back, and at once goes back again, [30 times](results/machine-again-52687816562/machine-again.csv), and then a third time. Held still for 97.6 ms at the first, 5.1 at the second and 5.0 at the third in the median, [8.5 and 7.5 at most](results/machine-again-52687816562/machine-again.txt) for the last two. [A second run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52698050755) on the same model: [98.9, 5.7 and 4.9, and 11.9 and 9.7 at most](results/machine-again-52698050755/machine-again.txt). |
| [machine-demo · the shop](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52697162061) | [The recording](results/machine-demo-52697162061/demo-1.cast) of [the demo](rewind-ci/demo.sh), a shop on Postgres that loses its database. It goes back to noon, on to the morning, and forward to noon again: 18, 17 and 15 ms for the commands, 116, 84 and 94 ms from the command to the shop's right answer. In [two](results/machine-demo-52697162061/demo-2.txt) [more takes](results/machine-demo-52697162061/demo-3.txt) the first rewind's are 18 and 125, 19 and 121. |

That all of the memory and every saved field of the processors and devices are
the point's is compared in the proofs of [the session](SESSION.md), which the
machine on a server shares.

## Inside the VMM

The rest of this file is about step 4: what goes back in the VMM, and how. Without
a server around it, a 512 MiB Linux guest that goes back and writes some pages,
again and again, does so many rounds in a second
([run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52708849656),
AMD EPYC 7763, [raw times](results/rate-52708849656/rate.csv)):

| Rounds in a second | 16 pages | 512 pages | 8,192 pages |
| --- | ---: | ---: | ---: |
| Rewind, until the pages are written | 874 | 444 | 103 |
| A machine started from the point, the same | 32 | 25 | 6 |
| Rewind, until the disk has answered as well | 728 | 412 | 101 |
| A machine started from the point, the same | 28 | 22 | 6 |

[SESSION.md](SESSION.md) has the times and how they were taken.

## Machine

| What | How |
| --- | --- |
| Memory | Put back: the module drops the pages written since the point, but for those the guest writes every round ([kept.rs](worker/vmm/src/vm/kept.rs)), which stay mapped and get the point's bytes copied over them. The owner of the layer is checked before and after, so a freeze by anyone else ends the session. |
| Registers, FPU, MSRs, pending events, debug registers | Put back on the same vCPU. |
| What the processor translated (TLB) | Cleared. A dropped page makes KVM flush, a page table that was copied over does not, and KVM_SET_SREGS flushes only when a control register changes. So the registers are given once with another CR3 and then as saved. This comes from reading KVM: on the nested runners the small guest reads the right page without it too. |
| Local APIC | Put back, twice. KVM works out the priority from what it noted of the last APIC, so the second time is what makes it right for a processor held in a handler. |
| TSC deadline timer | Cleared before the APIC, then armed as at the point. |
| DEBUGCTL | Put back only if the guest changed it. KVM on an AMD host that does not run the register itself logs every write of it, and the host is slow while its console is drawn. |
| How each range of the memory is cached (MTRRs) | Put back if the guest changed it. KVM keeps these registers and does not list them, so the saved state leaves them out. |
| Banks of machine-check errors | Not covered: they keep what they hold. KVM does not list them, and writes them only when the host injects an error, or the guest itself does. |
| Wall clock MSR | Put back before the memory, and only if the guest changed it: writing it makes KVM write the guest's memory at once. |
| KVM clock and TSC | Put back, and go on from there. The guest does not see the time that was dropped. With several processors each counter stands as far from the first one's as it did at the point. |
| A kick between processors (KVM_HC_KICK_CPU) | Cleared: KVM notes it apart from the processor's state, and one from after the point would wake a processor that was halted at it. |
| Interrupts between processors | Every processor is out of KVM before anything is saved or put back, so one that was sent is in the saved APIC of its receiver. |
| PIC, IOAPIC, PIT | Put back after the UART, whose restore raises its line. |
| ACPI PM timer, CMOS index, PCI address | Put back. |
| Hotplug and processor registers not yet read | Put back: kept beside the saved state, which leaves them out. |
| Generation ID, entropy page | Renewed by default, so that two runs from one point do not share random numbers. `Mode::Exact` repeats them. |

## UART

| What | How |
| --- | --- |
| Registers and FIFO | Put back. |
| Its interrupt | A raise by irqfd reaches the IOAPIC some time later, by way of a work queue, and could land after the rewind. A session raises the line by a call that is done when it returns. |
| Output already sent | Stays sent. A log cannot be taken back. |
| Input | A bare session has none. Of a machine on a server, what was typed since the point and not read yet is gone with the FIFO. |

## A virtio device

| Field | How |
| --- | --- |
| Configuration space, BARs | Put back. |
| `registered` (ioeventfds) | Follows the BAR. Every device that moved lets go of its addresses before any takes its own back, for two may have changed places. A refusal by KVM fails the rewind. |
| Feature selects and features, status, generation, config vector, queue select | Put back. |
| Queue sizes, vectors, addresses, enabled | Put back. |
| `held` (where each queue stood) | Cleared, then the point's. |
| `begun`, `thaws` | The queues start at the thaw, as for a restored machine. |
| `lost`, `unjoined`, `unusable` | Cleared: at the point they were not set. |
| `stale`, `started_again`, a needed reset | Cannot be at the point. After it, the status that goes back clears them. |
| `ending` (threads a reset left) | Joined before anything goes back. |
| `notify` (kicks) | Emptied. A request that was on a ring at the point needs no kick: a queue looks at its ring once when it starts. |
| MSI-X table, masks, enable | Put back. The irqfd routes follow, and a route KVM does not take fails the rewind. |
| MSI-X pending bits | Raised and undelivered: forgotten, then the point's bits. |
| Nets | Only on a server. A net has nothing but the positions of its rings; the frames that wait on its tap are dropped. |
| Assets | Only on a server. The machine writes none of these files, and files are only ever added to them. |
| Memory devices, vhost-user | Cannot be. |

## A disk

| What | How |
| --- | --- |
| A request in hand when the point is taken | Finished first, its answer is part of the point. |
| A request on a ring, not taken yet | On the ring at the point, served after every rewind. |
| A request in hand at the rewind | Finished, then its thread is joined, and only then do the memory and the disk go back. So its answer is dropped with the memory it was written to. The layers can only be changed by their sole owner, so a thread left over would be an error and not a race. |
| Blocks written before the point | Kept in a layer over the base, which is never written. |
| Blocks written since the point | In a second layer, which the rewind drops. |
| Flush | Answered after the writes before it, as the block backend does. |

## Connections over vsock

The machine has its side of every connection in its memory. The host's side is
in the VMM and belongs to a program that does not go back, so each connection is
one of three kinds.

| What | How |
| --- | --- |
| A connection open at the point and still held by the host | Put back: what the host had not read, what it had written and the machine had not taken, how much each side sent and took, and the answers owed. The host's program goes on with the same stream, and reads again what was unread at the point. Whoever waits on it is woken. That also holds if the machine ended it since. |
| One open at the point that the host let go of since | Put back and let go of at once, so the machine sees it end after every rewind. |
| One opened since the point | Reset for the host. The machine never knew of it. |
| The next port of the host | Put back. A port is passed over while the host still holds a reset connection on it. |
| The thread that serves the queues | Joined before anything goes back, as for a disk. |
| The transport reset event | Not sent. A machine started from a point gets one and drops its connections, as the host's side of them is gone there. |

What the host writes or reads while the machine is being taken back can fall on
either side of the rewind. A program should be done with both before it.

## What the comparison lets differ

The proofs compare the saved state after every rewind with that of the point.
These may differ, each with its reason in
[the test](worker/vmm/src/vm/rewind_test.rs):

| Field | Why, and the bound |
| --- | --- |
| Clocks: TSC, KVM clock, ACPI timer | They run while the state is read: less than 100 ms, and no trend over the rounds. |
| MSR 0x40000010 and 0x40000020 | KVM works them out when they are read. The guests cannot read them, which the test checks. |
| XSTATE_BV | Says which components were in use. One that was not is read with its first values, and those bytes are compared. An EPYC 7763 sets the bit for SSE by itself. |
| Accessed bit of an unusable segment | KVM on Intel sets it in every segment it is given (`__vmx_set_segment`). Such a segment holds nothing. |
