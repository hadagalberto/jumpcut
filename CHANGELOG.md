# Changelog

All notable changes to this project are documented here. Format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
semantic versioning.

## [Unreleased]

### CLI diagnostics and contributor workflow

- Report missing render destinations before reading media. Expected CLI
  failures retain the underlying reason and exit nonzero without a backtrace.
  Probe, analysis, render and export errors identify the operation or path.
- Update both READMEs and exercise their examples on synthetic media. Clarify
  FFmpeg setup, stream copy, codec defaults and timeline timecodes.
- Document contributor setup, workspace layout, offline export checks and the
  opt-in performance check. Run the all-target type check and a benchmark
  smoke test in CI.
- Extend regression coverage for invalid CLI inputs, mixed-rate timeline
  exports, ffprobe duration fallback and stream copy into single-track audio.

### Correctness and security

- Keep delayed and short audio tracks aligned when rendering seeked
  segments, preserve native source filenames on Unix, and use VP9 for WebM
  when no video encoder is specified.
- Support measurement windows shorter than the hop. File analysis combines
  tracks in chunks, and invalid or unrepresentable edit timings return an
  analysis error.
- Project source timecodes and clip boundaries onto the NLE export frame
  grid, including when the source and export rates differ.
- Use native Windows executables for FFmpeg and ffprobe. Replace the yanked
  `pin-project-lite` lockfile entry.
- `PcmDecoder::read_all` and `decode_all` return
  `DecodeError::ChunkTooLarge` above 64 Mi samples (256 MiB of PCM).
  The streaming decoder supports recordings beyond this limit.

### Fixed in the independent audit

- Apply asymmetric margins on the documented sides of speech, join kept
  spans across short silences, and honour explicit cuts during speed-ups.
- Use exact stream duration ticks, align delayed audio and combine tracks of
  different lengths. Keep NLE retime boundaries on the record frame grid.
- Bound media subprocess deadlines and captured output. Preserve existing
  destinations when rendering fails, and reject exporting over the input.

### Improvements (2026-12 review)

See [docs/IMPROVEMENTS-2026-12.md](docs/IMPROVEMENTS-2026-12.md) for the item
list, statuses and tests.

#### Fixed

- Rendering keeps every audio stream (with language and title tags) instead
  of only the first, so the README's two-microphone podcast recipe no longer
  loses the guest. Single-stream containers (`.wav`, `.mp3`, `.flac`, `.aac`)
  receive a mix of all streams, with a warning.
- Timeline exports honour the media's start timecode: EDL source columns,
  FCPXML asset and clip starts, xmeml `<timecode>` and OTIO media ranges.
  Drop-frame follows the source timecode.
- NLE timelines end on the frame grid: the plan is tiled to the source
  duration floored to whole frames, and audio-only exports snap to 30 fps.
- Long renders are no longer quadratic: each concat segment is encoded from
  an input-side seek, up to four at a time. A 10-minute 720p clip with 300
  kept spans now renders in about 36 s (a plain re-encode takes about 40 s
  on the same machine).
- Chapters are moved through the edit instead of being copied with stale
  times.
- `jumpcut analyze x --json | head` exits quietly instead of panicking.
- `--threshold -30dB` works without `=`.
- Video-only input reports "input has no audio stream; nothing to analyse"
  instead of ffmpeg's stream-map error, and `--audio-stream N` past the last
  stream is rejected clearly.
- The preview sparkline averages loudness in the power domain, so mostly
  spoken buckets no longer look silent.
- README commands that did not parse (`jumpcut input.mp4 --auto --json`) now
  work, and the README no longer claims releases that do not exist.

#### Added

- `--keep RANGE` and `--cut RANGE` (repeatable) and `--invert` to review the
  removed material.
- Top-level `--json` / `--compact`, matching `jumpcut analyze`.
- Render progress (`segment i/N`, percentage) on stderr when it is a
  terminal; `--verbose` lists every edit in the preview (20 by default).
- A warning when subtitle streams are dropped (they are not retimed yet).
- CI: an `nle-oracle` job that reads the OTIO, xmeml and FCPXML exports with
  the official OpenTimelineIO adapters and checks the vendored FCPXML DTD
  against upstream; an MSRV (1.85) job; a static, cached ffmpeg on Linux.
- Release workflow dry runs (`workflow_dispatch`) with `SHA256SUMS`;
  publishing needs a manual run from a `v*` tag.
- `rust-version`, keywords, categories and readme metadata; workspace-wide
  `clippy::pedantic`.

### Fixed (milestone 5 — maintainer fix pass)

- FCPXML now derives width, height, frame-rate-specific format name and colour
  space from the probed video stream instead of hardcoding 1080p30. Unknown
  resolutions/rates use `FFVideoFormatRateUndefined`; snapshots cover
  320x240@29.97, 1920x1080@23.976, 3840x2160@60 and 1080x1920@30.
