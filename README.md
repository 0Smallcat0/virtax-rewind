# Rewind in place for Virtax

```console
$ POINT=$(vx machine capture $M --name before --json | jq -r .id)
$ vx machine exec $M -- sh -c "rm -rf /var/lib/postgresql/*; pkill -9 postgres"
$ vx machine rewind $M $POINT
The machine mch_1dff87875f8652d6d3f1 is back at the point pnt_eb2b488493f26ce015f8. It was held still for 12.1 ms.
```

The database is there again and its web server answers with the rows of the
point, at the same public port. [Virtax v0.1.25](https://github.com/boxd-sh/virtax/tree/v0.1.25)
goes back to a point by starting another machine from it, with another id and
another address, to which the port has to be moved. Here the machine itself
goes back:

| Of the machine | After `vx machine rewind` |
| --- | --- |
| Id, name, address, public ports, console, VMM process | The same ones, never let go |
| Disks | Every block as at the point; the disk's id and its record stay |
| Memory, running programs, devices | As at the point |
| Clock and random numbers | The time it is now, new random numbers, as in a machine started from the point |
| TCP connections | Go on where neither end has moved since the point; the others are reset |
| Anything that cannot go back | Refused with a sentence that says why, and the machine runs on |

From the command until a public port gives the point's answer again, the ways
taking turns on [one hosted runner](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52501846712)
(Xeon 6975P-C), 60 times each, asked every 4 ms from outside
([raw times](results/machine-rate-52501846712/machine-rate.csv)):

| Median (95th percentile), ms | 1 MiB written since | 64 MiB written since |
| --- | ---: | ---: |
| `vx machine rewind` | **33.7** (43.5) | **50.5** (60.8) |
| v0.1.25, as documented: copy of the disk, machine from the point, port routed to it | 129.8 (140.2) | 135.7 (150.6) |
| The same with the copy made before the clock starts | 117.5 (130.1) | 122.1 (138.9) |

Which disk is the point's is looked up before the clock starts too. As much was
written to memory as to disk. Of the 33.7 ms the command takes 11.8, and in 4.2
of those the machine is held still: 0.3 for the disk and 2.0 for the memory. The
rest passes until the web server in the machine has answered. It depends on the
runner: on [a Xeon 8573C](results/machine-rate-52481717066/machine-rate.csv) the
rewind took 51.7 and 63.7, a machine with its copy made before 124.1 and 152.3.

The [demo](rewind-ci/demo.sh) is a shop on Postgres that loses its database.
[REWIND.md](REWIND.md#a-machine-on-a-server) has the order of the steps between
the VMM, the worker and the storage server, and why no write from before the
rewind can reach the disk after it.

## What it does not do

A machine goes back to the last point taken of it, and to no earlier one. It
does so while its memory still lies over that point: not once it has moved,
hibernated or been started again, or its worker's program has. Its processors,
memory, disks and nets have to be those of the point. A machine that boots from
firmware, that has room to be given more memory or processors, or that is set up
to run machines of its own, is refused.

Should the VMM, the worker or the storage server die while a machine goes back,
the machine is ended and says why. It then starts again from its disks, each of
them at the point or as it was before.

Every server of a cluster has to run this build before a machine goes back on
one of them, and none may be given the older release again while there are disks
of such a machine: v0.1.25 does not know the record that takes a disk back, and
loses what was written after it. The command is in `vx` and the Rust SDK, not in the others.

## The proofs on a server

Each builds every program of this tree on a hosted runner, installs a cluster
of one with them and uses `vx`. The logs and raw files are beside each run.

| Proof | Result |
| --- | --- |
| [machine-rewind · back whole](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52481681428) | A machine with a web server is wrecked and taken back, then 20 times more. [Compared with the point](results/machine-rewind-52481681428/machine-rewind.log): every block of its disk, files held in memory, the running programs, what `vx machine get` says, the VMM process, the answer at the public port. Then every refusal is asked for: a point of another machine, an earlier point, a disk plugged in since, a stopped machine, one started again. Each says why, and the machine runs on. |
| [machine-load · 1,000 times at work](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52481720945) | 1,000 of 1,000 with Postgres under pgbench, two processors, 64 MiB of its disk and 64 MiB of its memory being written over, and eight callers outside sending and taking bytes. Each time those, the rows and the programs running are the point's; every 100th time every block of the disk is. At the end another machine mounts a copy of its disk, which plays the journal, and `e2fsck` then finds nothing wrong. Held still for [27.4 ms in the median, 50.9 at most](results/machine-load-52481720945/machine-load.csv). |
| [machine-held · writes held back](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52481725292) | The disk of the storage server is slowed to 250 kB/s, or the storage server stopped, while [8 to 28 reads and writes](results/machine-held-52481725292/machine-held.log) of the machine are under way. The rewind waits for them, 20 of 20 times, and both then and a second later every block of the disk and the 200 MiB of memory the reads could land in are the point's. |
| [machine-cut · a program dies on the way](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52493816780) | The worker's program or the storage server is killed while a rewind is under way. [Twelve times](results/machine-cut-52493816780/machine-cut.log) with the step between the disks and the memory held open, six of them with the first disk back and the second not: the machine is ended, says why, and starts again from its disks; where no disk had been told to go back, it runs on as it was. Then 40 times at any moment. In [three](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52493812203) [such runs](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52493807459) no machine ran on with a memory that was not that of its disks. |
| machine-mutant · each step taken out | With [the steps](rewind-ci/mutate.py) for [the disk](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52493835432), [the memory](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52493840302), [the devices](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52493844929), [the processors](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52493849396) and [the new random numbers](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52493854063) taken out one by one, machine-rewind fails each time: the disks are not the point's, the machine does not answer (three times), no new random numbers are given. Without [the wait for what is under way](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52493859082), machine-held fails in its first round: a file in the machine can no longer be read. The storage server and the VMM each wait by themselves, so that one takes the wait out of both; without the storage server's alone the VMM's still holds. Without [the mark on a machine half gone back](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52493863721), or with [an order whose end is not known taken for one that did nothing](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52493868376), machine-cut fails: the machine runs on. |
| [machine-demo · the shop](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52497234371) | [The recording](results/machine-demo-52497234371/demo-1.cast) of the demo above: 23 ms for the command, 161 ms from the command to the shop's right answer; in [two](results/machine-demo-52497234371/demo-2.txt) [more takes](results/machine-demo-52497234371/demo-3.txt) 24 and 164, 25 and 197. |

That all of the memory and every saved field of the processors and devices are
the point's is compared in the proofs of the session below, which the machine on
a server shares.

## The session in the VMM

Under the command is a [session](worker/vmm/src/vm/rewind.rs) in the VMM that
takes a point and drops what came after it: memory, registers, clocks,
interrupt controllers, virtio devices, disk and open vsock connections. The
cost follows the pages the guest wrote since, not the size of the machine, and
a guest that does the same work again hardly pays for its faults a second time.
What follows measures the session by itself, with a Linux guest and no server
around it.

### Against a new machine from the same point

A 512 MiB Linux guest is taken back to a point and told to write some pages.
The time runs from the call until the guest has written them. All of it is
[one run](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52481712607)
on one hosted runner (AMD EPYC 9V74), the ways taking turns, 150 to 294 times
each; the [raw times](results/rate-52481712607/rate.csv) are here.

| Median (95th percentile), ms | 16 pages | 512 pages | 8,192 pages |
| --- | ---: | ---: | ---: |
| Rewind in place | **0.9** (2.6) | **1.4** (8.4) | **5.5** (9.6) |
| Rewind in place, no page kept | 7.7 (10.3) | 16.1 (21.2) | 102 (106) |
| v0.1.25: a machine built beforehand, given the point's state | 5.0 (9.8) | 11.3 (54.3) | 94 (176) |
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

### What stands

Every row is one run on a hosted GitHub runner, with its raw files here.

| Proof | Result |
| --- | --- |
| [linux · the Linux guest](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52496533430) | Kernel 6.8 with an Alpine root, one processor, 512 MiB, its three disks, vsock, timer and console in use. [7,200 of 7,200 rewinds](results/linux-52496533430/linux.csv): 2,200 with every page in both views, every saved field and every sector of the disk compared, 100 of them with a disk request held in flight and 100 just after the guest had wiped its own disk; then 5,000 without a comparison. All of the guest's processes went on each time, after 58 ms in each of the first two rounds, when the guest faults on every page it writes, and within 27 ms in all others; 100 ms is a failure. The disk after the last compared one [has the hash of the point's](results/linux-52496533430/disk.txt), and `e2fsck` replays its journal and sets the counts of free blocks and inodes right, as after a power cut; a second pass finds nothing wrong. Eight mutations, each with one step taken out, fail with the expected words. That is an Intel Xeon 8573C. The same on [another one](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52496544383) and on [an AMD EPYC 9V45](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52496538918): all 7,200 within 60 and 40 ms. |
| linux · connections over vsock | In the same runs, [every round](results/linux-52496533430/vsock.csv): a program on the host reads an answer again that was unread at the point, asks on over the same connection and gets the answer that follows from the point's state, within 35 ms at most. A stream that had filled its window at the point goes on with the right numbers, a connection opened since is reset, and a new one is taken. Without putting the connections back the first round fails. |
| linux · several processors | The same proof with [two](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52496549697) and with [four processors](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52496555165): 7,200 of 7,200 each, within 40 and 33 ms. Putting back only the first processor fails. |
| [c · every field](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52481668363) | 10,000 of 10,000 rewinds of a [small guest](rewind-ci/counter.S) ([all of them](results/c-52481668363/c.csv)): all memory equal in both views, every saved field equal but the clocks, an interrupt pending at the point delivered once each time, no descriptor or thread left behind. Eight mutations fail as expected. A machine that has been set up to run machines itself is refused: seen here on an AMD EPYC 7763 and on [an Intel runner](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52483262480). |
| [d · the memory](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52268512715) | The table below: dropping the written pages no longer depends on the size of the machine. |
| [the module's own suite](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52495953673) | [123 of 123 tests](results/suite-52495953673/suite-tree-1.log) pass on this module. One of them (`giving_up_a_large_layer_mostly_put_away…`) needs something to take at least 20 ms and now and then it is quicker: [alone, 25 times on each module](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52408666999), 4 times on that of v0.1.25 and twice on this one. |
| [b · the release call](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52261687384) | [1,000 releases](results/b-52261687384/b.csv) of 512 scattered pages in 8 MiB, each checked by SHA-256 in both views. Without the release the [first hash differs](results/b-52261687384/no-release.log). |
| [a · v0.1.25 from source](https://github.com/0Smallcat0/virtax-rewind/actions/runs/52260129598) | [4.2 ms](results/a-52260129598/times.txt) for one Start call to a VMM that was already set up: the way there is without this. |

#### The cost of the memory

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

#### What went wrong on the way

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

### How a rewind goes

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

### What the session by itself does not do

A fixed amount of memory and of processors, and a boot from a kernel. One point
a session. Started by itself, without a server, it takes no network device, no
assets and no vhost-user block. Its disk needs a base that cannot change (a
sealed memory file); what the guest writes is kept in memory over it. A device
that waits for its driver to reset it when a point is asked for is refused, and
the machine runs on.

## Run it

Under **Actions → Rewind → Run workflow** choose a proof; its files are kept as
an artifact. The proofs called `machine-…` build every program of this tree,
put them in the place of those of an installed v0.1.25 and work with `vx`
alone; `machine-demo` is the shortest. The
[workflow](.github/workflows/rewind.yml) clears disks and changes the network
of its runner, so it is meant for a disposable one. `linux` is the Linux guest
([its program](rewind-ci/guest.c),
[the test](worker/vmm/src/vm/rewind_linux_test.rs)), `rate` times it against
machines started from the same point, `c` is the small guest, `d` the memory,
`suite` the module's own tests. `fuzz` is the fuzzer, and its filters say what
of: `first` and `seeds` are the planted bug, `lwip` and `linux` the two targets,
with the words explained in [fuzz-lwip.sh](rewind-ci/fuzz-lwip.sh) and
[fuzz-linux.sh](rewind-ci/fuzz-linux.sh), as in `linux seed=2 seconds=300`. The
inputs that crash or hang a target come out encrypted, since some may be news to
its maintainers.

The [license terms](LICENSE) of Virtax apply, GPL-2.0-only for the module and
PolyForm Noncommercial with the Virtax exception for the VMM.

Required Notice: Copyright (c) 2026 Azin Tech Operating Company B.V.

## Upstream Virtax README

![Virtax](.github/assets/virtax-logo-light.png#gh-light-mode-only)
![Virtax](.github/assets/virtax-logo-dark.png#gh-dark-mode-only)

<p align="center">
  Virtax is a source-available, fully integrated, and performance focused virtualization platform, built to be built on.<br>
  Fast microVMs, orchestration across nodes, storage and network management, all under a unified, easy to use API.
</p>

<p align="center">
  <b>Free for individuals, homelabs, non-profits and companies under 25 people and $10M revenue.</b><br>
  Build your product on it. Once it makes you significant money, you buy a license.
</p>

<p align="center">
  <a href="#install"><b>Install</b></a> ·
  <a href="#an-example">Example</a> ·
  <a href="https://docs.virtax.dev">Docs</a> ·
  <a href="#more-examples">SDK examples</a> ·
  <a href="#license">License</a> ·
  <a href="https://discord.gg/ka46ermEUB">Discord</a>
</p>

<br>

## Why

Virtualization workloads are changing. It is no longer about running a few dozen virtual machines with no idea what runs inside them. It is about running the same kind of machine at huge scale: hundreds of thousands of CI jobs, AI sandboxes or game servers. You control what runs inside, and you want to own the compute layer too, usually for a multi-tenant product.

Modern microVM hypervisors such as [Firecracker](https://github.com/firecracker-microvm/firecracker) fit these workloads well. What they lack is the infrastructure around them that traditional virtualization platforms such as [ESXi](https://www.vmware.com/products/cloud-infrastructure/vsphere) provide: orchestration, integrated storage and networking, live migration and backups.

That is why we built Virtax: a general-purpose virtualization platform for microVM workloads. It brings copy-on-write primitives for storage and memory, a clean network abstraction, and orchestration across bare-metal machines.

## What is Virtax?

Virtax is a virtualization platform, purpose-built for running thousands of machines at the same time, all started from a template: sandboxes, AI agents, CI jobs, or whatever you build on top. A template is a snapshot of a running machine, so every new machine starts already booted and set up. Compute, storage and network are one system behind one API. Virtax runs workloads in copy-on-write virtual machines, from microVMs that start straight from an OCI image to full virtual machines with [UEFI boot](https://github.com/cloud-hypervisor/edk2). It combines the speed and efficiency of microVMs with built-in orchestration: live migration, placement and detached storage.

## Overview

The main components of Virtax are a virtual machine monitor (VMM), written in Rust on the Linux Kernel Virtual Machine (KVM), and the platform around it: a control plane that places machines across your servers, storage for disks and memory on shared block storage, an S3 bucket or a Google zonal bucket, a network, and ingress. Virtax has a [zero-compromise](#zero-compromise) design. It does not trade performance for live migration, for placement on any server, or for storage that is detached from compute. Memory and disks are copy-on-write by default (memory through a kernel module of our own), and a machine's state lives in the shared storage, so no machine is tied to the server it runs on. This is what makes a clone of a running machine usable in a fraction of a second, lets a machine hibernate and wake on another server, and lets it move while it runs. Virtax is made to be built on. Everything is one API and four things you make with it: machines, disks, networks and points (snapshots of a running machine). The product, the tenant model and the billing on top are yours.

Virtax is built by [Boxd](https://boxd.sh), from the technology that runs its sandboxes. Its source is public; see [License](#license).

## Zero compromise

Workloads now range from a few long-lived servers to thousands of short-lived machines that start in bursts and run in parallel. **Zero compromise means everything a modern workload needs, in one system**: the virtualization of a modern hypervisor and the orchestration of a full platform.

- **Full virtualization platforms ([ESXi](https://www.vmware.com/products/cloud-infrastructure/vsphere), [Proxmox](https://www.proxmox.com/en/products/proxmox-virtual-environment/overview), [OpenStack](https://www.openstack.org/)).** ESXi became the standard because it is a whole platform: install it on a server and you get virtual machines through an API, with storage and network included. But these platforms were built for a company's long-lived servers. A new VM takes seconds, and a running VM cannot be forked with its memory onto another server.
- **Modern hypervisors ([Firecracker](https://github.com/firecracker-microvm/firecracker), [Cloud Hypervisor](https://github.com/cloud-hypervisor/cloud-hypervisor)).** They made the VM itself fast: it starts in a fraction of a second and can be snapshotted with its memory. But each is one process that runs one VM on one host. Placement, shared storage, the network between hosts and everything else a cluster needs is yours to build.
- **Virtax.** Both in one system: our own modern hypervisor, inside a full platform. Memory and disks are copy-on-write, a machine live-migrates and can be placed on any server, storage is detached from compute, and none of that is paid for in performance. It is optimized for overprovisioning.

## Performance

Measured on build `e446862e` in December 2026, on two workers with AMD EPYC processors, by the test suite in `worker/try/nightly`: a machine made from an OCI image runs its first command 0.69 s after the call, and one started from a point 0.09 s after. Hibernating takes 0.16 s and waking 0.09 s. A live move holds the machine still for 31 ms at the median and 55 ms at p99, over 390 moves under load. An fsync from inside a machine returns in 0.08 ms. [Performance](https://docs.virtax.dev/internals/performance) says how each figure is measured, on what, and what it means.

## The four primitives

Everything on Virtax is made from four components, we like to call the virtax primitives. Understand them and you understand the whole system.

![The four primitives of Virtax: machine, disk, network and point](.github/assets/primitives-light.png#gh-light-mode-only)
![The four primitives of Virtax: machine, disk, network and point](.github/assets/primitives-dark.png#gh-dark-mode-only)

| Primitive | What it is | What you do with it |
|---|---|---|
| **Machine** | A KVM virtual machine on our own VMM in Rust. It starts from an OCI image like a container, or boots its own operating system through UEFI. Its disks live in shared storage, so it is not tied to the server it runs on. | create, start, stop, pause, resume, hibernate, wake, move, resize, plug and unplug devices, capture |
| **Disk** | Block storage that exists on its own and outlives its machine. It is copy-on-write: a copy takes no time and no space until something writes to it. | create (empty, from an OCI image or from a URL), copy, grow, pin to every server, remove |
| **Network** | A private network for a set of machines: they reach each other, and nothing on another network reaches them. eBPF programs on every server enforce it, with no bridges and no VLAN per network. | create, remove; a machine joins through a net, with its own address and egress rules |
| **Point** | A machine at one instant: memory, processors, devices and disks. Taking one copies nothing, because memory is copy-on-write too, through our own kernel module. Machines started from it share its memory, so a clone is usable in 0.27 s. | capture from a machine; start new machines from it on any server; pin it to every server so they start without reading the pool |

Together: capture a machine to snapshot it, start machines from the point to fork it, keep the point as a template, and start from an older point to roll back.

## Install

Install `vx`, the command line, on Linux or macOS:

```sh
curl -fsSL https://storage.googleapis.com/virtax-releases/install-vx.sh | sh
```

To run Virtax on your own servers, `virtax-install` sets up the whole cluster over SSH from one file that describes it. [Install a cluster](https://docs.virtax.dev/setup/install) walks through it, from what the servers need to the first `vx node list`. A Terraform stack that makes the servers can write that file with the [`virtaxinstall` provider](https://docs.virtax.dev/setup/install/terraform).

## The parts

![How the parts of Virtax fit together: control nodes, workers with their machines, ingress, and the shared storage pool](.github/assets/parts-light.png#gh-light-mode-only)
![How the parts of Virtax fit together: control nodes, workers with their machines, ingress, and the shared storage pool](.github/assets/parts-dark.png#gh-dark-mode-only)

**Control nodes** hold the cluster's state and serve the API. They agree on every change before anything acts on it. With three of them the cluster keeps working while one is down, and with five while two are.

**Workers** run the machines. Each worker has a virtual machine monitor per machine, a storage server that serves the machines' disks from the pool, and a network that gives every machine its addresses.

**Ingress nodes** are where the outside reaches the cluster. They hold the public addresses, and they send what arrives to the right machine: public ports, SSH gateways, and hosts reached by a name in DNS, with certificates the cluster gets and renews.

**The console** is a web page served beside every control node. You sign in with your organization's identity provider and see and change everything the API offers.

**`vx`** is the command line. Every command maps to one operation of the API.

**`virtax-install`** sets up a cluster on your servers over SSH from one file that describes it, and upgrades it one node at a time.

**The SDKs** are a TypeScript library, the npm package `virtax`, a Rust crate, the crate `virtax` on crates.io, and a Python package, `virtax` on PyPI, for programs that make and manage machines.

## An example

Install `vx`, and sign in once. `vx login` shows a code, and you approve it in the console:

```text
$ curl -fsSL https://storage.googleapis.com/virtax-releases/install-vx.sh | sh
$ vx login --api https://api.example.com
```

Make a network, and a disk from an image. The command answers at once, and the disk is ready when the image has been fetched and turned into a block device:

```text
$ vx network create --name web
  ID: net_7c1e5a90b2d44f0e8a31
Name: web

$ vx disk from-image docker.io/library/busybox:1.37 --name web-boot
   ID: dsk_0b9f37c2e15a4d6b9e70
 Name: web-boot
 Size: 0 B
State: making

$ vx disk wait dsk_0b9f37c2e15a4d6b9e70
The disk dsk_0b9f37c2e15a4d6b9e70 is ready.
```

Start a machine from the disk, with two processors, 2 GiB of memory and a net on the network. The words after `--` are the command it runs, in place of the image's:

```text
$ vx machine create dsk_0b9f37c2e15a4d6b9e70 --name web-1 --cpus 2 --memory 2G \
    --net eth0=net_7c1e5a90b2d44f0e8a31 -- httpd -f -p 8080
        ID: mch_4e2d81f6a09c4b37d512
      Name: web-1
      Kind: oci
     Phase: stopped → running
    Worker: worker-2
Processors: 2 of at most 2
    Memory: 2 GiB of at most 2 GiB
   Devices: boot  block  dsk_0b9f37c2e15a4d6b9e70
            eth0  net  net_7c1e5a90b2d44f0e8a31  10.64.0.2  out: everything
   Command: httpd -f -p 8080
 Variables: PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
```

The answer comes as soon as the cluster has placed the machine. A moment later its worker has booted it and the command runs, and `vx machine get` shows `Phase: running`. Init gives the machine its name as its host name:

```text
$ vx machine exec mch_4e2d81f6a09c4b37d512 -- hostname
web-1
```

Take a point of it while it runs. The machine is held still for an instant and runs on. The point is ready once its memory and disks are in the pool:

```text
$ vx machine capture mch_4e2d81f6a09c4b37d512 --name web-1-ready
        ID: pnt_a83c0e6d27f14b59c6e2
      Name: web-1-ready
   Machine: mch_4e2d81f6a09c4b37d512
     Ready: no
      Kind: oci
Processors: 2
    Memory: 2 GiB
     Disks: boot  dsk_5d10fa7c93e24c08b1a6

$ vx point wait pnt_a83c0e6d27f14b59c6e2
The point pnt_a83c0e6d27f14b59c6e2 is ready.
```

A machine started from the point needs a boot disk of its own, a copy of the point's. It carries on where `web-1` was, with `httpd` already running, on whichever worker has room:

```text
$ vx disk copy dsk_5d10fa7c93e24c08b1a6 --name web-2-boot
       ID: dsk_e7b2c4198a3f4d60b5c9
     Name: web-2-boot
     Size: 10 GiB
    State: ready
    Image: docker.io/library/busybox:1.37
  Command: sh
Variables: PATH

$ vx machine create dsk_e7b2c4198a3f4d60b5c9 --point pnt_a83c0e6d27f14b59c6e2 --name web-2 \
    --net eth0=net_7c1e5a90b2d44f0e8a31
```

`web-2` gets an address of its own on the network. [Points](https://docs.virtax.dev/concepts/points) says what else a machine from a point keeps and what changes.

## More examples

The SDKs come with short programs for the things people build most:

- [Fork a running machine](sdk/typescript/examples/fork.ts) ([Rust](sdk/rust/examples/fork.rs))
- [A template for every new machine](sdk/typescript/examples/template.ts)
- [Roll back to an earlier point](sdk/typescript/examples/rollback.ts)
- [Hibernate and wake](sdk/typescript/examples/hibernate.ts) ([Rust](sdk/rust/examples/hibernate.rs))
- [Resize, plug in a disk, move to another worker](sdk/typescript/examples/operate.ts) ([Rust](sdk/rust/examples/operate.rs))
- [Reach a machine from the outside](sdk/typescript/examples/ingress.ts) ([Rust](sdk/rust/examples/ingress.rs))
- [A fresh machine with a network and a data disk](sdk/typescript/examples/fresh-machine.ts) ([Rust](sdk/rust/examples/fresh_machine.rs))

## The programs

| Program | Where it runs | Directory |
|---|---|---|
| `virtax-control` | every control node | `control/` |
| `virtax-console` | beside every control node | `console/` |
| `virtax-worker` | every worker, with `virtax-storage` and one `virtax-vmm` per machine | `worker/` |
| `virtax-ingress` | every ingress node | `ingress/` |
| `virtax-init` | inside every oci machine, on virtax's own kernel | `guest/` |
| `vx` | your computer | `cli/` |
| `virtax-install` | your computer | `installer/` |
| `virtax` on npm | your programs | `sdk/typescript/` |
| `virtax` on crates.io | your Rust programs | `sdk/rust/` |
| `virtax` on PyPI | your Python programs | `sdk/python/` |

Every node runs Linux on x86-64 or arm64, and one cluster can have workers of both: a Debian-based distribution such as Ubuntu 24.04 or later or Debian 13, Fedora 43 or later, or RHEL 10 and its rebuilds on a newer kernel than their own 6.12. Workers need KVM and a kernel of 6.17 or later, which DKMS builds virtax's host module for. Every node, and the computer `vx` and `virtax-install` run on, needs the GNU C library 2.34 or later (Ubuntu 22.04, Debian 12 and later); `up` refuses a node with an older one. On 2.34 to 2.38, `virtax-worker`, `virtax-ingress` and `vx` print "weak version \`GLIBC_2.39' not found" when they start: it is harmless, and names a function they use only where the library has it. [Install a cluster](https://docs.virtax.dev/setup/install) says how to set up a cluster from a release. To build everything from this repository on Ubuntu 24.04, run `./setup` once to install what the build needs, then `./check`, which builds every program and runs its tests.

## Documentation

The documentation at [docs.virtax.dev](https://docs.virtax.dev) explains each part in more detail:

- [Overview](https://docs.virtax.dev)
- [Machines](https://docs.virtax.dev/concepts/machines)
- [Disks](https://docs.virtax.dev/concepts/disks)
- [Networks](https://docs.virtax.dev/concepts/networks)
- [Points, hibernation and moving](https://docs.virtax.dev/concepts/points)
- [Reaching machines from the outside](https://docs.virtax.dev/concepts/reaching-machines)
- [Running a cluster](https://docs.virtax.dev/setup/workers)
- [vx](https://docs.virtax.dev/reference/vx), the [TypeScript SDK](https://docs.virtax.dev/reference/typescript-sdk) and the [Python SDK](https://docs.virtax.dev/reference/python-sdk)
- [Install a cluster](https://docs.virtax.dev/setup/install)
- [Monitoring](https://docs.virtax.dev/setup/monitoring)
- [How it works inside](https://docs.virtax.dev/internals/cluster-state)

## What we are working on next

**Making Virtax easier to self-host**

- Installer support for cloud providers, starting with GCP and AWS
- More storage integrations: our own simple distributed block storage with RDMA support (source coming soon)
- IPv6 for machines
- More host distributions: Secure Boot, and kernels built with clang

**Making Virtax easier to extend**

- Simpler configuration for custom Linux kernels and inits on OCI machines
- More examples of how the SDK and the host and guest services work
- More integration points: eBPF programs, plugins for placement, custom API endpoints, metering, and many other places
- Virtax Apps: install them in a cluster and let your team use higher abstractions on top of the same compute layer, such as managed databases, managed Kubernetes and AI sandboxes

**Making Virtax safer**

- Hardening: a sandbox around each machine's VMM and an identity for every node
- RBAC and identity management

**Making Virtax run on more hardware**

- GPU virtualization with live migration support

**Making Virtax faster**

- Performance work is always ongoing: faster wakes and moves, and larger clusters

**Making Virtax available to everyone**

- Windows support for the `vx` CLI

## Community

Questions, ideas, or something you built on Virtax: join us in #virtax on the [boxd Discord](https://discord.gg/ka46ermEUB). Bugs and feature requests go to [GitHub issues](https://github.com/boxd-sh/virtax/issues).

## License

**Build on Virtax.** Use it for anything: at home, for research, at a non-profit, or as the base of your own product. It is free until you make significant money with it, meaning your company has 25 or more people or $10M or more in revenue. Then you buy a commercial license, and that pays for the work on Virtax.

**Your code is yours.** What you build against the SDKs, CLI and API is yours, under any license you choose. The SDKs, CLI and API themselves are open source (Apache-2.0).

### Can I...

<table>
  <tr><td>run it at home, in a homelab or for research?</td><td>Yes</td></tr>
  <tr><td>run it at a non-profit, school or government institution?</td><td>Yes</td></tr>
  <tr><td>run it in production at a company under 25 people and $10M revenue?</td><td>Yes</td></tr>
  <tr><td>build and sell my own product on top of it?</td><td>Yes. Your code is yours.</td></tr>
  <tr><td>try it out at a larger company?</td><td>Yes, for 30 days, not in production</td></tr>
  <tr><td>run it at a larger company, also for internal use?</td><td>With a <a href="https://virtax.dev/register">commercial license</a></td></tr>
  <tr><td>fork it and change it?</td><td>Yes. The fork keeps this license.</td></tr>
</table>

People and revenue count for your whole group of companies together, and people include employees and contractors.

### Our commitments

- Your cluster runs without a license key, and never stops for lack of one.
- Once a release is out, its license stays, as long as you keep to its terms. A license change only applies to later releases.
- License changes are announced at least 6 months in advance.
- If your company grows past 25 people or $10M revenue, you have 6 months to get a commercial license.
- If Boxd publishes no new release, or sells no commercial license, for 9 months in a row, the core of the last release also becomes Apache-2.0. The kernel modules and eBPF programs stay GPL-2.0-only.

### The licenses in detail

- **SDKs, CLI and APIs:** [Apache-2.0](LICENSES/Apache-2.0.txt), open source.
- **Virtax core:** source-available under the [PolyForm Noncommercial License 1.0.0](https://polyformproject.org/licenses/noncommercial/1.0.0), with the [Virtax Small Company Exception](LICENSES/LicenseRef-Virtax-Small-Company-Exception.md).
- **Kernel modules and eBPF programs:** [GPL-2.0-only](LICENSES/GPL-2.0-only.txt).

This is a summary. The license texts in [LICENSES](LICENSES/) are what apply, and [LICENSE](LICENSE) says which part of the repository is under which.

