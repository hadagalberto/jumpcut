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
# Manual cuts yield two independently specified spans in each file.
make_clip() {
  local name="$1" rate="$2" timecode="$3"
  shift 3
  timeout 90s ffmpeg -hide_banner -loglevel error -nostdin -y \
    -f lavfi -i "testsrc2=size=320x180:rate=${rate}:duration=12" \
    -f lavfi -i "aevalsrc='0.5*sin(2*PI*300*t)*lt(mod(t,3),1.7)':s=48000:d=12" \
    -c:v libx264 -preset veryfast -pix_fmt yuv420p -c:a aac \
    -timecode "$timecode" -shortest "$work/$name.mp4"
  for format in json otio fcpxml edl concat; do
    timeout 90s "$jumpcut" "$work/$name.mp4" --min-silence 20s "$@" --export "$format" -o "$work/$name.$format"
  done
  timeout 90s "$jumpcut" "$work/$name.mp4" --min-silence 20s "$@" --export premiere -o "$work/$name.xml"
}

make_clip ntsc 30000/1001 "01:00:00;00" --cut 1001/500-1001/250 --cut 1001/125-20
make_clip pal 25 "10:00:00:00" --cut 2-4 --cut 8-20
timeout 90s python3 ci/oracle_nle.py "$work" ntsc pal
