# jumpcut

A fast single-binary Rust CLI that removes silences and dead air from videos
and podcasts. It can render a file with ffmpeg or write an edit timeline for
DaVinci Resolve, Premiere, Final Cut, EDL, OTIO and ffmpeg concat lists.

Licensed under the [MIT License](LICENSE). Made by Hadagalberto Junior.

## Status

Silence analysis, frame-accurate rendering with multiple audio tracks and
chapters, and all six timeline formats are tested on Linux, Windows and
macOS. CI also reads back FCPXML, Premiere xmeml and OTIO with the
OpenTimelineIO adapters. See [CHANGELOG.md](CHANGELOG.md).

## Installation

### Prebuilt binary

Check for prebuilt archives and `SHA256SUMS` on the
[GitHub Releases page](https://github.com/hadagalberto/jumpcut/releases).
The release workflow builds for Linux
(`x86_64-unknown-linux-gnu`), Windows (`x86_64-pc-windows-msvc`) and macOS
(`x86_64-apple-darwin` and `aarch64-apple-darwin`). If there is no archive
for your platform, install from source.

### From source

Requires Rust **1.85 or newer** (edition 2024). Clone the repository and run
`cargo install --path crates/jumpcut --locked` from the workspace root. To
install directly from GitHub, use
`cargo install --git https://github.com/hadagalberto/jumpcut jumpcut --locked`.

Verify with:

```sh
jumpcut --version
jumpcut --help
```

To build without installing, run `cargo build --release --locked -p jumpcut`.
The binary is `target/release/jumpcut` (`target/release/jumpcut.exe` on Windows).

### ffmpeg / ffprobe

Media operations use the **ffmpeg** and **ffprobe** executables from
[FFmpeg](https://ffmpeg.org/download.html). Put both on `PATH`. On Windows,
use native `.exe` binaries. The recipes use a build with `libx264` and AAC
encoding support. Verify the tools in the same terminal that runs jumpcut.

```sh
ffmpeg -version
ffprobe -version
```

If either tool is missing, jumpcut prints an installation hint. Pure PCM
analysis and timecode helpers work without FFmpeg.

## Quick start

```sh
# Inspect the media (duration in seconds and exact rational frame rate).
jumpcut probe input.mp4

# See what would be cut, with a loudness sparkline — no rendering.
jumpcut input.mp4 --preview

# Render a frame-accurate tight cut (libx264 -crf 18, aac 192k).
jumpcut input.mp4 -o cut.mp4

# Or hand the edit decision to your NLE instead of re-encoding.
jumpcut input.mp4 --export fcpxml -o cut.fcpxml
```

## Usage recipes

### Livestreams and long recordings

For long recordings, derive a threshold from the recording's loudness and
leave a margin around speech to preserve breaths.

```sh
# Preview the adaptive plan first.
jumpcut live.mp4 --preview --auto --min-silence 0.8s --margin 0.15s,0.25s

# Render frame-accurately.
jumpcut live.mp4 -o live-cut.mp4 --auto --min-silence 0.8s --margin 0.15s,0.25s

# Or export the cut decision for your editor — no re-encode needed.
jumpcut live.mp4 --auto --min-silence 0.8s --export fcpxml -o live-cut.fcpxml

# Instead of deleting long pauses, play them back at 4x.
jumpcut live.mp4 -o live-fast.mp4 --auto --silent-speed 4
```

Frame boundaries snap exactly to the source frame rate read by ffprobe, so
NTSC rates (`30000/1001`, `24000/1001`, `60000/1001`) do not drift over a long
stream.
On a machine with NVIDIA encoding support, add `--hw-encoder h264_nvenc`
to the render command to select that encoder.

### Podcasts and multi-microphone audio

For spoken-word audio, an absolute threshold plus asymmetric margins keeps
natural pauses without sounding clipped:

```sh
jumpcut episode.wav --threshold -35dB --min-silence 0.6s --margin 0.15s,0.30s --preview
jumpcut episode.wav -o episode-cut.wav --threshold -35dB --min-silence 0.6s --margin 0.15s,0.30s
```

With separate per-speaker tracks, mux them into one file and let jumpcut use
the loudest track at each measurement frame. Speech above the threshold on
any track can keep the matching span.

```sh
ffmpeg -i host.wav -i guest.wav -map 0:a -map 1:a -c aac podcast.m4a
jumpcut podcast.m4a --combine-streams --auto --min-silence 0.6s --preview
jumpcut podcast.m4a -o podcast-cut.m4a --combine-streams --auto --min-silence 0.6s

# Analyse just the second audio track (indices start at zero).
jumpcut podcast.m4a --audio-stream 1 --preview
```

Rendering keeps every audio stream with its language and title, cut at the
same points. Containers that hold a single audio stream (`.wav`, `.mp3`,
`.flac`, `.aac`) get a mix of all streams when re-encoding. With `--copy`, they
keep the first stream if the codec is compatible with the output container.
Both cases print a warning. A chapter that starts inside a removed span moves
to the next kept moment and is dropped if no such moment exists. Jumpcut warns
when it drops subtitle streams.

### Manual keeps, cuts and review

Detection is not always right. Force a range in or out with `--keep` and
`--cut` (repeatable; `START-END` in seconds or `[HH:]MM:SS[.fff]`). A forced
keep is always kept in full, even when it is shorter than `--min-clip`; a
forced cut is always removed.
When the ranges overlap, the cut takes precedence. Video ranges round
outward to whole source frames.

```sh
# Keep a quiet punchline that detection removed, and drop a false start.
jumpcut talk.mp4 -o talk-cut.mp4 --auto --keep 12:04-12:09.5 --cut 0-4.2s

# Review what would be removed: render only the cut material.
jumpcut talk.mp4 -o talk-removed.mp4 --auto --invert
```

`--invert` works with `--preview`, `--export` and rendering, and cannot be
combined with `--silent-speed`.

### Progress

Renders show `rendering: segment 12/48 ( 25%)` on stderr while ffmpeg runs,
when stderr is a terminal. Long previews list the first 20 edits; add
`--verbose` to list all of them.

### DaVinci Resolve

```sh
jumpcut interview.mp4 --auto --export fcpxml -o resolve.fcpxml
```

In Resolve, choose **File → Import → Timeline…** (or drag the `.fcpxml` onto
the timeline). The XML uses FCPXML 1.10 with a spine of `asset-clip`s and exact
`N/Ds` rational durations. Keep the original media at the same path — the
timeline references it by absolute `file://` URL.

FCPXML, Premiere XML, EDL and OTIO account for the source start timecode
reported by ffprobe. Timeline JSON includes the label alongside media-relative
positions. FFconcat uses media-relative seconds. Audio-only inputs use a
30 fps edit grid by default. Use `--fps` to override the grid.

### Adobe Premiere Pro

```sh
jumpcut interview.mp4 --auto --export premiere -o premiere.xml
```

Import the XML with **File → Import** (or drag it into the Project panel).
jumpcut writes an xmeml v4 sequence with video and audio tracks of `clipitem`s.
Dimensions come from ffprobe and `ntsc` follows the source frame rate.
Drop-frame follows the source label when one is present and defaults on for
exact multiples of `30000/1001` fps. Use `--drop-frame` to force it at
a compatible rate.

### Final Cut Pro

```sh
jumpcut interview.mp4 --auto --export fcpxml -o finalcut.fcpxml
```

In Final Cut Pro use **File → Import → XML…**. The document declares a format
and asset resource and a project whose spine holds one `asset-clip` per kept
span; sped-up spans carry a `<timeMap>` retime. Format name, dimensions, frame
duration and colour space are derived from the probed video stream; resolutions
or rates with no predefined FCP format use `FFVideoFormatRateUndefined`. The
original media must remain reachable at the referenced path.

### Other exchanges

```sh
# CMX3600 EDL (drop-frame aware, for tape/online workflows).
jumpcut input.mp4 --export edl -o cut.edl

# OpenTimelineIO JSON (video + audio tracks, LinearTimeWarp for retimes).
jumpcut input.mp4 --export otio -o cut.otio.json

# ffmpeg concat demuxer list referencing the original media.
jumpcut input.mp4 --export concat -o cut.ffconcat

# Machine-readable timeline (exact rational durations for every edit).
jumpcut input.mp4 --export json -o cut.json

# Without an output path, write the timeline to stdout.
jumpcut input.mp4 --export json > timeline.json

# Machine-readable full analysis (per-frame loudness, thresholds, plan).
jumpcut input.mp4 --auto --json > analysis.json
jumpcut analyze input.mp4 --auto --json > analysis-from-subcommand.json

# Compact analysis: exact durations and segments without per-frame samples.
jumpcut input.mp4 --auto --json --compact > analysis-summary.json
```

## Tuning

Preview first, adjust, then render: `jumpcut INPUT --preview [knobs]` is cheap
and shows the segment count, removed time/percentage and a loudness sparkline.

| Flag | Default | What it does / when to change it |
| --- | --- | --- |
| `--threshold -35dB` | `-35 dBFS` | Absolute silence level. Good for consistent recordings. |
| `--auto` | off | Uses the midpoint in dB between the 10th and 90th loudness percentiles. Falls back to −35 dBFS when they are less than 3 dB apart. Mutually exclusive with `--threshold`. |
| `--hysteresis 3` | `3 dB` | Separate enter/exit levels. Widen it if cuts flap near the threshold; narrow it to catch borderline silences. |
| `--min-silence 0.5s` | `0.5 s` | Ignore silences shorter than this (breaths, musical gaps). Raise for podcasts, lower for rapid speech. |
| `--min-clip 0.3s` | `0.3 s` | Absorb kept fragments shorter than this into the neighbouring cut. Raise to avoid staccato edits. |
| `--margin 0.1s` | `0.1 s` | Silence retained on both sides of speech. Use `0.08s,0.15s` for different before/after values; raise if cuts sound abrupt. |
| `--merge-gap 0.2s` | `0 s` | Join kept spans separated by gaps shorter than this. |
| `--silent-speed 4` | off | Speed silences up by a factor greater than 1. Speeds above 4 use multiple `atempo` filters. Retimes require re-encoding even when `--copy` is supplied. |
| `--fps 30000/1001` | from ffprobe | Snap cut boundaries exactly to a frame grid. Rarely needed — the source rate is detected automatically. |
| `--copy` | off | Stream-copy the original codecs. Fast, but cuts snap to keyframes; jumpcut warns about the imprecision. |
| `--hw-encoder NAME` | `libx264` (`libvpx-vp9` for WebM) | Use the named FFmpeg video encoder (e.g. `h264_nvenc`, `h264_qsv`), with a compatible build and any required hardware. |
| `--keep 1:00-1:30` | none | Always keep this range; repeatable. |
| `--cut 0-4.2s` | none | Always remove this range; repeatable. |
| `--invert` | off | Keep only what would be removed, to review the cuts. |
| `--verbose`, `-v` | off | List every edit in the preview instead of the first 20. |

Other CLI helpers:

```sh
# Show exact media metadata as JSON.
jumpcut probe input.mp4 --json

# Format frame 1800 at 29.97 drop-frame -> 00:01:00;02
jumpcut timecode 1800 --rate 29.97 --drop-frame

# Sample 10 ms of audio every 20 ms (defaults: 30 ms window, 10 ms hop).
jumpcut analyze episode.wav --window 10ms --hop 20ms --json > sampled.json
```

`jumpcut --help` lists all options. `jumpcut analyze INPUT` shows a
preview by default. Use `--json` with `--compact` for a summary, or `--export`
without `-o` to write a timeline to stdout. Rendering requires `-o OUTPUT`.
Argument and media errors go to stderr and return a nonzero exit status.

## Workspace

| Crate | Purpose |
| --- | --- |
| `crates/jumpcut-core` | Exact rational timing, timecode, ffprobe metadata, streaming PCM decode, silence analysis, edit planning, ffmpeg rendering, timeline exporters and preview |
| `crates/jumpcut` | clap-based command-line interface |

## Build, test and benchmark

See [CONTRIBUTING.md](CONTRIBUTING.md) for setup, CI checks and benchmarks.

## Library highlights

- `Rational`: reduced `i128` fractions; `30000/1001` stays exact over hours.
- `FrameRate`: integer and NTSC rates, with `29.97`-style aliases mapped to
  their exact rational values.
- `Timecode`: non-drop and drop-frame SMPTE labels, with round-trip parsing.
- `probe_file`: ffprobe JSON decoded into exact durations and frame rates.
- `PcmDecoder`: streams `f32le` samples from ffmpeg through a pipe in bounded
  chunks; stderr is drained concurrently and checked on exit.
- `analysis`: streaming RMS/peak frames, absolute or documented adaptive
  threshold, hysteresis, margins, gap merging, exact frame snapping and
  silent-speed planning.
- `render`: chooses a `filter_complex` graph for small plans (and any
  silent-speed retime) or a concat-demuxer join for large ones; supports
  `--copy` with a keyframe-imprecision warning and encoder passthrough.

- `export`: FCPXML 1.10, Premiere xmeml v4, CMX3600 EDL (drop-frame), OTIO JSON,
  ffmpeg concat lists and machine-readable timeline JSON.
- `preview`: terminal summary with an ASCII loudness sparkline.

Measurement windows can hold up to 1,048,576 samples and span up to 256 hops.
File analysis supports up to 4,000,000 measurement frames, about 11 hours at
the default hop. Increase `--hop` for longer recordings. Full analysis streams
JSON to stdout while holding the measurement frames in memory.

Video source edits cover the whole-frame portion of the media. The exact
source duration remains available in JSON. NLE exports round retimed clips
to the record frame grid. A concat list carries speeds in comments.

See [README.pt-BR.md](README.pt-BR.md) for Portuguese documentation,
[CHANGELOG.md](CHANGELOG.md) for release notes and
[CONTRIBUTING.md](CONTRIBUTING.md) for development rules.
