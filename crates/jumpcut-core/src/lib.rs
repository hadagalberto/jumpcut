//! Core library for jumpcut.
//!
//! The library covers timing, decoding, analysis, planning, rendering and
//! timeline export:
//!
//! - exact [`Rational`] time and [`FrameRate`] arithmetic (no NTSC float drift);
//! - [`Timecode`] formatting/parsing, including drop-frame counting;
//! - [`probe_file`] for reading metadata through ffprobe;
//! - [`PcmDecoder`] for streaming `f32le` samples out of ffmpeg;
//! - [`analysis`] for streaming RMS/peak frames, adaptive thresholds, hysteresis,
//!   silence detection and frame-accurate edit planning;
//! - [`render`] for ffmpeg rendering with automatic strategy selection, stream
//!   copy and hardware encoder passthrough;
//! - [`export`] for FCPXML, Premiere, EDL, OTIO, concat and JSON timelines;
//! - [`preview`] for the terminal summary and loudness sparkline.

#![deny(missing_docs)]
#![deny(unsafe_code)]
#![warn(clippy::pedantic)]
#![allow(
    clippy::must_use_candidate,
    reason = "pure getters are common in this API"
)]
#![allow(
    clippy::module_name_repetitions,
    reason = "type names intentionally mirror their module"
)]

pub mod analysis;
pub mod decode;
pub mod export;
pub mod ffprobe;
pub mod preview;
mod process;
pub mod rational;
pub mod render;
pub mod timecode;
pub mod tool;

pub use analysis::{
    Analysis, AnalysisConfig, AnalysisError, Dbfs, DetectionThresholds, Edit, EditOverrides,
    FrameConfig, Margins, Seconds, SegmentPlan, SilenceRegion, StreamSelection, ThresholdSelection,
    TimeSpan, analyze_file, analyze_frames, analyze_samples, atempo_chain, detect_silences,
    frames_from_chunks, frames_from_samples, parse_margins, parse_range, resolve_thresholds,
    sparkline,
};
pub use decode::{DecodeError, DecodeOptions, PcmDecoder, decode_all};
pub use export::{
    ExportContext, ExportError, ExportFormat, Scan, TimelineClip, VideoInfo, compact_analysis,
    export,
};
pub use ffprobe::{
    AudioStream, ChapterInfo, MediaInfo, ProbeError, StartTimecode, VideoStream, probe_file,
};
pub use preview::{
    DEFAULT_MAX_EDIT_LINES, DEFAULT_SPARKLINE_WIDTH, preview, render_preview, render_preview_with,
};
pub use rational::{FrameRate, Rational, RationalError};
pub use render::{
    AudioTrackTags, DEFAULT_MAX_FILTER_SEGMENTS, MAX_PARALLEL_SEGMENTS, RenderError, RenderOptions,
    RenderOutcome, RenderPlan, RenderProgress, RenderSegment, RenderStrategy, choose_strategy,
    ffmpeg_args, ffmpeg_args_with_chapters, filter_script, remap_chapters, render,
    render_with_progress, segment_args, segment_concat_list,
};
pub use timecode::{Timecode, TimecodeError};

#[cfg(test)]
mod process_tests {
    use std::io::Write;
    use std::process::{Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use super::process::{DIAGNOSTIC_LIMIT, Deadline, capture};

    #[test]
    fn subprocess_capture_drains_both_pipes_and_enforces_its_deadline() {
        const MODE: &str = "JUMPCUT_CAPTURE_TEST_CHILD";
        match std::env::var(MODE).as_deref() {
            Ok("flood") => {
                std::io::stdout().write_all(&vec![b'x'; 96 * 1024]).unwrap();
                std::io::stderr().write_all(&vec![b'y'; 96 * 1024]).unwrap();
            }
            Ok("wait") => std::thread::sleep(Duration::from_secs(30)),
            _ => {
                let make_child = |mode| {
                    let mut command = Command::new(std::env::current_exe().unwrap());
                    command.args(["--exact", "process_tests::subprocess_capture_drains_both_pipes_and_enforces_its_deadline", "--nocapture"])
                        .env(MODE, mode);
                    command
                };
                // Both streams exceed typical pipe capacity. The child must
                // exit normally even when we retain only the prefix.
                let output =
                    capture(&mut make_child("flood"), Duration::from_secs(10), 1024).unwrap();
                assert!(output.status.success());
                assert!(output.stdout.truncated && output.stderr.truncated);
                assert_eq!(output.stdout.bytes.len(), 1024);
                assert_eq!(output.stderr.bytes.len(), DIAGNOSTIC_LIMIT);
                let error = capture(&mut make_child("wait"), Duration::from_millis(250), 1024)
                    .err()
                    .expect("the child sleeps beyond the deadline");
                assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
            }
        }
    }

    #[test]
    fn segment_cancellation_reaps_an_in_flight_child() {
        const MODE: &str = "JUMPCUT_CANCELLATION_TEST_CHILD";
        if std::env::var_os(MODE).is_some() {
            std::thread::sleep(Duration::from_secs(30));
            return;
        }
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "process_tests::segment_cancellation_reaps_an_in_flight_child",
            ])
            .env(MODE, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut waiter =
            Deadline::watch_until(child, Duration::from_secs(5), Some(cancelled.clone()));
        cancelled.store(true, Ordering::Release);
        // The child cannot finish its sleep within the watchdog deadline.
        // Interrupted distinguishes cancellation from expiry without timing assertions.
        assert_eq!(
            waiter.wait().unwrap_err().kind(),
            std::io::ErrorKind::Interrupted
        );
    }
}
