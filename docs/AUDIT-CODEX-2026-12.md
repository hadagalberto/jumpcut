# Independent audit, December 2026

The review used [SPEC.md](../SPEC.md) as its baseline and checked both READMEs,
the prior [improvements](IMPROVEMENTS-2026-12.md) and [review findings](REVIEW-FIXES.md),
the Rust workspace, and CI. Test inputs use generated media, synthetic metadata,
or hand-specified edit plans.

## Findings

| ID | Severity | Location | Description | Fix | Regression test |
| --- | --- | --- | --- | --- | --- |
| JC-01 | High | `analysis/plan.rs` | Asymmetric margins applied the first value after speech. Gap merging removed speech between nearby cuts. | Apply margins before and after speech in the documented order. Rejoin kept spans across strictly shorter interior silences. | `margins_keep_silence_adjacent_to_speech`, `merge_gap_joins_kept_spans_across_short_interior_cuts` |
| JC-02 | High | `analysis/plan.rs` | A forced cut could become a speed-up or disappear under an overlapping forced keep. Repeated range subtraction and minimum-clip cleanup also rescanned the edit list. | Keep explicit cuts as hard cuts, with precedence in overlaps. Process sorted ranges and minimum-clip gaps in order. | `explicit_cut_removes_media_during_retime_and_overlapping_keeps`, `kept_and_inverted_spans_tile_the_timeline` |
| JC-03 | High | `analysis/file.rs`, `decode.rs`, `render.rs` | Combining unequal tracks failed. Delayed audio was treated as starting at zero and the filter render could move it earlier or lose silence after a track ended. | Align decoded streams to media timestamps, combine by maximum on a shared grid, and pad the filter render before trimming tracks independently. | `combines_tracks_with_different_start_and_end_times` |
| JC-04 | High | `rational.rs`, `timecode.rs`, `analysis/plan.rs` | Large fractions overflowed comparisons and rounding. Deserialization bypassed invariants, repeated signs were accepted, and huge clock fields could panic. | Use checked reductions and exact comparisons and rounding. Validate parsed and deserialized fields. | `large_fractions_compare_and_round_without_overflow`, `rejects_malformed_numbers_and_validates_deserialized_invariants`, `clock_ranges_reject_unrepresentable_and_invalid_fields`, `rejects_an_unrepresentable_source_frame_count` |
| JC-05 | High | `process.rs`, `decode.rs`, `ffprobe.rs`, `render.rs` | Media child processes could stall the caller and unbounded diagnostic capture could exhaust memory. | Bound subprocess lifetime, drain both pipes, cap retained diagnostics and metadata, and bound progress-line parsing. | `subprocess_capture_drains_both_pipes_and_enforces_its_deadline`, existing corrupt-input and progress tests |
| JC-06 | High | `render.rs`, CLI export | Copy rendering could target the source through a temporary concat list. Failed renders could leave a partial destination. Timeline export could overwrite its source. | Reject source/destination equality and stage completed files in the destination directory before replacing it. | `failed_render_preserves_existing_content_and_copy_cannot_replace_its_source`, `local_paths_with_option_prefixes_and_unicode_are_files` |
| JC-07 | Medium | `analysis/frame.rs`, `analysis/file.rs`, CLI JSON | Huge window settings could overflow or request unbounded storage. File analysis kept all streams' frame arrays, and full JSON built intermediate copies of the complete document. | Bound window capacity, overlap and retained frames. Reduce one stream at a time and serialize full analysis directly to stdout. | `rejects_windows_that_cannot_be_buffered`, `bounds_the_number_of_windows_covering_each_sample`, `file_frame_limit_accepts_the_boundary_and_keeps_previous_frames`, `broken_stdout_pipe_exits_cleanly` |
| JC-08 | Medium | `ffprobe.rs`, `render.rs` | Rounded duration could omit the last NTSC frame. Attached artwork was counted as timed video and malformed stream timecode could mask a valid fallback. | Recover exact durations from stream ticks when consistent with the container, exclude attached pictures, and use the first valid timecode. | `duration_ticks_preserve_the_last_ntsc_frame`, `attached_artwork_is_not_a_timed_video_stream`, `invalid_stream_timecode_does_not_hide_valid_container_timecode` |
| JC-09 | Medium | `timecode.rs`, `rational.rs`, exporter dispatch | Inexact NTSC lookalikes were accepted for drop-frame. Low rates could divide by zero and a three-digit frame field could fail to parse its own valid label. | Derive drop-frame support from the exact rate, use a nonzero nominal count and validate frame fields with the rate's width. | `exact_ntsc_drop_frame_and_large_nominal_rates`, existing dropped-label and rollover tests |
| JC-10 | Medium | FCPXML, Premiere, OTIO and EDL exporters | Retimes created fractional record frames, FCPXML maps ignored nonzero clip starts, and Premiere and EDL expressed speed only in comments. Audio-only XML and OTIO declared video. | Project fixed-frame export durations onto the record grid, map source endpoints, emit retime data and omit nonexistent video tracks. | `retimed_nle_exports_keep_whole_frames_and_map_the_original_source`, existing schema, DTD and source-timecode checks |
| JC-11 | Medium | `export/mod.rs`, concat/EDL exporters, FFmpeg arguments | Single-line formats accepted newline paths, file URLs could rewrite path bytes, and option-looking relative paths could confuse probing. FFmpeg time arguments lost precision on large numbers. | Build absolute local input arguments, restrict FFmpeg media input protocols to files, reject unrepresentable ffconcat paths, escape XML and file URLs, and round microseconds from exact fractions. | `concat_requires_a_single_line_and_quotes_utf8_paths`, `xml_escapes_control_characters_and_preserves_attribute_whitespace`, platform file URL tests, `local_paths_with_option_prefixes_and_unicode_are_files`, `concat_seconds_use_six_decimal_places` |
| JC-12 | Medium | `render.rs` | An explicit parallel count bypassed the four-worker cap. Large retime graphs could exceed the OS command-line limit. | Cap the worker count and pass large graphs by file, with a fallback to the older FFmpeg graph-file flag. | `requested_workers_still_obey_the_memory_bound`, `ffmpeg_accepts_the_file_form_of_a_large_filter_graph`, `legacy_filter_file_flag_is_used_only_for_an_unrecognized_option` |
| JC-13 | Low | `analysis/threshold.rs` | Caller-supplied non-finite frame measurements could propagate NaN through the adaptive threshold. | Treat NaN as the same floor used for non-finite samples during frame measurement. | `adaptive_percentiles_stay_finite_for_nonfinite_pcm_measurements` |
| JC-14 | Medium | `ci.yml`, `ci/`, README tests | Push CI ran only on the default branch, the DTD check fetched a remote copy, the NLE oracle derived expectations from Jumpcut output, and README coverage stopped at parsing. | Enable branch-wide CI and explicit builds, pin the offline DTD hash, use hand-calculated fixture coordinates, and execute the README media recipes. Make the wall-clock assertion opt-in and fix property test seeds and case counts. | `both_readmes_run_their_media_recipes`, `ci_uses_per_os_ffmpeg_and_the_release_test_gate`, `ci/nle_oracle.sh`, `ci/check_dtd.sh`, `two_hour_performance_bound` |

