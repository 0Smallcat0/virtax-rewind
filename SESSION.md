# The session in the VMM

Under the command is a [session](worker/vmm/src/vm/rewind.rs) in the VMM that
takes a point and drops what came after it: memory, registers, clocks,
interrupt controllers, virtio devices, disk and open vsock connections. The
cost follows the pages the guest wrote since, not the size of the machine, and
a guest that does the same work again hardly pays for its faults a second time.
What follows measures the session by itself, with a Linux guest and no server
around it.

## Against a new machine from the same point

A 512 MiB Linux guest is taken back to a point and told to write some pages.
The time runs from the call until the guest has written them. All of it is
[one run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52481712607)
on one hosted runner (AMD EPYC 9V74), the ways taking turns, 150 to 294 times
each; the [raw times](results/rate-52481712607/rate.csv) are here.

| Median (95th percentile), ms | 16 pages | 512 pages | 8,192 pages |
| --- | ---: | ---: | ---: |
| Rewind in place | **0.9** (2.6) | **1.3** (8.4) | **5.5** (9.6) |
| Rewind in place, no page kept | 7.7 (10.3) | 16.1 (21.2) | 102 (106) |
| v0.1.25: a machine built beforehand, given the point's state | 4.9 (9.8) | 11.3 (54.3) | 94 (176) |
| v0.1.25: a machine started from the point | 11.4 (15.4) | 18.0 (42.4) | 100 (181) |

| Such rounds in a second, until the pages are written | 16 pages | 512 pages | 8,192 pages |
| --- | ---: | ---: | ---: |
| Rewind in place | **910** | **409** | **83** |
| A machine built beforehand | 52 | 34 | 8 |
| A machine started | 39 | 28 | 8 |

Counted on until the disk has answered a request of the guest as well:

| Rounds in a second, until the disk has answered | 16 pages | 512 pages | 8,192 pages |
| --- | ---: | ---: | ---: |
| Rewind in place | **641** | **353** | **78** |
| A machine built beforehand | 42 | 30 | 8 |
| A machine started | 35 | 26 | 8 |

A machine that was started has to be ended before the next round, 13 to 17 ms,
which counts in the rounds a second and not in the first table. Building one
beforehand is in none of them.

Most of a round is not the way back but what follows it: every page the guest
writes again leaves the guest, faults in the module and is copied, about 15 µs
each on these runners, which are virtual machines themselves. That holds for a
new machine as for dropped pages. So the pages a guest writes in every round
[stay its own](worker/vmm/src/vm/kept.rs) and get the point's bytes copied over
them. The first rounds after a change of work pay in full, up to 0.24 s once for
8,192 pages. The work changes six times for each size in this run, and the 95th
percentile at 512 pages shows it. A guest that never does the same twice gains
nothing from this and stays at the second row.

## What stands

Every row is one run on a hosted GitHub runner, with its raw files here.

