terminals = {"rewind": ("cd $VIRTAX_TRY_OUT; exec ./rewind", 30, 12)}
steps = [
    ("rewind", "start"),
    ("rewind", "wait", r"median", 90),
    ("rewind", "wait", r"test result", 60),
]
