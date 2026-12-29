#!/bin/bash
# Draws the film from film/casts, as film/scenes.py says.
set -euo pipefail
out="$RUNNER_TEMP/results"
sudo apt-get update -q >/dev/null
sudo apt-get install -y -q ffmpeg fonts-dejavu-core python3-pil python3-pyte >/dev/null
python3 film/replay.py
python3 film/render.py "$out/film.mp4" --sheet "$out/sheet"
ffprobe -v error -show_entries stream=codec_name,width,height,r_frame_rate:format=duration,size -of default=nw=1 "$out/film.mp4" | tee "$out/film.txt"
