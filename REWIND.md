# Every field, and how it goes back

What a point holds is a saved state as v0.1.25 packs one, plus the few things
such a state leaves out because a new machine does not need them. A machine
that goes back in place does need them: it has them already, with later values.

*Put back*: takes the value it had at the point. *Cleared*: has no place in the
point, and what came after it is removed first. *Cannot be*: refused when the
point is taken, or excluded by what a session accepts.

## A machine on a server

`vx machine rewind MACHINE POINT` takes a machine back that was made with
`vx machine create`. Four programs have a part in it, and
[the worker](worker/bin/src/work/rewind.rs) keeps their order:

| Step | Who | What | What it makes sure of |
| --- | --- | --- | --- |
| 1 | worker | Looks whether the machine still stands on the point, and holds back every other order for it. | A refusal here has not touched the machine. |
| 2 | VMM | Pauses the machine, ends what its devices have in hand, disks and nets, and answers whether all of it can go back. | From this answer until step 5 no device reads or writes the memory or the disks. |
| 3 | storage server | Writes one record to the log of each disk's live layer: from here on the whole disk is read from the layers under it again. It refuses while a queue of the disk still runs. | A write from before the rewind is in the log before this record, so it is gone. None can come after it. |
| 4 | VMM | Memory, devices, interrupt controllers, processors and clocks go back. | An answer from before the rewind was written to the memory before this step, so it is gone too. |
| 5 | VMM | The machine runs on. | |

A disk goes back by a record and not by a new layer, so the layer the machine
writes to, the chain under it and what the cluster knows of both stay as they
are. What was written since the point still takes its room in the pool until the
layer is cleaned up, as any block that was written over.

The record is as safe as any write of a machine here. It outlives the end of the
storage server and of the worker's program. A loss of the host's power it
outlives once it is in the pool, where the storage server takes it in the
background; before that, the disk may be found as it was before the rewind.

The wait in step 2 is seen to twice. The storage server answers that a queue has
stopped only when every request it took from it has been answered, and the VMM
then looks for itself whether they have been.

A refusal before step 3 leaves the machine running as it was. From the first
order to a disk on there is no way but forward. If the storage server, the VMM
or the worker's program dies or fails between it and the end of step 4, the
machine is ended and says why, for its memory may not be the memory of its
disks. The VMM refuses to run it on, whoever asks, and a worker that finds it
that way ends it. Each of its disks may then be at the point or as it was
before the rewind, and the machine starts again from them.

| Of the machine | After a rewind |
| --- | --- |
| Id, name, addresses, ports, disks, points, console, VMM process | The same. None of them is made anew. |
| Memory, processors, devices, disks | As at the point. |
| Wall clock | The time it is now, as in a machine started from the point. |
| Random numbers | New: the generation ID changes, and the guest's kernel seeds itself again. |
| Frames waiting for the machine | Dropped. They were sent to a machine that is no more. |
| A TCP connection | The machine has its end as it was at the point. It goes on if the other end has not moved since, and is reset if it has, as with a machine started from the point. |
| `vx machine exec` in progress | Ends: its connection over vsock is reset. |

Refused, each with a sentence of its own and the machine running on:

- a point of another machine, or one that is not there;
- a point that is not the last one taken of the machine;
- any point once the machine has moved, hibernated or started again, or the
  worker's program has: the memory the machine runs on no longer lies over the
  point's;
- a machine that is not running;
- processors, memory, disks or nets that are not those of the point;
- a machine that boots from firmware, or has room for memory or processors to
  be plugged in;
- a machine that is set up to run virtual machines of its own (VMX is on, or on
  an AMD processor interrupts are held off for a switch between machines), at
  the point or at the rewind;
- a storage server of a build that does not know the record.

The storage server of v0.1.25 does not know the record either. It takes it for
the end of the log, and what was written after the rewind is lost. The build is
asked of the server the machine runs on and of no other. So every server of the
cluster has to run this build before a machine goes back on one of them, and
none may be given the older release again while there are disks of such a
machine: any server can take a disk over.

The rest of this file is about the VMM: what goes back in step 4, and how.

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
