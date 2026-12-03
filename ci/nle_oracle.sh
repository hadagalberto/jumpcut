#!/usr/bin/env bash
# Generates two clips with ffmpeg, exports every timeline format with
# jumpcut and checks them with ci/oracle_nle.py (OpenTimelineIO adapters).
#
# Usage: ci/nle_oracle.sh path/to/jumpcut
set -euo pipefail

jumpcut="$1"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# 29.97 fps drop-frame with a 01:00:00;00 start, and 25 fps with 10:00:00:00.
# The tone is on for 1.7 s of every 3 s, so each clip has four kept spans.
make_clip() {
  local name="$1" rate="$2" timecode="$3"
  ffmpeg -hide_banner -loglevel error -nostdin -y \
    -f lavfi -i "testsrc2=size=320x180:rate=${rate}:duration=12" \
    -f lavfi -i "aevalsrc='0.5*sin(2*PI*300*t)*lt(mod(t,3),1.7)':s=48000:d=12" \
    -c:v libx264 -preset veryfast -pix_fmt yuv420p -c:a aac \
    -timecode "$timecode" -shortest "$work/$name.mp4"
  for format in json otio fcpxml; do
    "$jumpcut" "$work/$name.mp4" --export "$format" -o "$work/$name.$format"
  done
  "$jumpcut" "$work/$name.mp4" --export premiere -o "$work/$name.xml"
}

make_clip ntsc 30000/1001 "01:00:00;00"
make_clip pal 25 "10:00:00:00"
python3 ci/oracle_nle.py "$work" ntsc pal
