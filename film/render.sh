#!/bin/bash
# Draws the film as film/scenes.py says, out of film/casts and the raw files of
# the README's runs. FILM has words, all of them optional:
#   without-machine   the cut that has nothing of vx machine rewind
#   from=BRANCH       whose README and results/ count; main, if it is not given
#   KIND=RUN          takes results/KIND-RUN in place of the run the README links
set -euo pipefail
out="$RUNNER_TEMP/results"
from=main runs=
for word in ${FILM:-}; do
    case "$word" in
    without-machine) export FILM_CUT=without-machine ;;
    from=*) from=${word#*=} ;;
    *=*) runs="$runs $word" ;;
    *) echo "no such word: $word"; exit 2 ;;
    esac
done
export FILM_RUNS=$runs FILM_FROM=$PWD/film/from
# A mirror that says nothing any more once held a runner for 18 minutes.
for try in 1 2 3 4; do
    sudo dpkg --configure -a >/dev/null
    sudo timeout -k 5 60 apt-get update -q -o Acquire::http::Timeout=10 >/dev/null &&
        sudo timeout -k 5 100 apt-get install -y -q -o Acquire::http::Timeout=10 \
            ffmpeg fonts-dejavu-core python3-pil python3-pyte >/dev/null && break
    [ $try -lt 4 ]
done
# That branch's README and results, and beside them the runs only this one has.
git fetch -q --depth 1 origin "$from"
echo "README and results of $from, $(git rev-parse FETCH_HEAD)" | tee "$out/from.txt"
rm -rf film/from
mkdir film/from
git archive FETCH_HEAD README.md REWIND.md results | tar -x -C film/from
for more in fuzz/README.md rewind-ci/fuzz/README.md; do
    git archive FETCH_HEAD "$more" 2>/dev/null | tar -x -C film/from 2>/dev/null || true
done
for own in results/*/; do
    [ -e "film/from/$own" ] || cp -r "$own" "film/from/$own"
done
python3 film/replay.py
python3 film/record.py film/made/files.py film/made/files
python3 film/render.py "$out/film.mp4" --sheet "$out/sheet" | tee "$out/scenes.txt"
ffprobe -v error -show_entries stream=codec_name,width,height,r_frame_rate:format=duration,size -of default=nw=1 "$out/film.mp4" | tee "$out/film.txt"
cat "$out/film-numbers.txt"