| Proof | Result |
| --- | --- |
| [linux · the Linux guest](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52496533430) | Kernel 6.8 with an Alpine root, one processor, 512 MiB, its three disks, vsock, timer and console in use. [7,200 of 7,200 rewinds](results/linux-52496533430/linux.csv): 2,200 with every page in both views, every saved field and every sector of the disk compared, 100 of them with a disk request held in flight and 100 just after the guest had wiped its own disk; then 5,000 without a comparison. All of the guest's processes went on each time, after 58 ms in each of the first two rounds, when the guest faults on every page it writes, and within 27 ms in all others; 100 ms is a failure. The disk after the last compared one [has the hash of the point's](results/linux-52496533430/disk.txt), and `e2fsck` replays its journal and sets the counts of free blocks and inodes right, as after a power cut; a second pass finds nothing wrong. Eight mutations, each with one step taken out, fail with the expected words. That is an Intel Xeon 8573C. The same on [another one](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52496544383) and on [an AMD EPYC 9V45](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52496538918): all 7,200 within 60 and 40 ms. |
| linux · connections over vsock | In the same runs, [every round](results/linux-52496533430/vsock.csv): a program on the host reads an answer again that was unread at the point, asks on over the same connection and gets the answer that follows from the point's state, within 35 ms at most. A stream that had filled its window at the point goes on with the right numbers, a connection opened since is reset, and a new one is taken. Without putting the connections back the first round fails. |
| linux · several processors | The same proof with [two](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52496549697) and with [four processors](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52496555165): 7,200 of 7,200 each, within 40 and 33 ms. Putting back only the first processor fails. |
| [jumps · any of five points](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52580617178) | The Linux guest goes to a random one of five points, 2,000 times: 788 times to an earlier one and 787 to a later one, [every one of them](results/jumps-52580617178/jumps.csv) with every page in both views, every saved field and every sector of the disk compared. The same with [two](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52580627877) and [four processors](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52580637890). It is held still for 3.2, 4.6 and 6.1 ms in the median. With one processor, four points back take 3.7 ms and four points forward 2.9. [Three mutations](rewind-ci/jumps.sh) fail as expected: the memory or the disk goes to the last point whichever was asked for, or pages kept for the point before stay. |
| [c · every field](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52481668363) | 10,000 of 10,000 rewinds of a [small guest](rewind-ci/counter.S) ([all of them](results/c-52481668363/c.csv)): all memory equal in both views, every saved field equal but the clocks, an interrupt pending at the point delivered once each time, no descriptor or thread left behind. Eight mutations fail as expected. A machine that has been set up to run machines itself is refused: seen here on an AMD EPYC 7763 and on [an Intel runner](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52483262480). |
| [d · the memory](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52268512715) | The table below: dropping the written pages no longer depends on the size of the machine. |
| [the module's own suite](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52580652104) | [127 of 127 tests](results/suite-52580652104/suite-tree-1.log) pass on this module. One of them (`giving_up_a_large_layer_mostly_put_away…`) needs something to take at least 20 ms and now and then it is quicker: [alone, 25 times on each module](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52408666999), 4 times on that of v0.1.25 and twice on this one. |
| [b · the release call](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52261687384) | [1,000 releases](results/b-52261687384/b.csv) of 512 scattered pages in 8 MiB, each checked by SHA-256 in both views. Without the release the [first hash differs](results/b-52261687384/no-release.log). |
| [a · v0.1.25 from source](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52260129598) | [4.2 ms](results/a-52260129598/times.txt) for one Start call to a VMM that was already set up: the way there is without this. |

### The cost of the memory

Median of 200 releases each, in microseconds, both modules on the same runner
([raw times](results/d-52268512715)):

| Machine | 21 pages written: v0.1.25 | here | 512 pages written: v0.1.25 | here |
| --- | ---: | ---: | ---: | ---: |
| 8 MiB | 312 | 61 | 722 | 554 |
| 64 MiB | 2,224 | 67 | 3,454 | 1,472 |
| 512 MiB | 17,141 | 70 | 18,787 | 1,503 |
| 2,048 MiB | 69,841 | 72 | 72,907 | 1,553 |

[release.zig](worker/kernel/zig/release.zig) asked every page of the region
whether it had been written. It now goes from one written page to the next.

### What went wrong on the way

- [Run 52264232647](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52264232647)
  stopped at the first comparison: MSR 0x40000020 had moved. KVM works that
  register out of the clock when it is read, and the guest cannot read it. The
  test now bounds it by itself.
- [Run 52350006943](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52350006943)
  found one wrong register in round 7 of the Linux guest: the priority of the
  local APIC. `kvm_apic_set_state` in Linux 7.0 works the priority out before it
  renews what it noted of the interrupts in service, so a processor held in a
  handler keeps that handler's priority. The rewind gives the APIC twice.
- [Run 52362681681](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52362681681)
  found a halted processor running again after 1,969 good rounds with four of
  them. KVM notes the kick of a halted processor apart from its state, and one
  from after the point was still there. The rewind clears it.
- Copying over a page table does not flush what the processor translated with
  the old one, as dropping its page does. That was found by reading KVM and not
  by a failure. The small guest now maps another page after the point and says
  which one it reads first, and the rewind flushes. On the nested runners the
  test passes without the flush too, so it does not prove that one.
- A few rounds in ten thousand were late on AMD hosts, by up to 0.3 s, all of
  them on a grid of 5.0 s. Nothing in the machine was wrong. The rewind wrote
  DEBUGCTL back as it was, KVM there [logs each such write](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52385173350),
  and the host was busy drawing its console. Its log lets ten lines through
  every 5 s, which was the grid. The register is now written only when it
  changed, and the proof counts the lines of the host's log.
- [Run 52398566851](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52398566851)
  came to 150 rewinds a second at 512 pages, half of what it should. Some five
  pages change from round to round, and each quiet round made the session learn
  the guest's pages anew at the next noisy one, which costs two slow rounds.
  Only a jump in the pages amiss does that now: 277 on
  the same kind of processor.

## How a rewind goes

1. The vCPU leaves KVM, each exit carried out. The threads that serve the disks
   finish the request in hand and are joined: nothing can write the memory or
   the disk after this.
2. The pages the guest writes every round get the point's bytes copied over
   them; the module drops all others written since the point.
3. The disk drops the blocks written since. Each device forgets what it raised
   and was asked, and takes the state it had at the point. The host's side of the
   vsock connections goes back to it too; one opened since is reset.
4. The UART, the interrupt controllers, the registers and the clocks go back.
5. The queues start again at the place on their rings they had, and the vCPU
   runs.

[REWIND.md](REWIND.md) goes through every field: what puts it back, what is
cleared first, and what is refused.

## What the session by itself does not do

A fixed amount of memory and of processors, and a boot from a kernel. One point
a session. Started by itself, without a server, it takes no network device, no
assets and no vhost-user block. Its disk needs a base that cannot change (a
sealed memory file); what the guest writes is kept in memory over it. A device
that waits for its driver to reset it when a point is asked for is refused, and
the machine runs on.

## Run it

Under **Actions → Rewind → Run workflow** choose a proof; its files are kept as
an artifact. `linux` is the Linux guest ([its program](rewind-ci/guest.c),
[the test](worker/vmm/src/vm/rewind_linux_test.rs)), `rate` times it against
machines started from the same point, `c` is the small guest, `d` the memory,
`suite` the module's own tests.