## Specification coverage

| Requirement | Audit result |
| --- | --- |
| Stable Rust workspace, clap CLI, pipe-based FFmpeg tools, installation hints, bilingual READMEs, MIT and repository guides | Existing architecture and entry points verified. Subprocess and path fixes in JC-05 and JC-11. Release workflow is outside the audit changes. |
| Configurable streaming RMS and peak, default 30 ms / 10 ms, absolute and adaptive thresholds, tenth and ninetieth percentiles and hysteresis | Covered by frame, threshold and synthetic PCM tests. Frame measurement is bounded. A returned `Analysis` contains its measurement frames, subject to the file-analysis limit in JC-07. |
| Minimum silence, minimum clip, asymmetric padding, merging and speed-up | Planner boundary tests verify detected and forced edits. JC-01 and JC-02 address selection and overrides. The render suite exercises atempo and both render strategies. |
| Select a track or combine by maximum | Covered with distinct synthetic tracks, including unequal durations and a delayed guest in JC-03. |
| Frame-grid snapping and exact NTSC rates | Rational, source timecode, frame-grid and render tests cover 24000/1001, 30000/1001 and 60000/1001. Source and projected record positions are separate for retimes. |
| Automatic render strategy, default codecs, copy warning and encoder passthrough | Existing render tests cover small and seeked large plans, WAV PCM, codec arguments, stream copy and hardware encoder argument forwarding. JC-06 and JC-12 add error and resource boundaries. |
| Six timeline exporters, FCPXML 1.10, xmeml v4 and CMX3600 drop-frame | Existing snapshots and structural validators, the exact retime fixture and the independent CI adapter fixture cover all export paths. FFconcat uses the demuxer's microsecond precision. |
| Terminal preview and JSON analysis | Both README forms run on synthetic media, including compact and full JSON. Tests cover ASCII sparkline, truncated edit lists and early stdout closure. |
| Synthetic fixtures, invariant properties, snapshots, end-to-end duration and performance | The suite uses bounded synthetic fixtures, deterministic property cases and existing read-back oracles. Kept and cut spans tile the editable interval. The two-hour PCM fixture always checks correctness and uses `JUMPCUT_CHECK_PERFORMANCE` for the release timing assertion. |
| GitHub Actions on Ubuntu, Windows and macOS | CI covers push, pull requests and manual runs with dependency caching, build, formatting, Clippy and release tests. The adapter job and Rust 1.85 check remain separate. |

