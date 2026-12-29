# What the raw files in the repository say of the proofs.
terminals = {"files": ("PS1='$ ' exec bash --norc --noprofile -i", 60, 20)}
linux = "results/linux-52402672197"
steps = [
    ("files", "start"),
    ("files", "wait", r"\$ ", 10),
    ("-", "sleep", 0.5),
    ("-", "mark", "begin"),
    ("files", "type", f"cd {linux}; wc -l linux.csv"),
    ("files", "wait", r"csv[\s\S]*\$ ", 10),
    ("-", "sleep", 1.5),
    ("-", "mark", "mutation"),
    ("files", "type", "grep -o '^.* pages differ' no-release.log"),
    ("files", "wait", r"differ[\s\S]*\$ ", 10),
    ("-", "sleep", 1),
    ("files", "type", "grep -o '^the disk differs.*' no-disk.log"),
    ("files", "wait", r"differs[\s\S]*\$ ", 10),
    ("-", "sleep", 1),
    ("-", "mark", "suite"),
    ("files", "type", "cd ../suite-52408674124"),
    ("files", "wait", r"\$ ", 10),
    ("files", "type", "grep -o 'ok. .* failed' suite-tree-1.log"),
    ("files", "wait", r"passed[\s\S]*\$ ", 10),
    ("-", "sleep", 2),
    ("-", "mark", "end"),
]
