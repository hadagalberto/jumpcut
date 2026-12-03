# Improvements 2026-12

Status of the items from the December 2026 review (starting score 6/10).
Every test listed uses an oracle that is independent of jumpcut: ffprobe and
ffmpeg's `volumedetect` / `-count_frames`, the OpenTimelineIO adapters,
hand-derived fixtures with the expected values written in the test, or a
formula written out in the test (SMPTE drop-frame, frame-grid rationals).

| # | Item | Status | Tests |
| --- | --- | --- | --- |
| 1 | Render every audio stream | DONE | `tests/render_multistream.rs`: `every_audio_stream_survives_render` (filter script), `every_audio_stream_survives_concat_render` (`max_filter_segments = 0`), `single_stream_container_receives_a_mix_of_all_streams`; `render::tests::multi_stream_graph_trims_and_maps_every_audio_stream`, `concat_join_maps_every_audio_stream`, `single_stream_containers_mix_every_audio_stream` |
| 2 | Source start timecode in exports | DONE | `ffprobe::tests::parses_stream_timecode_tag`, `parses_format_timecode_and_chapters`; `tests/nle_schema.rs::source_timecode_offsets_every_exporter`; CI `nle-oracle` (01:00:00;00 and 10:00:00:00 clips) |
| 3 | Frame-aligned NLE timelines | PARTIAL | `plan::tests::final_edit_ends_on_the_frame_grid`; `tests/nle_schema.rs::every_fcpxml_time_is_a_whole_frame` (proptest, 5 rates, FCPXML + xmeml + EDL); corrected `analysis::tests::plan_invariants_hold` |
| 4 | Seeked, parallel segment encodes | DONE | `render::tests::concat_segments_seek_before_input`; `tests/render_accuracy.rs::seeked_segments_keep_exact_frame_count`; benchmark in `CONTRIBUTING.md` |
| 5 | README commands and release claim | DONE | `crates/jumpcut/tests/readme_commands.rs::every_readme_command_parses`, `word_splitter_handles_quotes_redirects_and_comments` |
| 6 | Chapters and subtitles | PARTIAL | `tests/render_streams.rs::chapters_are_remapped_through_the_plan`, `subtitle_cues_are_retimed_or_warned`; `render::tests::chapters_move_through_the_plan` |
| 7 | CLI robustness | DONE | `crates/jumpcut/tests/cli_ux.rs`: `broken_stdout_pipe_exits_cleanly`, `negative_threshold_without_equals_parses`, `video_without_audio_has_a_clear_error`, `render_progress_is_drawn_on_a_terminal` (Linux, under `script(1)`); `tests/render_accuracy.rs::progress_reports_every_segment_and_completes`; `render::tests::progress_lines_are_separated_from_errors` |
| 8 | Independent NLE oracle in CI | PARTIAL | CI job `nle-oracle`: `ci/check_dtd.sh`, `ci/nle_oracle.sh`, `ci/oracle_nle.py` |
| 9 | `--keep`, `--cut`, `--invert` | DONE | `plan::tests::forced_keep_overrides_detected_silence`, `forced_cut_removes_speech`, `invert_yields_the_complement_of_kept_spans`, `parses_ranges_in_seconds_and_clock_time`, proptest `kept_and_inverted_spans_tile_the_timeline`; CLI `keep_and_cut_ranges_are_repeatable` |
| 10 | Preview sparkline and edit list | DONE | `plan::tests::sparkline_reflects_speech_share`; `preview::tests::long_edit_lists_are_truncated` |
| 11 | Metadata, MSRV, pedantic | DONE | CI job `msrv (1.85)`; CI clippy with `[workspace.lints.clippy] pedantic`; `cargo package -p jumpcut --list` (run locally only) |
| 12 | CI speed and release dry run | DONE | CI `test (ubuntu-latest)` with the cached static ffmpeg; `release.yml` dispatch run 47118258071 |

## Notes per item

1. Single-stream containers (`.wav`, `.mp3`, `.flac`, `.aac`) get an
   `amix=normalize=0` of all streams, with a warning. With `--copy` they keep
   the first stream, with a warning, because stream copy cannot mix. Language
   and title tags are written back per output stream.
