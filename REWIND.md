# Every field, and how it goes back

What a point holds is a saved state as v0.1.25 packs one, plus the few things
such a state leaves out because a new machine does not need them. A machine
that goes back in place does need them: it has them already, with later values.

*Put back*: takes the value it had at the point. *Cleared*: has no place in the
point, and what came after it is removed first. *Cannot be*: refused when the
point is taken, or excluded by what a session accepts.

## Machine

| What | How |
| --- | --- |
| Memory | Put back: the module drops every page written since the point. The owner of the layer is checked before and after, so a freeze by anyone else ends the session. |
| Registers, FPU, MSRs, pending events, debug registers | Put back on the same vCPU. |
| Local APIC | Put back, twice. KVM works out the priority from what it noted of the last APIC, so the second time is what makes it right for a processor held in a handler. |
| TSC deadline timer | Cleared before the APIC, then armed as at the point. |
| Wall clock MSR | Put back before the memory, and only if the guest changed it: writing it makes KVM write the guest's memory at once. |
| KVM clock and TSC | Put back, and go on from there. The guest does not see the time that was dropped. |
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
| Input | Cannot be: a session has none. |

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
| Memory and tap devices, assets, vhost-user | Cannot be. |

## A disk

| What | How |
| --- | --- |
| A request in hand when the point is taken | Finished first, its answer is part of the point. |
| A request on a ring, not taken yet | On the ring at the point, served after every rewind. |
| A request in hand at the rewind | Finished, then its thread is joined, and only then do the memory and the disk go back. So its answer is dropped with the memory it was written to. The layers can only be changed by their sole owner, so a thread left over would be an error and not a race. |
| Blocks written before the point | Kept in a layer over the base, which is never written. |
| Blocks written since the point | In a second layer, which the rewind drops. |
| Flush | Answered after the writes before it, as the block backend does. |
