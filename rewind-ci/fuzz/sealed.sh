# For a target that other people run. This log and the results are public, and
# a crash may be a bug nobody knows. What is public of a campaign is how much
# it ran and which bugs it found that a public commit has mended. All else is
# kept sealed: private.cms is written by every run, whatever it found. The
# certificate it is sealed with is public; the key to open it is not in here.
# Goes after common.sh.
private="$RUNNER_TEMP/private"
mkdir -p "$private"
seal() {
    sudo chown -R "$USER" "$private"
    find "$private" -name '*.o' -prune -exec rm -rf {} +
    tar -cJ -C "$private" . | openssl cms -encrypt -binary -stream -aes256 -outform DER -out "$out/private.cms" rewind-ci/fuzz/sealing-certificate.pem
}
trap seal EXIT

# run NAME SECONDS ARGUMENTS
run() {
    local name=$1 most=$2
    shift 2
    sudo timeout "$most" "$fuzzer" --out "$private/$name" "$@" >"$private/$name.log" 2>&1 || {
        echo "FAILED $name; the words are with the private results"
        return 1
    }
    sudo chown -R "$USER" "$private/$name"
}
# samples DIRECTORY ARGUMENTS: what the target has to take without harm.
samples() {
    local directory=$1
    shift
    run samples 300 --reset replay --seeds "$directory" "$@"
    echo "samples: $(grep -c 'ended=done' "$private/samples.log") of $(find "$directory" -type f | wc -l) run to their end"
    ! grep -qv 'ended=done' "$private/samples.log" || { echo "FAILED samples"; exit 1; }
}
# compared ARGUMENTS: rewinds against starts, in every answer and counter, and
# starts against starts to know how often the target differs from itself. How
# many differ is public, and in what is not.
compared() {
    local way failed=''
    cargo test --locked "${fast[@]}" -p virtax-vmm --bin virtax-fuzz
    for way in compare compare-lazy compare-start; do
        run "$way" 600 "$@" --reset "$way" --executions 2000 --seconds 500 || failed=1
    done
    grep -h '^compared' "$private"/compare*.log | tee "$out/compared.txt"
    test -z "$failed"
}
# again NAME ARGUMENTS: what a campaign kept, each in a machine started for it
# and with ten seconds, not a campaign's one, so that slow and endless are told
# apart. What comes of it is not public.
again() {
    local name=$1 kept="$private/again-$1-inputs"
    shift
    mkdir -p "$kept"
    find "$private/$name" -maxdepth 1 -name 'crash-*' -exec cp -t "$kept" {} +
    find "$private/$name" -maxdepth 1 -name 'hang-*' | sort -V | head -20 | xargs -r cp -t "$kept"
    [[ -z "$(ls -A "$kept")" ]] || run "again-$name" 1200 --reset replay-start --patience-ms 2000 --seeds "$kept" "$@"
}
# campaign NAME ARGUMENTS: only these numbers are public. Of a target as it is
# today, that leaves out whether it crashed or hung.
campaign() {
    local name=$1
    shift
    run "$name" "$((seconds + 600))" "$@" ${exits:+--exits} ${gather:+--gather "$gather"} ${say:+--say} --seconds "$seconds" ${executions:+--executions "$executions"}
    awk -v name="$name" -v at="$at" '/^campaign/ {
        for (i = 2; i <= NF; i++) { split($i, a, "="); v[a[1]] = a[2] }
        v["lost"] = v["crashes"] - v["came_again"]
        public = "seed executions seconds per_second first_seconds first_per_second edges of corpus choose_us back_us run_us faults_us guest_us read_us clear_us judge_us rest_us faults exits longest_us pages copied"
        if (at == "release") public = public " hangs hung_seconds ended_per_second first_ended_per_second lost"
        n = split(public, keys, " ")
        head = "name"; row = name
        for (i = 1; i <= n; i++) { head = head "," keys[i]; row = row "," v[keys[i]] }
        print head; print row
    }' "$private/$name.log" >"$out/$name.csv"
    cat "$out/$name.csv"
    cp "$private/$name/progress.csv" "$out/progress-$name.csv"
    cp "$private/$name/trail.csv" "$out/trail-$name.csv"
}
