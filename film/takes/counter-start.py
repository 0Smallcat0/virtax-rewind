terminals = {"start": ("cd $VIRTAX_TRY_OUT; exec ./start", 50, 20)}
steps = [
    ("start", "start"),
    ("start", "wait", r"counter_ns", 90),
    ("start", "wait", r"test result", 60),
]