## Suspected but unconfirmed

- Import behavior for retimed Premiere XML and CMX motion events can vary by host. Automated tests check emitted schema and coordinates. Native Adobe, Apple and Resolve imports were outside local verification.
- Variable-frame-rate video and a forced `--fps` different from the source can shift boundaries relative to decoded timestamps. The frame-grid tests cover constant rates.
- The concat re-encode path has less coverage for streams whose timestamps or durations differ. The unequal-track playback regression exercises the filter strategy.

## Remaining limitations

- The source duration can include a fractional trailing frame. The frame-aligned plan covers `timeline_end`, and JSON retains the exact `source_duration`. Therefore kept plus cut describes the editable interval for video.
- Full analysis still retains measurement frames for previews, exact percentile estimation and the public analysis result. The file limit is 4,000,000 frames, the window limit is 1,048,576 samples and overlap is limited to 256 hops.
- The copy strategy uses keyframe seeks and retains its documented accuracy warning. FFconcat records requested speed-ups in comments. Subtitle retiming remains outside this milestone.
- The export context exposes the presence of video and a shared frame rate. It does not carry source audio channel counts or sample rates, so xmeml still writes generic audio format metadata.
- A media process has a deadline, but FFmpeg's decoder and encoder allocations depend on the media and build. Local-only protocol selection still permits local references within containers.
- README media examples run with installed FFmpeg and generated fixtures. Package-manager installation, network-based source installation, GUI imports and physical encoders need their respective environments. Codec passthrough is tested without GPU hardware.
- This checkout was verified on Windows. Ubuntu and macOS, the minimum-toolchain CI job and the OpenTimelineIO adapter job require the GitHub Actions run.

## Local verification

Windows with FFmpeg 9.0.2 passed the workspace build, all-target type check,
format check and Clippy with warnings denied. All 202 tests passed in both
debug and release profiles. The two-hour release timing
assertion passed with `JUMPCUT_CHECK_PERFORMANCE` enabled, and all five
Criterion cases passed in test mode. The pinned DTD checksum and the separate
PAL and NTSC JSON, EDL and concat checks passed offline.

## Correctness and security pass

### Findings