2. Drop-frame follows the source timecode (a `;` or `.` separator at an NTSC
   rate). `--drop-frame` still forces it. OTIO `source_range` values are
   offset as well as `available_range`, so they stay inside the media range.
3. **PARTIAL:** cut boundaries and the end of the media are on the frame grid
   (the plan tiles `[0, floor(duration))` and keeps the real duration in
   `source_duration`). With `--silent-speed`, the *record* duration of a
   sped-up span is `source / speed`, which is usually not a whole number of
   frames (checked: `--silent-speed 3` gives an `asset-clip` duration of
   `7007/18000s`). Fixing this needs frame-rounded retime durations in the
   planner, render and every exporter, and is left open.
4. `-bf 0` was removed: `render_accuracy.rs` (B-frame input, 30 spans) passes
   on ffmpeg 8.1 (Linux), Homebrew (macOS), Chocolatey (Windows) and 9.0.2
   locally. On the maintainer machine a 10-minute 720p clip with 300 spans
   renders in 35.6 s, against 39.6 s for a plain re-encode (limit: 2x).
5. Top-level `--json` / `--compact` were added, so the documented commands
   work as written. No tag or release was created: the README now says
   prebuilt binaries will be published starting with v0.1.0. Every
   `jumpcut` command in both READMEs was also run on generated media (all 45
   passed; the `--hw-encoder h264_nvenc` line was skipped because it needs
   NVIDIA hardware), and `cargo install --git … jumpcut --locked` was run
   into a scratch root.
6. **PARTIAL:** chapters are remapped and written through an ffmetadata
   input. A chapter that starts inside a cut moves to the next kept moment
   instead of being dropped (it then still marks the topic change); it is
   dropped only when nothing after it is kept, with a warning. Subtitle
   streams are not retimed: they are left out of the render and a warning
   says how many were dropped; the test also checks that no chapter keeps
   its stale source time.
7. The progress line is drawn only when stderr is a terminal. It is fed by
   ffmpeg's `-progress pipe:2` output; the callback test covers both render
   strategies, and `render_progress_is_drawn_on_a_terminal` runs the binary
   under `script(1)` on Linux CI and asserts `rendering: segment …/15
   (100%)` on the pseudo-terminal (and nothing when stderr is piped). It was
   not observed on Windows: the terminal panel used for this work did not
   show it.
8. **PARTIAL:** OTIO and xmeml are compared exactly (0 frames) at 29.97 DF
   and 25 fps, and FCPXML exactly at 25 fps. `otio-fcpx-xml-adapter` 1.0.0
   truncates frame rates to integers (`int(float(rate) / float(total))` in
   `fcpx_xml.py`), so at 29.97 it cannot read FCPXML exactly; there the
   oracle allows one frame. Locally, changing one `<in>` or `asset-clip`
   start by one frame makes the oracle fail. The DTD fixture's SHA-256
   matches the CommandPost copy (pinned commit).
9. Forced ranges are applied after margins and are protected from
   `--merge-gap` and `--min-clip` (a forced keep is kept even when shorter
   than `--min-clip`). The plan suggested applying them before margins;
   applying them last is what makes a forced keep exact. `--invert` cannot be
   combined with `--silent-speed`.
10. The sparkline averages power (`10*log10(mean(10^(dB/10)))`). `preview()`
    shows 20 edit lines; `--verbose` shows all.
11. `homepage` is not set: cargo reports it as redundant with `repository`,
    and the item asks for no metadata warnings. The MSRV job checks the
    library and binary only, because dev-dependencies (proptest 1.12) need
    Rust 1.88. `clippy::nursery` was not adopted. The two long test
    validators keep their shape with a reasoned `allow`.
12. The ubuntu job uses a pinned BtbN static ffmpeg 8.1 (SHA-256 checked,
    cached): the job took under a minute instead of about 24. The release
    dispatch run built four archives and `SHA256SUMS`; the publish job was
    skipped. Publishing now needs a manual dispatch from a `v*` tag with
    `publish` set; it has never run, so the upload of `SHA256SUMS` to a
    release is untested.
