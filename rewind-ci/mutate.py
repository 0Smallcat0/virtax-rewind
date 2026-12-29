"""Takes one step out of a machine's rewind, in the source, before it is built:
the proof named with it must then fail, and in the words given here. Without a
name, prints the table and checks that each step stands in the source once.
`--proof` and `--words` say what belongs to a name."""
import pathlib
import sys

VMM = "worker/vmm/src/vm/rewind.rs"
# name: file, what is replaced (it must stand there exactly once), by what, the proof, its words
MUTATIONS = {
    "disk": (
        "worker/storage/src/engine/engine.rs",
        "        let extents = layer.extents();\n        if layer.written() {\n",
        "        let extents = layer.extents();\n        if false && layer.written() {\n",
        "machine-rewind",
        "FAILED: the disks are not the point's",
    ),
    "memory": (
        VMM,
        "let dropped = memory.release(0, memory.size().0 / virtax_host_module::PAGE)?;",
        "let dropped = memory.size().0 * 0;",
        "machine-rewind",
        "FAILED: (the machine does not answer|the running program is not|the memory is not)",
    ),
    "devices": (
        VMM,
        "            root.rewind(&state.devices)?;\n",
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
        "machine-held",
        "FAILED: .*: the (disks|memory) (are|is) not the point's",
    ),
}


def once(name):
    path, old, _, _, _ = MUTATIONS[name]
    text = pathlib.Path(path).read_text(encoding="utf-8")
    if text.count(old) != 1:
        sys.exit(f"{path} has {text.count(old)} times what {name} takes out")
    return text


if len(sys.argv) == 1:
    for name, (path, _, _, proof, words) in MUTATIONS.items():
        once(name)
        print(f"{name}: {path}; {proof} must say /{words}/")
elif sys.argv[1] == "--proof":
    print(MUTATIONS[sys.argv[2]][3])
elif sys.argv[1] == "--words":
    print(MUTATIONS[sys.argv[2]][4])
else:
    path, old, new, _, _ = MUTATIONS[sys.argv[1]]
    text = once(sys.argv[1])
    pathlib.Path(path).write_text(text.replace(old, new), encoding="utf-8", newline="\n")
    print(f"{path}: {sys.argv[1]} is taken out")