| ID | Severity | Location | Description | Fix | Test |
| --- | --- | --- | --- | --- | --- |
| JC-15 | High | `analysis/detect.rs`, `analysis/plan.rs` | Extreme, parseable timings could panic while detecting silence, applying margins, snapping boundaries or calculating edit durations. | Use checked arithmetic inside the fallible analysis entry points. Reject negative source durations and zero sample rates. | `analysis_returns_an_error_for_unrepresentable_or_invalid_timing`, `analysis_rejects_a_margin_with_an_unrepresentable_cut_boundary` |
| JC-16 | Medium | `rational.rs`, `timecode.rs`, `export/mod.rs` | Representable sums could fail when intermediate products overflowed. Padded decimals could fail to parse, and ffconcat fell back to approximate timestamps. | Reduce wider integer intermediates before narrowing and round scaled times exactly. Strip insignificant decimal zeroes before building the scale. | `large_intermediates_cancel_before_narrowing`, `decimal_trailing_zeroes_do_not_change_representability`, `concat_rounds_large_seconds_without_float_conversion` |
| JC-17 | Medium | `analysis/frame.rs` | The documented case of a measurement window shorter than its hop was rejected. A streaming implementation also needs to distinguish a complete hop from a partial final hop. | Measure the window, discard the intervening samples and emit a final partial hop at end of input. | `chunked_windows_match_direct_sample_slices`, `gapped_analysis_does_not_buffer_the_unmeasured_audio` |
| JC-18 | High | `render.rs` | Seeked concat encodes omitted packets for delayed tracks and tracks that ended before another kept span. | Align audio on the seek-relative timeline, pad each track to the segment duration, and mix after alignment. | `concat_render_keeps_delayed_and_ended_tracks_aligned` uses FFmpeg's volume meter on both rendered tracks. |
| JC-19 | Medium | `render.rs` | Lossy UTF-8 conversion could send FFmpeg a different Unix path from the one opened by analysis. | Pass native paths to FFmpeg. The existing public helpers for showing arguments still return strings. | `renderer_opens_the_exact_native_source_path` |
| JC-20 | Medium | `tool.rs` | Windows batch wrappers could be selected for media calls with untrusted filenames or tags. Unix discovery could stop at a file without execute permission. | Resolve an absolute executable path for each media tool, require native `.exe` files on Windows and check execute bits on Unix. | `media_lookup_skips_batch_wrappers_on_path`, `media_lookup_skips_non_executable_path_entries` |
| JC-21 | Medium | `export/mod.rs`, NLE exporters | A mixed-rate export could place clips or start timecode between declared frames and extend past the last whole source frame. | Project source boundaries and the record cursor onto the export grid, and keep clips within the whole-frame source range. | `fcpxml_projects_mixed_source_and_edit_rates_onto_the_declared_grid`, updated NTSC snapshots and xmeml frame-count checks |
| JC-22 | Medium | `decode.rs`, `analysis/file.rs` | Whole-file PCM collection could allocate without a bound. Combining tracks retained a second full measurement array. | Limit whole-file collection, keep the streaming decoder available, and reduce each track into the shared frame grid in chunks. | `whole_file_decode_enforces_its_sample_limit`, `stream_reduction_counts_overlapping_chunks_against_their_source_offset` |
| JC-23 | Medium | `render.rs`, `process.rs` | One failed encode could leave sibling encoders running until they finished or reached their own deadlines. | Preserve the first error, signal the other workers and reap their children. | `segment_cancellation_reaps_an_in_flight_child` |
| JC-24 | Medium | `render.rs`, `analysis/plan.rs` | Chapter remapping rescanned the full edit list for each chapter. An unrepresentable cue could panic the render. | Map sorted chapters in one pass and omit a cue whose exact record time cannot fit. | `unrepresentable_chapter_boundary_does_not_panic_or_shift_other_chapters`, existing chapter boundary tests |
| JC-25 | Medium | `render.rs` | The default H.264 encoder failed when writing video to WebM. | Select VP9 with the existing CRF setting for WebM and preserve explicit encoder selection. | `default_webm_render_uses_compatible_video_and_audio_codecs` |
| JC-26 | Low | `Cargo.lock` | RustSec reported that `pin-project-lite` 0.2.18 was yanked. | Update the locked dependency to 0.2.19. | `cargo audit --deny warnings` |
| JC-27 | Medium | `tests/render_accuracy.rs`, `render.rs` tests | The native-path fixture tried to create a filename with invalid UTF-8 on macOS. APFS rejected it before the renderer ran. | Render a valid Unicode filename on all CI platforms, retain the raw-byte fixture on Linux, and check that both Unix render argument builders preserve non-UTF-8 bytes in memory. | `renderer_opens_the_exact_native_source_path`, `native_render_arguments_preserve_non_utf8_path_bytes` |

### Suspected but unconfirmed

- Variable-frame-rate sources and user-supplied frame rates can differ from
  the actual decoded presentation timestamps. The local media fixtures
  cover constant-rate sources.
- Native editors can interpret retimes, relinking and generic audio format
  metadata differently. The tests cover XML/JSON structures and frame
  coordinates, with native editor imports outside the test environment.

### Known limitations

- FFmpeg and ffprobe run as local applications with their own resource
  usage and file access. Allowed local containers may reference other
  files on disk. The RustSec scan covers the Cargo lockfile.
- The streaming PCM path keeps its existing measurement-frame limit.
  Verbose preview and timeline exporters can still allocate in proportion
  to the number of edits. A large retimed render can require a large
  FFmpeg filter graph.
- Stream copy remains keyframe-imprecise. FFconcat export can describe
  speed-ups only in comments. FFconcat requires a path it can represent
  as UTF-8 on one line.
- This pass uses headless checks on Windows. The GitHub Actions jobs cover
  Ubuntu, macOS and third-party NLE adapter imports.

### Local verification

On Windows with FFmpeg 9.0.2, 219 tests passed in both debug and release
profiles. The workspace build, all-target type check, formatting, Clippy with
warnings denied, Rust 1.85 compatibility check and pinned DTD checksum passed.
The opt-in two-hour timing assertion and all five Criterion test cases passed.
RustSec 0.23.0 found no vulnerabilities or warnings in 125 locked dependencies
using advisory database revision `7720381ba`.

After correcting the native-path fixture, all 220 tests passed on Windows
in debug and release. The workspace build, all-target type check, formatting,
Clippy, Rust 1.85 check, cached RustSec scan, pinned DTD checksum and
OpenTimelineIO adapter checks for both fixtures also passed. The GitHub
Actions rerun will verify the Unix-specific cases.
