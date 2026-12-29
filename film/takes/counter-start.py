terminals = {"start": ("cd $VIRTAX_TRY_OUT; exec ./start", 30, 12)}
steps = [
    ("start", "start"),
    ("start", "wait", r"median", 90),
    ("start", "wait", r"test result", 60),
]
