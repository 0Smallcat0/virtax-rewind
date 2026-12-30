"""Takes one step out of a machine's rewind, in the source, before it is built
(where two programs each see to a step by themselves, it is taken out of both):
the proof named with it must then fail, and in the words given here. Without a
name, prints the table and checks that each step stands in the source once.
`--proof` and `--words` say what belongs to a name."""
import pathlib
import sys

VMM = "worker/vmm/src/vm/rewind.rs"
# name: file, what is replaced (it must stand there exactly once), by what (and so on), the proof, its words
MUTATIONS = {
    "three-disk": (
        "worker/bin/src/work/rewind.rs",
        "        for (at, disk) in back.disks.iter().enumerate() {\n",
        '        if self.shared.node().to_string() == "worker-b" { return Ok(()); }\n'
        "        for (at, disk) in back.disks.iter().enumerate() {\n",
        "machine-three",
        "FAILED: 1-moved: not P1",
    ),
    "disk": (
        "worker/storage/src/engine/engine.rs",
        "        if layer.written() || below != Below::Next || !aside.is_empty() {\n",
        "        if false && (layer.written() || below != Below::Next || !aside.is_empty()) {\n",
        "machine-rewind",
        "FAILED: the disks are not the point's",
    ),
    "memory": (
        VMM,
        "                dropped += memory.back(layer)??;\n",
        "                let _ = (memory, layer);\n                dropped += 0;\n",
        "machine-rewind",
        "FAILED: (the machine does not answer|the running program is not|the memory is not)",
    ),
    "disk-point": (
        "worker/storage/src/engine/engine.rs",
        "            let back = [super::layer::Write::Back { to: below }];\n",
        "            let back = [super::layer::Write::Back { to: Below::Next }];\n",
        "machine-rewind",
        "FAILED: the disks are not the earlier point's",
    ),
    "memory-point": (
        VMM,
        "                dropped += memory.back(layer)??;\n",
        "                let _ = layer;\n                dropped += memory.release(0, memory.size().0 / PAGE)?;\n",
        "machine-rewind",
        "FAILED: at the earlier point: (the machine does not answer|the port does not answer|the memory is not)",
    ),
    "devices": (
        VMM,
        "            root.rewind(&state.devices, point.index)?;\n",
        "",
        "machine-rewind",
        "FAILED: (the machine does not answer|the port does not answer)",
    ),
    "processors": (
        VMM,
        "                arch::rewind_processor(cpu, saved)?;\n",
        "                let _ = (cpu, saved);\n",
        "machine-rewind",
        "FAILED: (the machine does not answer|the port does not answer)",
    ),
    "random": (
        VMM,
        "        self.tell_gone_back(boot)?;\n        Ok(times)\n",
        "        let _ = boot;\n        Ok(times)\n",
        "machine-rewind",
        "FAILED: the machine is not given new random numbers",
    ),
    "late": (
        "worker/storage/src/vhost/queue.rs",
        "        while *in_flight > 0 {\n",
        "        while false && *in_flight > 0 {\n",
        "worker/vmm/src/vm/virtio/vhost_user.rs",
        "                if used == next {\n",
        "                if true || used == next {\n",
        "machine-held",
        "FAILED: .*: (the (disks|memory) (are|is) not the point's|the machine does not answer)",
    ),
    "mark": (
        "worker/vmm/src/orders.rs",
        "                held.going_back = Some(point);\n",
        "                let _ = point;\n",
        "machine-cut",
        "FAILED: the storage server .*, the worker killed, .*: it ran on",
    ),
    "unknown": (
        "worker/bin/src/work/rewind.rs",
        "map_err(|(error, untouched)| (error, at == 0 && untouched))?;\n",
        "map_err(|(error, _)| (error, at == 0))?;\n",
        "machine-cut",
        "FAILED: the storage server .*, the storage killed, .*: it ran on",
    ),
    "copy": (
        "worker/bin/src/work/rewind.rs",
        "    let mut steps = super::steps(&found.frozen, Some(here), live);\n",
        "    let _ = live;\n    let mut steps: Vec<LayerName> = Vec::new();\n",
        "machine-rewind",
        "FAILED: (no rewind after a copy|the copy [0-9]+ is not the disk as it was copied)",
    ),
    "tree-disks": (
        "cluster/src/apply/go_to_point.rs",
        "            .and_then(|disk| volume(state, &disk.disk))\n        else {\n",
        "            .and_then(|_| volume(state, &block.disk))\n        else {\n",
        "machine-tree",
        "FAILED: hibernated: (no rewind to a1|the machine is not at a1|the disks are not those of a1)",
    ),
    "tree-kin": (
        "cluster/src/apply/go_to_point.rs",
        "            own_frozen(state, disk).any(|layer| here.contains(layer))\n",
        "            own_frozen(state, disk).any(|layer| !layer.is_empty() || here.contains(layer))\n",
        "machine-tree",
        "FAILED: it was not refused",
    ),
    "tree-other": (
        "cluster/src/apply/go_to_point.rs",
        "then.name == block.name && then.disk == block.disk)\n",
        "then.name == block.name)\n",
        "machine-tree",
        "FAILED: the other disk was written over",
    ),
    "made": (
        "worker/vmm/src/vm/virtio/mod.rs",
        "Disks::ServedOnTheWay) && !self.unjoined,\n",
        "Disks::ServedOnTheWay) && !self.unjoined && !self.stale,\n",
        "machine-rewind",
        "FAILED: the machine made from a point does not go back to its own",
    ),
    "across-memory": (
        "worker/vmm/src/vm/rewind/other.rs",
        "        let pieces = pieces(guest, &self.runs)?;\n",
        "        let pieces = pieces(guest, &[])?;\n",
        "machine-tree",
        "FAILED: the first machine: (the machine does not answer|the machine is not at b1)",
    ),
    "across-disks": (
        "worker/storage/src/engine/engine.rs",
        "            let back = [aside.as_slice(), back.as_slice()].concat();\n",
        "            let back = [&aside[..0], back.as_slice()].concat();\n",
        "machine-tree",
        "FAILED: the first machine: (the machine does not answer|the machine is not at b1|the disks are not those of b1)",
    ),
    "leak-page": (
        "worker/kernel/zig/back.zig",
        "            if (page) |taken| kernel.page.put(taken);\n",
        "            if (page) |taken| _ = taken;\n",
        "suite",
        "pages are kept: [0-9]+ bytes",
    ),
    "leak-heap": (
        "worker/kernel/zig/back.zig",
        "        return if (look) 0 else goBack(mapped, name, changed);\n",
        "        if (!look) _ = kernel.heap.words(1);\n        return if (look) 0 else goBack(mapped, name, changed);\n",
        "suite",
        "small pieces are kept: [0-9]+ bytes",
    ),
    "checkpoint": (
        "worker/storage/src/engine/layer.rs",
        "        snapshot.below,\n        &snapshot.extents,\n",
        "        crate::engine::extents::Below::Next,\n        &snapshot.extents,\n",
        "machine-kept",
        "FAILED: with the storage server killed: the disks are not what they were",
    ),
    "space": (
        "worker/bin/src/work/passed_over.rs",
        "                        link.heard.passed_over(cluster, volume, layer);\n",
        "                        let _ = layer;\n",
        "machine-kept",
        "FAILED: the room of the passed over layers does not come back",
    ),
    "tcp": (
        "worker/bin/src/work/rewind.rs",
        "        self.end_connections(id, found, point).await;\n",
        "",
        "machine-tcp",
        "FAILED: round 1 .* (did not reset|took .* ms)",
    ),
    # The VMM reads no order larger than 4 MiB: the resets of a busy machine.
    "tcp-limit": (
        "worker/vmm/src/main.rs",
        ".max_decoding_message_size(LARGEST_ORDER)",
        "",
        "machine-tcp-cases",
        "FAILED: cases: .*busy",
    ),
    # The machine is not asked for the numbers of its own ends.
    "tcp-inside": (
        "worker/network/src/tcp.rs",
        "        if there {\n",
        "        if there && false {\n",
        "machine-tcp-cases",
        "FAILED: cases: .*between",
    ),
    # A keepalive counts as use of a connection from before the first point.
    "tcp-probes": (
        "worker/ebpf/src/tcp_rewind.rs",
        "        moved_ns: if p.advances { at } else { 0 },\n",
        "        moved_ns: at,\n",
        "machine-tcp-cases",
        "FAILED: cases: .*keepalives",
    ),
    # The caller sees the clock of a machine that went back.
    "tcp-clock": (
        "worker/ebpf/src/tcp_rewind.rs",
        "    if shown == own {\n",
        "    if shown == own || own != 0 {\n",
        "machine-tcp-cases",
        "FAILED: cases: .*keepalives",
    ),
    # What a machine that went back sends again counts as new.
    "tcp-again": (
        "worker/ebpf/src/tcp_rewind.rs",
        "        && !arrived\n",
        "        && (!arrived || seq_gt(p.seq_end, p.seq))\n",
        "machine-tcp-cases",
        "FAILED: cases: .*keepalives",
    ),
    # The programs stay on the device of a machine without a point.
    "tcp-watch": (
        "worker/bin/src/work/rewind/tcp.rs",
        "                    None => network.unwatch_tcp(tap),\n",
        "                    None => Ok(()),\n",
        "machine-tcp-cases",
        "FAILED: cases: .*forgotten",
    ),
}


def changed(name):
    """What each file is once the step is taken out."""
    *edits, _, _ = MUTATIONS[name]
    for path, old, new in zip(edits[::3], edits[1::3], edits[2::3]):
        text = pathlib.Path(path).read_text(encoding="utf-8")
        if text.count(old) != 1:
            sys.exit(f"{path} has {text.count(old)} times what {name} takes out")
        yield path, text.replace(old, new)


if len(sys.argv) == 1:
    for name, (*_, proof, words) in MUTATIONS.items():
        paths = ", ".join(path for path, _ in changed(name))
        print(f"{name}: {paths}; {proof} must say /{words}/")
elif sys.argv[1] == "--proof":
    print(MUTATIONS[sys.argv[2]][-2])
elif sys.argv[1] == "--words":
    print(MUTATIONS[sys.argv[2]][-1])
else:
    for path, text in list(changed(sys.argv[1])):
        pathlib.Path(path).write_text(text, encoding="utf-8", newline="\n")
        print(f"{path}: {sys.argv[1]} is taken out")