- Premiere xmeml uses probed `samplecharacteristics` dimensions and derives the
  `ntsc` flag from the frame rate rather than the drop-frame preference; OTIO
  timelines carry video dimensions, scan and colour-space metadata.
- Added `.gitattributes` with `text=auto eol=lf` plus binary media patterns and
  renormalised the repository, so `cargo fmt --check` passes on Windows.
- CI now installs ffmpeg with an OS-specific step, refreshes the Windows PATH,
  and runs the release test suite; removed the global `RUSTFLAGS=-Dwarnings`
  that could fail on dependency warnings.
- README examples corrected: muxing PCM WAVs to M4A needs `-c aac`, and
  drop-frame timecode is only valid at 29.97/59.94.

### Added (milestone 4 — documentation and benchmarks)

- README (EN/PT-BR) expanded with installation instructions (prebuilt binaries,
  building from source with Rust 1.85+, and ffmpeg/ffprobe setup per platform),
  quick start, usage recipes for live streams, podcasts and multi-microphone
  audio, and step-by-step import instructions for DaVinci Resolve, Premiere Pro
  and Final Cut Pro.
- A tuning table documenting every analysis/rendering knob (`--threshold` vs
  `--auto`, hysteresis, minimum durations, margins, gap merging, silent speed,
  frame-rate snapping, stream copy and hardware encoders) plus the `--probe`,
  `--timecode` and custom-frame-grid helpers.
- Criterion benchmark suite in `crates/jumpcut-core/benches/analysis.rs` covering
  streaming frame measurement at one-minute and two-hour scales, the full
  detect-and-plan pipeline, exact NTSC snapping and drop-frame timecode
  round-trips.
- Re-exported `frames_from_chunks` and `frames_from_samples` from the
  `jumpcut-core` crate root so the streaming API used by the benchmarks is
  available to library consumers.

### Added (milestone 3 — outputs)

- ffmpeg rendering with automatic strategy selection: a `filter_complex` graph
  for small plans and silent-speed retimes, a concat-demuxer join for large
  plans. Re-encoding defaults to `libx264 -crf 18` / `aac 192k`; `--copy`
  stream-copies codecs with a keyframe-imprecision warning; `--hw-encoder`
  passes an encoder name through to ffmpeg.
- Exact `atempo` chaining for `--silent-speed`, with a retimed video frame rate
  so output durations stay accurate.
- Timeline exporters: FCPXML 1.10 (asset/format/spine, `N/Ds` rational seconds),
  Premiere xmeml v4 (sequence + clipitems), CMX3600 EDL with drop-frame labels,
  OTIO JSON, ffmpeg concat lists and machine-readable timeline JSON.
- `--preview` terminal summary with segment counts, removed time/percentage and
  an ASCII loudness sparkline; `--export` writes timelines to stdout or a file.
- `insta` snapshots for all six exporters plus the preview, and end-to-end
  render tests that generate media and assert output duration via ffprobe.

### Added (milestone 2 — analysis)

- Streaming frame analysis: configurable RMS/peak dBFS windows and hops
  (defaults 30 ms / 10 ms) with bounded PCM memory.
- Absolute (`--threshold`) and adaptive (`--auto`) thresholds; the adaptive
  formula uses the 10th/90th loudness percentiles and is documented in the
  `analysis::threshold` module.
- Two-level hysteresis, `--min-silence`, `--min-clip`, one- or two-sided
  `--margin`, short-gap merging and exact frame snapping (including NTSC rates).
- `--silent-speed` planning with `atempo` factor chaining for speeds above 4x.
- Single-stream and max-combined multi-stream analysis via `--audio-stream` /
  `--combine-streams`.
- `analyze` subcommand with terminal preview (loudness sparkline) and `--json`.
- Pure-Rust synthetic PCM tests with exact segments, proptest invariants and a
  two-hour release-mode performance test.

## [0.1.0] - 2026-11-20

### Added

- Cargo workspace with `jumpcut-core` (library) and `jumpcut` (clap CLI).
- `rustfmt.toml`, `clippy.toml` and CI for Ubuntu, Windows and macOS with
  ffmpeg installation.
- Release workflow skeleton (never run from local development).
- MIT LICENSE, README (EN/PT-BR), CHANGELOG and CONTRIBUTING.
- Exact `Rational` / `FrameRate` arithmetic with NTSC rates and frame snapping.
- SMPTE timecode formatting/parsing including drop-frame boundaries.
- `ffprobe` JSON metadata reading with exact rational durations/rates.
- Streaming ffmpeg `f32le` PCM decoding over a pipe with clear missing-tool
  errors and checked exit status.
- Unit and property tests for timing, timecode, probing and decoding.
