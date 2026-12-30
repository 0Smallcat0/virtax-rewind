# The guest counts; the host takes it back three times.
terminals = {
    "host": ("cd $VIRTAX_TRY_OUT; exec ./shell", 50, 20),
    "guest": ("exec socat -,raw,echo=0 UNIX-CONNECT:$VIRTAX_FILM_SOCKET", 50, 20),
}
back = [
    ("host", "type", "rewind"),
    ("host", "wait", r"rewound[\s\S]*host> ", 10),
    ("-", "sleep", 2.2),
]
steps = [
    ("host", "start"),
    ("-", "sleep", 12),
    ("guest", "start"),
    ("guest", "wait", r"guest# ", 60),
    ("host", "wait", r"host> ", 30),
    ("-", "sleep", 1),
    ("-", "mark", "begin"),
    ("guest", "type", "while sleep .2;do echo tick $((n+=1));done"),
    ("guest", "wait", r"tick 4\D", 10),
    ("-", "mark", "point"),
    ("host", "type", "point"),
    ("host", "wait", r"point taken[\s\S]*host> ", 30),
    ("-", "sleep", 1.6),
    ("-", "mark", "rewind"),
    *back, *back, *back,
    ("-", "sleep", 0.8),
    ("-", "mark", "end"),
    ("host", "type", "quit"),
    ("host", "wait", r"test result", 30),
]
