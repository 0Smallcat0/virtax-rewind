# What the raw files in the repository say of the proofs.
terminals = {"files": ("PS1='$ ' exec bash --norc --noprofile -i", 50, 20)}


def asked(command, answer, pause):
    return [("files", "type", command), ("files", "wait", answer + r"[\s\S]*\$ ", 10), ("-", "sleep", pause)]


steps = [
    ("files", "start"),
    ("files", "wait", r"\$ ", 10),
    ("-", "sleep", 0.5),
    ("-", "mark", "begin"),
    *asked("cd results/linux-52402672197", "", 0.2),
    *asked("grep -vc plain linux.csv", "2200", 1),
    *asked("grep -c plain linux.csv", "5000", 1.5),
    ("-", "mark", "mutation"),
    *asked("grep -o '.* differ in round 1' no-release.log", "pages", 1),
    *asked("grep -o '.* differs in round 1' no-disk.log", "disk", 2),
    ("-", "mark", "suite"),
    *asked("cd ../suite-52408674124", "", 0.2),
    *asked("grep -o '[1-9]* passed; . failed' suite-tree*", "123", 4),
    ("-", "mark", "end"),
]
