terminals = {"rewind": ("cd $VIRTAX_TRY_OUT; exec ./rewind", 50, 20)}
steps = [
    ("rewind", "start"),
    ("rewind", "wait", r"counter_ns", 90),
    ("rewind", "wait", r"test result", 60),
]
