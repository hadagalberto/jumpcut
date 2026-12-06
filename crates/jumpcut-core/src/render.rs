//! ffmpeg rendering of an edit plan.
//!
//! Two strategies are available:
//!
//! * [`RenderStrategy::FilterScript`] builds one `filter_complex` graph with
//!   `trim`/`atrim` and `concat`. It is frame accurate, supports `atempo`
//!   retimes and avoids temporary files, but grows with the segment count.
//! * [`RenderStrategy::ConcatDemuxer`] joins trimmed segments through an ffmpeg
//!   concat list. Re-encode mode first renders each span into a temporary
//!   file, seeking with `-ss` *before* `-i` so each encode decodes only its own
//!   span, and runs up to [`MAX_PARALLEL_SEGMENTS`] encodes at once; the
//!   finished spans are then joined with a stream copy. Stream-copy mode
//!   references the original media with `inpoint`/`outpoint` pairs (and warns
//!   that cuts may snap to keyframes).
//!
//! Small plans use the filter script; large plans use the concat demuxer. Any
//! silent-speed retime forces the filter script because atempo needs filters.
//!
//! Every audio stream of the source is rendered (a multi-microphone podcast
//! keeps all of its tracks), with language/title tags re-applied because
//! ffmpeg filters drop them. Containers that hold a single audio stream (WAV,
//! MP3, FLAC, ADTS AAC) receive a mix of all streams instead. Chapters are
//! remapped onto the edited timeline; subtitle streams are dropped with a
//! warning.

use std::ffi::{OsStr, OsString};
use std::fmt::Write;
use std::io::{self, BufRead, BufReader, Read, Write as IoWrite};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tempfile::NamedTempFile;
use thiserror::Error;

use crate::analysis::{Analysis, Edit, SegmentPlan};
use crate::export::{checked_concat_path, concat_seconds};
use crate::ffprobe::{ChapterInfo, ProbeError, probe_file};
use crate::process::{DIAGNOSTIC_LIMIT, Deadline, MEDIA_TIMEOUT};
use crate::rational::Rational;
use crate::tool;

/// Default segment count up to which a single filter graph is used.
pub const DEFAULT_MAX_FILTER_SEGMENTS: usize = 12;

/// Upper bound on concurrent per-segment encodes in the concat strategy.
///
/// Each encode is a full ffmpeg process with its own decoder and encoder
/// buffers, so the bound keeps memory use predictable on large machines.
pub const MAX_PARALLEL_SEGMENTS: usize = 4;

/// The ffmpeg rendering approach chosen for a plan.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenderStrategy {
    /// One `filter_complex` graph with `trim`/`atrim` and `concat`.
    FilterScript,
    /// A concat-demuxer list with `inpoint`/`outpoint` directives.
    ConcatDemuxer,
}

impl std::fmt::Display for RenderStrategy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::FilterScript => f.write_str("filter-script"),
            Self::ConcatDemuxer => f.write_str("concat-demuxer"),
        }
    }
}

/// Errors produced while rendering.
#[derive(Debug, Error)]
pub enum RenderError {
    /// The input file does not exist.
    #[error("input file not found: `{0}`")]
    InputNotFound(PathBuf),
    /// ffmpeg could not be found on `PATH`.
    #[error("{}", tool::missing_message(tool))]
    ToolMissing {
        /// Name of the missing executable.
        tool: String,
    },
    /// ffprobe failed to read the input metadata.
    #[error(transparent)]
    Probe(#[from] ProbeError),
    /// A temporary concat list could not be created.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// ffmpeg could not be started.
    #[error("failed to spawn `{tool}`: {source}")]
    Spawn {
        /// Name of the executable.
        tool: String,
        /// Underlying I/O error.
        source: io::Error,
    },
    /// ffmpeg exited with a failure status.
    #[error("`{tool}` failed with {status}: {stderr}")]
    ProcessFailed {
        /// Name of the executable.
        tool: String,
        /// Exit status reported by the OS.
        status: String,
        /// Captured standard error.
        stderr: String,
    },
    /// The plan retained no media, so there is nothing to render.
    #[error("edit plan retains no media; refusing to render an empty file")]
    NoKeptSegments,
    /// Rendering options were invalid.
    #[error("invalid render options: {0}")]
    InvalidOptions(String),
}

/// Language and title tags re-applied to one rendered audio stream.
///
/// ffmpeg does not carry stream tags through `filter_complex`, so they are
/// read with ffprobe and written back explicitly.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AudioTrackTags {
    /// ISO 639 language code.
    pub language: Option<String>,
    /// Stream title (for example a speaker name).
    pub title: Option<String>,
}

/// Controls codec selection and strategy choice.
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent switches mirroring ffmpeg's stream layout"
)]
pub struct RenderOptions {
    /// Stream-copy the input codecs (imprecise because cuts snap to keyframes).
    pub copy: bool,
    /// Video encoder override, e.g. `h264_nvenc` or `h264_qsv`.
    pub encoder: Option<String>,
    /// Constant rate factor used with the default `libx264` encoder.
    pub crf: u8,
    /// AAC bitrate in kilobits per second.
    pub audio_bitrate_kbps: u16,
    /// Maximum number of filter-graph segments before switching to concat.
    pub max_filter_segments: usize,
    /// Whether the source has a video stream; probed automatically by [`render`].
    pub has_video: bool,
    /// Whether the source has an audio stream; probed automatically by [`render`].
    pub has_audio: bool,
    /// Number of source audio streams; every one is rendered. Probed by [`render`].
    pub audio_stream_count: usize,
    /// Tags per source audio stream, re-applied to the output. Probed by [`render`].
    pub audio_tags: Vec<AudioTrackTags>,
    /// Mix every audio stream into one, for containers that hold only one.
    /// Decided by [`render`] from the output extension.
    pub mix_audio: bool,
    /// Concurrent per-segment encodes for the concat strategy; `0` picks
    /// half the available cores, capped at [`MAX_PARALLEL_SEGMENTS`].
    pub parallel_segments: usize,
    /// Source frame rate, used to pick a retimed video rate for speed-ups.
    pub frame_rate: Option<crate::rational::FrameRate>,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            copy: false,
            encoder: None,
            crf: 18,
            audio_bitrate_kbps: 192,
            max_filter_segments: DEFAULT_MAX_FILTER_SEGMENTS,
            has_video: true,
            has_audio: true,
            audio_stream_count: 1,
            audio_tags: Vec::new(),
            mix_audio: false,
            parallel_segments: 0,
            frame_rate: None,
        }
    }
}

impl RenderOptions {
    /// Validates numeric parameters.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError::InvalidOptions`] for an out-of-range CRF or an
    /// empty audio bitrate.
    pub fn validate(&self) -> Result<(), RenderError> {
        if self.crf > 51 {
            return Err(RenderError::InvalidOptions(
                "CRF must be between 0 and 51".to_owned(),
            ));
        }
        if self.audio_bitrate_kbps == 0 {
            return Err(RenderError::InvalidOptions(
                "audio bitrate must be positive".to_owned(),
            ));
        }
        if let Some(encoder) = &self.encoder {
            if encoder.trim().is_empty() {
                return Err(RenderError::InvalidOptions(
                    "encoder name must not be empty".to_owned(),
                ));
            }
        }
        if !self.has_video && !self.has_audio {
            return Err(RenderError::InvalidOptions(
                "source has neither audio nor video streams".to_owned(),
            ));
        }
        Ok(())
    }

    /// Number of source audio streams fed into the render.
    const fn audio_inputs(&self) -> usize {
        if !self.has_audio {
            0
        } else if self.audio_stream_count == 0 {
            1
        } else {
            self.audio_stream_count
        }
    }

    /// Number of audio streams in the rendered file.
    const fn audio_outputs(&self) -> usize {
        if self.mixes() { 1 } else { self.audio_inputs() }
    }

    /// Whether several audio streams are mixed into one.
    const fn mixes(&self) -> bool {
        self.mix_audio && self.audio_inputs() > 1
    }

    fn workers(&self, segments: usize) -> usize {
        let automatic = std::thread::available_parallelism()
            .map_or(1, |cores| cores.get() / 2)
            .clamp(1, MAX_PARALLEL_SEGMENTS);
        let requested = if self.parallel_segments == 0 {
            automatic
        } else {
            self.parallel_segments
        };
        requested.clamp(1, segments.clamp(1, MAX_PARALLEL_SEGMENTS))
    }
}

/// One retained source span and its optional playback speed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderSegment {
    /// In point in the source timeline.
    pub start: Rational,
    /// Out point in the source timeline.
    pub end: Rational,
    /// Playback multiplier when this span is sped up.
    pub speed: Option<f64>,
}

/// A validated plan ready to be turned into ffmpeg arguments.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderPlan {
    /// Retained segments in output order.
    pub segments: Vec<RenderSegment>,
    /// Strategy ffmpeg will use.
    pub strategy: RenderStrategy,
}

impl RenderPlan {
    /// Builds a render plan from an analysis.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError::NoKeptSegments`] when nothing would be rendered,
    /// or [`RenderError::InvalidOptions`] for invalid options.
    pub fn from_analysis(
        analysis: &Analysis,
        options: &RenderOptions,
    ) -> Result<Self, RenderError> {
        options.validate()?;
        let segments: Vec<RenderSegment> = analysis
            .plan
            .edits
            .iter()
            .filter(|edit| edit.is_kept())
            .map(|edit| RenderSegment {
                start: edit.span().start,
                end: edit.span().end,
                speed: match edit {
                    Edit::SpeedUp { speed, .. } => Some(*speed),
                    _ => None,
                },
            })
            .collect();
        if segments.is_empty() {
            return Err(RenderError::NoKeptSegments);
        }
        let has_speedups = segments.iter().any(|segment| segment.speed.is_some());
        Ok(Self {
            strategy: choose_strategy(
                segments.len(),
                has_speedups,
                options.copy,
                options.max_filter_segments,
            ),
            segments,
        })
    }
}

/// Chooses the rendering strategy.
///
/// Stream copy requires the concat demuxer; atempo retimes require a filter
/// graph; otherwise small plans use filters and large plans use concat.
#[must_use]
pub const fn choose_strategy(
    segment_count: usize,
    has_speedups: bool,
    copy: bool,
    max_filter_segments: usize,
) -> RenderStrategy {
    if copy {
        RenderStrategy::ConcatDemuxer
    } else if has_speedups || segment_count <= max_filter_segments {
        RenderStrategy::FilterScript
    } else {
        RenderStrategy::ConcatDemuxer
    }
}

/// The result of a successful render.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderOutcome {
    /// Strategy that was used.
    pub strategy: RenderStrategy,
    /// Non-fatal warnings that should be shown to the user.
    pub warnings: Vec<String>,
}

/// Progress reported while rendering.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderProgress {
    /// Segments fully encoded so far (concat strategy), or 0/1 for one graph.
    pub segments_done: usize,
    /// Number of separately encoded segments (1 for a single ffmpeg run).
    pub segments_total: usize,
    /// Share of the output encoded so far, from 0.0 to 1.0.
    pub fraction: f64,
}

/// Label of one per-segment audio chain in the filter graph.
fn audio_label(segment: usize, stream: usize, inputs: usize) -> String {
    if inputs == 1 {
        format!("[a{segment}]")
    } else {
        format!("[a{segment}_{stream}]")
    }
}

/// Labels of the rendered audio outputs, in stream order.
fn audio_output_labels(options: &RenderOptions) -> Vec<String> {
    let inputs = options.audio_inputs();
    if inputs == 0 {
        Vec::new()
    } else if inputs == 1 || options.mixes() {
        vec!["[outa]".to_owned()]
    } else {
        (0..inputs)
            .map(|stream| format!("[outa{stream}]"))
            .collect()
    }
}

/// Builds the `filter_complex` graph for `plan`.
///
/// A single audio stream uses the `[a{i}]`/`[outa]` labels; several streams
/// use `[a{i}_{k}]` per segment and `[outa{k}]` per output stream (or one
/// `amix` into `[outa]` when [`RenderOptions::mix_audio`] is set).
///
/// # Panics
///
/// Panics if the plan has no segments; [`RenderPlan`] guarantees at least one.
#[must_use]
pub fn filter_script(plan: &RenderPlan, options: &RenderOptions) -> String {
    let inputs = options.audio_inputs();
    let mut chains = Vec::with_capacity(plan.segments.len() * (1 + inputs));
    for (index, segment) in plan.segments.iter().enumerate() {
        let start = concat_seconds(segment.start);
        let end = concat_seconds(segment.end);
        if options.has_video {
            let pts = match segment.speed {
                Some(speed) => format!("settb=1/1000000,setpts=(PTS-STARTPTS)/{speed:.6}"),
                None => "settb=1/1000000,setpts=PTS-STARTPTS".to_owned(),
            };
            let mut chain = format!("[0:V:0]trim=start={start}:end={end},{pts}");
            if let (Some(speed), Some(rate)) = (segment.speed, options.frame_rate) {
                let target = (rate.as_rational().to_f64() * speed).clamp(1.0, 1000.0);
                let _ = write!(chain, ",fps={target:.6}");
            }
            let _ = write!(chain, "[v{index}]");
            chains.push(chain);
        }
        for stream in 0..inputs {
            let source = if inputs == 1 {
                "[0:a]".to_owned()
            } else {
                format!("[0:a:{stream}]")
            };
            let mut chain = format!(
                "{source}aresample=async=1:first_pts=0,apad,atrim=start={start}:end={end},asetpts=PTS-STARTPTS"
            );
            if let Some(speed) = segment.speed {
                for factor in crate::analysis::atempo_chain(speed) {
                    let _ = write!(chain, ",atempo={factor:.6}");
                }
            }
            chain.push_str(&audio_label(index, stream, inputs));
            chains.push(chain);
        }
    }
    let mut labels = String::new();
    for index in 0..plan.segments.len() {
        if options.has_video {
            let _ = write!(labels, "[v{index}]");
        }
        for stream in 0..inputs {
            labels.push_str(&audio_label(index, stream, inputs));
        }
    }
    let count = plan.segments.len();
    let concat_audio: String = match inputs {
        0 => String::new(),
        1 => "[outa]".to_owned(),
        _ => stream_labels("outa", inputs),
    };
    let video_output = if options.has_video { "[outv]" } else { "" };
    let mut script = format!(
        "{};{labels}concat=n={count}:v={}:a={inputs}{video_output}{concat_audio}",
        chains.join(";"),
        u8::from(options.has_video),
    );
    if options.mixes() {
        // normalize=0 keeps each speaker at its recorded level instead of
        // dividing every input by the stream count.
        let _ = write!(
            script,
            ";{concat_audio}amix=inputs={inputs}:normalize=0[outa]"
        );
    }
    script
}

/// Builds a concat-demuxer list for `plan`.
#[must_use]
pub fn concat_list(plan: &RenderPlan, input: &Path) -> String {
    let mut out = String::from("ffconcat version 1.0\n");
    let Some(file) = checked_concat_path(input) else {
        return out;
    };
    for segment in &plan.segments {
        let _ = writeln!(out, "file '{file}'");
        let _ = writeln!(out, "inpoint {}", concat_seconds(segment.start));
        let _ = writeln!(out, "outpoint {}", concat_seconds(segment.end));
        if let Some(speed) = segment.speed {
            let _ = writeln!(out, "# jumpcut speed: {speed:.6}x");
        }
    }
    out
}

fn base_args() -> Vec<OsString> {
    ["-hide_banner", "-loglevel", "error", "-nostdin", "-y"]
        .into_iter()
        .map(OsString::from)
        .collect()
}

/// Concatenates `[prefix{k}]` labels for `k` in `0..count`.
fn stream_labels(prefix: &str, count: usize) -> String {
    let mut labels = String::new();
    for stream in 0..count {
        let _ = write!(labels, "[{prefix}{stream}]");
    }
    labels
}

fn push(args: &mut Vec<OsString>, values: &[&str]) {
    args.extend(values.iter().map(OsString::from));
}

/// Builds the complete ffmpeg argument vector.
///
/// Chapters are never copied from the input (their times would be stale after
/// cutting); use [`ffmpeg_args_with_chapters`] to attach remapped ones.
#[must_use]
pub fn ffmpeg_args(
    plan: &RenderPlan,
    input: &Path,
    output: &Path,
    options: &RenderOptions,
    list_path: Option<&Path>,
) -> Vec<String> {
    ffmpeg_args_with_chapters(plan, input, output, options, list_path, None)
}

/// Builds the ffmpeg argument vector, attaching chapters from an
/// `;FFMETADATA1` file when `chapters` is given.
#[must_use]
pub fn ffmpeg_args_with_chapters(
    plan: &RenderPlan,
    input: &Path,
    output: &Path,
    options: &RenderOptions,
    list_path: Option<&Path>,
    chapters: Option<&Path>,
) -> Vec<String> {
    display_args(native_ffmpeg_args(
        plan, input, output, options, list_path, chapters,
    ))
}

fn display_args(args: Vec<OsString>) -> Vec<String> {
    args.into_iter()
        .map(|arg| {
            arg.into_string()
                .unwrap_or_else(|arg| arg.to_string_lossy().into_owned())
        })
        .collect()
}

fn native_ffmpeg_args(
    plan: &RenderPlan,
    input: &Path,
    output: &Path,
    options: &RenderOptions,
    list_path: Option<&Path>,
    chapters: Option<&Path>,
) -> Vec<OsString> {
    let mut args = base_args();
    match plan.strategy {
        RenderStrategy::FilterScript => {
            push(&mut args, &["-protocol_whitelist", "file", "-i"]);
            args.push(input.as_os_str().to_owned());
            push_chapter_input(&mut args, chapters);
            args.push("-filter_complex".into());
            args.push(filter_script(plan, options).into());
            if options.has_video {
                push(&mut args, &["-map", "[outv]"]);
            }
            for label in audio_output_labels(options) {
                args.push("-map".into());
                args.push(label.into());
            }
            if plan.segments.iter().any(|segment| segment.speed.is_some()) {
                // Retimed video no longer lands on the source frame grid; a
                // coarse muxer timebase would round the new timestamps to the
                // original frame interval and stretch the segment.
                if is_mp4_container(output) {
                    push(&mut args, &["-video_track_timescale", "1000000"]);
                }
                push(&mut args, &["-fps_mode", "passthrough"]);
            }
        }
        RenderStrategy::ConcatDemuxer => {
            push(
                &mut args,
                &[
                    "-protocol_whitelist",
                    "file",
                    "-f",
                    "concat",
                    "-safe",
                    "0",
                    "-i",
                ],
            );
            args.push(list_path.unwrap_or(input).as_os_str().to_owned());
            push_chapter_input(&mut args, chapters);
            if options.has_video {
                push(&mut args, &["-map", "0:V:0"]);
            }
            if options.has_audio {
                // Without an explicit map ffmpeg keeps only its "best" audio
                // stream; a multi-track source must keep every track.
                let audio = if options.audio_outputs() > 1 {
                    "0:a"
                } else {
                    "0:a:0"
                };
                push(&mut args, &["-map", audio]);
            }
        }
    }
    push_chapter_map(&mut args, chapters);
    push_codec_args(&mut args, output, options);
    push_audio_tags(&mut args, options);
    if !options.has_audio {
        args.push("-an".into());
    }
    if !options.has_video {
        args.push("-vn".into());
    }
    if is_mp4_container(output) {
        push(&mut args, &["-movflags", "+faststart"]);
    }
    args.push(output.as_os_str().to_owned());
    args
}

/// Arguments that encode one retained span of a concat-strategy render.
///
/// The `-ss` input seek comes *before* `-i`, so ffmpeg jumps to the nearest
/// keyframe and decodes only from there (with the default `-accurate_seek`,
/// frames before the seek point are discarded, so the cut stays exact). The
/// output `-t` is the exact span duration. Without the seek every segment
/// decoded the file from the start, which made long renders quadratic.
#[must_use]
pub fn segment_args(
    segment: &RenderSegment,
    input: &Path,
    output: &Path,
    options: &RenderOptions,
) -> Vec<String> {
    display_args(native_segment_args(segment, input, output, options))
}

fn native_segment_args(
    segment: &RenderSegment,
    input: &Path,
    output: &Path,
    options: &RenderOptions,
) -> Vec<OsString> {
    let mut args = base_args();
    args.push("-ss".into());
    args.push(concat_seconds(segment.start).into());
    push(&mut args, &["-protocol_whitelist", "file", "-i"]);
    args.push(input.as_os_str().to_owned());
    args.push("-t".into());
    let duration = concat_seconds(segment.end - segment.start);
    args.push(duration.as_str().into());
    if options.has_video {
        push(&mut args, &["-map", "0:V:0"]);
    }
    let inputs = options.audio_inputs();
    let padding = format!("aresample=async=1:first_pts=0,apad=whole_dur={duration}");
    if options.mixes() {
        let mut filters = String::new();
        for stream in 0..inputs {
            let _ = write!(filters, "[0:a:{stream}]{padding}[a{stream}];");
        }
        let sources = stream_labels("a", inputs);
        args.push("-filter_complex".into());
        args.push(format!("{filters}{sources}amix=inputs={inputs}:normalize=0[a]").into());
        push(&mut args, &["-map", "[a]"]);
    } else if inputs == 1 {
        push(&mut args, &["-map", "0:a:0"]);
    } else if inputs > 1 {
        push(&mut args, &["-map", "0:a"]);
    }
    if inputs > 1 && !options.mixes() {
        push(&mut args, &["-af", &padding]);
    }
    push_chapter_map(&mut args, None);
    push_codec_args(&mut args, output, options);
    push_audio_tags(&mut args, options);
    // No `-bf 0`: the seeked spans keep B-frames. Joining them with a stream
    // copy was checked to keep an exact frame count and evenly spaced,
    // monotonic timestamps (`tests/render_accuracy.rs`), so the quality and
    // size cost of disabling B-frames is not needed.
    args.push(output.as_os_str().to_owned());
    args
}

fn push_chapter_input(args: &mut Vec<OsString>, chapters: Option<&Path>) {
    if let Some(path) = chapters {
        push(
            args,
            &["-protocol_whitelist", "file", "-f", "ffmetadata", "-i"],
        );
        args.push(path.as_os_str().to_owned());
    }
}

fn push_chapter_map(args: &mut Vec<OsString>, chapters: Option<&Path>) {
    // ffmpeg copies chapters from the first input by default, with their
    // original (now stale) times; either take the remapped file or none.
    let source = if chapters.is_some() { "1" } else { "-1" };
    push(args, &["-map_chapters", source]);
}

fn push_codec_args(args: &mut Vec<OsString>, output: &Path, options: &RenderOptions) {
    if options.copy {
        if options.has_video {
            push(args, &["-c:v", "copy"]);
        }
        if options.has_audio {
            push(args, &["-c:a", "copy"]);
        }
        push(args, &["-avoid_negative_ts", "make_zero"]);
        return;
    }
    if options.has_video {
        let webm = extension(output).as_deref() == Some("webm");
        let default_encoder = if webm { "libvpx-vp9" } else { "libx264" };
        let encoder = options.encoder.as_deref().unwrap_or(default_encoder);
        push(args, &["-c:v", encoder]);
        if options.encoder.is_none() {
            args.push("-crf".into());
            args.push(options.crf.to_string().into());
            if webm {
                push(args, &["-b:v", "0"]);
            } else {
                push(args, &["-preset", "medium"]);
            }
        }
    }
    if options.has_audio {
        let codec = audio_codec_for_container(output);
        push(args, &["-c:a", codec]);
        // PCM ignores a bitrate request (and ffmpeg warns about it); only
        // lossy codecs use the configured target bitrate.
        if audio_uses_bitrate(codec) {
            args.push("-b:a".into());
            args.push(format!("{}k", options.audio_bitrate_kbps).into());
        }
    }
}

fn push_audio_tags(args: &mut Vec<OsString>, options: &RenderOptions) {
    if options.mixes() {
        return;
    }
    for (stream, tags) in options
        .audio_tags
        .iter()
        .take(options.audio_outputs())
        .enumerate()
    {
        for (key, value) in [("language", &tags.language), ("title", &tags.title)] {
            if let Some(value) = value {
                args.push(format!("-metadata:s:a:{stream}").into());
                args.push(format!("{key}={value}").into());
            }
        }
    }
}

/// Audio encoder implied by the output container.
///
/// A WAV file must carry PCM; AAC in a WAV is unreadable by most decoders.
/// WebM/MKV carry Opus, MP4/MOV/M4A carry AAC, MP3 carries MP3 and FLAC
/// carries FLAC.
#[must_use]
pub fn audio_codec_for_container(path: &Path) -> &'static str {
    match extension(path).as_deref() {
        Some("wav") => "pcm_s16le",
        Some("webm" | "mkv" | "mka") => "libopus",
        Some("mp3") => "libmp3lame",
        Some("flac") => "flac",
        _ => "aac",
    }
}

/// Whether the output container can hold only one audio stream.
///
/// WAV, MP3, FLAC and raw ADTS AAC files carry a single audio stream.
#[must_use]
pub fn is_single_audio_container(path: &Path) -> bool {
    matches!(
        extension(path).as_deref(),
        Some("wav" | "mp3" | "flac" | "aac")
    )
}

fn extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(OsStr::to_str)
        .map(str::to_ascii_lowercase)
}

/// Whether an audio codec accepts `-b:a`.
fn audio_uses_bitrate(codec: &str) -> bool {
    !matches!(codec, "pcm_s16le" | "pcm_s24le" | "pcm_f32le" | "flac")
}

fn is_mp4_container(path: &Path) -> bool {
    matches!(extension(path).as_deref(), Some("mp4" | "m4v" | "mov"))
}

/// Remaps source chapters onto the edited timeline.
///
/// A chapter that starts inside retained media moves to its exact record
/// position. One that starts inside a cut moves to the start of the next
/// retained span; if another chapter already starts there, or nothing is
/// retained after it, it is dropped. Each chapter then ends where the next one
/// starts (the last one at the output duration), so no chapter runs past the
/// edited file.
#[must_use]
pub fn remap_chapters(chapters: &[ChapterInfo], plan: &SegmentPlan) -> Vec<ChapterInfo> {
    let mut sorted: Vec<&ChapterInfo> = chapters.iter().collect();
    sorted.sort_by_key(|chapter| chapter.start);
    let mut mapped: Vec<(Rational, bool, Option<String>)> = Vec::new();
    let positions = plan.record_positions(sorted.iter().map(|chapter| chapter.start));
    for (chapter, position) in sorted.iter().zip(positions) {
        let Some(position) = position else {
            continue;
        };
        if let Some(last) = mapped.last_mut() {
            if last.0 == position.record {
                // Two chapters collapsed onto one point: prefer the one that
                // genuinely starts there over one moved out of a cut.
                if position.exact && !last.1 {
                    *last = (position.record, position.exact, chapter.title.clone());
                }
                continue;
            }
        }
        mapped.push((position.record, position.exact, chapter.title.clone()));
    }
    let end = plan.output_duration();
    let mut result = Vec::with_capacity(mapped.len());
    for (index, (start, _, title)) in mapped.iter().enumerate() {
        let chapter_end = mapped.get(index + 1).map_or(end, |next| next.0);
        if chapter_end > *start {
            result.push(ChapterInfo {
                start: *start,
                end: chapter_end,
                title: title.clone(),
            });
        }
    }
    result
}

/// Formats chapters as an `;FFMETADATA1` document (microsecond time base).
#[must_use]
pub fn ffmetadata_chapters(chapters: &[ChapterInfo]) -> String {
    let mut out = String::from(";FFMETADATA1\n");
    let micros = |value: Rational| (value * Rational::from(1_000_000_i64)).round();
    for chapter in chapters {
        out.push_str("[CHAPTER]\nTIMEBASE=1/1000000\n");
        let _ = writeln!(out, "START={}", micros(chapter.start));
        let _ = writeln!(out, "END={}", micros(chapter.end));
        if let Some(title) = &chapter.title {
            let _ = writeln!(out, "title={}", ffmetadata_escape(title));
        }
    }
    out
}

/// Escapes `=`, `;`, `#`, `\` and newlines as the ffmetadata format requires.
fn ffmetadata_escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(character, '=' | ';' | '#' | '\\' | '\n') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

/// Renders `analysis` from `input` to `output`.
///
/// Non-fatal advice (keyframe imprecision, silent-speed forcing a re-encode,
/// dropped subtitles, mixed audio) is returned in [`RenderOutcome::warnings`]
/// rather than logged here.
///
/// # Errors
///
/// Returns a clear error when the input is missing, ffmpeg/ffprobe are absent,
/// the plan is empty, or ffmpeg exits unsuccessfully.
pub fn render(
    input: &Path,
    output: &Path,
    analysis: &Analysis,
    options: &RenderOptions,
) -> Result<RenderOutcome, RenderError> {
    render_with_progress(input, output, analysis, options, None)
}

/// [`render`] with an optional progress callback.
///
/// The callback is invoked from worker threads as ffmpeg reports encoded
/// output time (`-progress pipe:2`), so it must be `Sync`.
///
/// # Errors
///
/// See [`render`].
pub fn render_with_progress(
    input: &Path,
    output: &Path,
    analysis: &Analysis,
    options: &RenderOptions,
    progress: Option<&(dyn Fn(RenderProgress) + Sync)>,
) -> Result<RenderOutcome, RenderError> {
    if !input.is_file() {
        return Err(RenderError::InputNotFound(input.to_path_buf()));
    }
    let input_path = std::path::absolute(input)?;
    let input = input_path.as_path();
    check_destination(input, output)?;
    let ffmpeg = tool::find_media_tool("ffmpeg").ok_or_else(|| RenderError::ToolMissing {
        tool: "ffmpeg".to_owned(),
    })?;
    let info = probe_file(input)?;
    let (options, mut warnings) = probed_options(options, &info, analysis, output);
    let plan = RenderPlan::from_analysis(analysis, &options)?;
    if options.copy && checked_concat_path(input).is_none() {
        return Err(RenderError::InvalidOptions(
            "source path cannot be represented in an ffconcat file directive".to_owned(),
        ));
    }

    let chapters = remap_chapters(&info.chapters, &analysis.plan);
    if chapters.len() < info.chapters.len() {
        warnings.push(format!(
            "dropped {} chapter(s) that started in removed material",
            info.chapters.len() - chapters.len()
        ));
    }
    let chapter_file = write_chapter_file(&chapters)?;
    let chapter_path = chapter_file.as_ref().map(NamedTempFile::path);
    let total = analysis.output_duration().to_f64().max(f64::MIN_POSITIVE);

    let destination = std::path::absolute(output)?;
    let staged = stage_render_destination(&destination)?;
    let mut list_file = NamedTempFile::new()?;
    // Keeps the encoded spans alive until the join below has read them.
    let mut _segment_dir: Option<tempfile::TempDir> = None;
    let mut args = if plan.strategy == RenderStrategy::ConcatDemuxer && !options.copy {
        // Re-encoded concat: render each span accurately (seeked, in
        // parallel), then join the finished segments with a stream copy.
        let directory = tempfile::tempdir()?;
        // Keep intermediate spans in the same container as the final output so
        // the copy join preserves the right codec (PCM for WAV, AAC for MP4).
        let segment_extension = extension(output).unwrap_or_else(|| "mp4".to_owned());
        let paths: Vec<PathBuf> = (0..plan.segments.len())
            .map(|index| {
                directory
                    .path()
                    .join(format!("segment-{index:05}.{segment_extension}"))
            })
            .collect();
        encode_segments(&ffmpeg, &plan, input, &paths, &options, total, progress)?;
        list_file.write_all(segment_concat_list(&paths).as_bytes())?;
        list_file.flush()?;
        _segment_dir = Some(directory);
        let join_options = RenderOptions {
            copy: true,
            mix_audio: false,
            audio_stream_count: options.audio_outputs(),
            ..options.clone()
        };
        native_ffmpeg_args(
            &plan,
            input,
            &staged,
            &join_options,
            Some(list_file.path()),
            chapter_path,
        )
    } else {
        if plan.strategy == RenderStrategy::ConcatDemuxer {
            list_file.write_all(concat_list(&plan, input).as_bytes())?;
            list_file.flush()?;
        }
        native_ffmpeg_args(
            &plan,
            input,
            &staged,
            &options,
            Some(list_file.path()),
            chapter_path,
        )
    };
    let _filter = stage_large_filter(&mut args)?;
    let single_run = plan.strategy == RenderStrategy::FilterScript || options.copy;
    match progress {
        Some(report) if single_run => {
            let on_time = |seconds: f64| {
                report(RenderProgress {
                    segments_done: 0,
                    segments_total: 1,
                    fraction: (seconds / total).clamp(0.0, 1.0),
                });
            };
            run_ffmpeg(&ffmpeg, &args, Some(&on_time))?;
            report(RenderProgress {
                segments_done: 1,
                segments_total: 1,
                fraction: 1.0,
            });
        }
        _ => run_ffmpeg(&ffmpeg, &args, None)?,
    }
    staged.persist(destination).map_err(|error| error.error)?;
    Ok(RenderOutcome {
        strategy: plan.strategy,
        warnings,
    })
}

fn check_destination(input: &Path, output: &Path) -> Result<(), RenderError> {
    if let Ok(existing) = output.canonicalize() {
        if input.canonicalize()? == existing {
            return Err(RenderError::InvalidOptions(
                "input and output are the same file".to_owned(),
            ));
        }
    }
    Ok(())
}

fn write_chapter_file(chapters: &[ChapterInfo]) -> io::Result<Option<NamedTempFile>> {
    if chapters.is_empty() {
        return Ok(None);
    }
    let mut file = NamedTempFile::new()?;
    file.write_all(ffmetadata_chapters(chapters).as_bytes())?;
    file.flush()?;
    Ok(Some(file))
}

fn stage_render_destination(destination: &Path) -> io::Result<tempfile::TempPath> {
    // Render beside the destination so publishing the completed file is a
    // same-filesystem rename. A failed ffmpeg run leaves any old file intact.
    let suffix = destination
        .extension()
        .map(|ext| {
            let mut suffix = std::ffi::OsString::from(".");
            suffix.push(ext);
            suffix
        })
        .unwrap_or_default();
    tempfile::Builder::new()
        .suffix(&suffix)
        .tempfile_in(destination.parent().unwrap_or_else(|| Path::new(".")))
        .map(NamedTempFile::into_temp_path)
}

fn stage_large_filter(args: &mut [OsString]) -> io::Result<Option<NamedTempFile>> {
    let Some(index) = args.iter().position(|arg| arg == "-filter_complex") else {
        return Ok(None);
    };
    // Windows limits the entire UTF-16 command line to 32,767 characters.
    // FFmpeg's -/ syntax reads the option value from a file.
    if args[index + 1].len() <= 8_192 {
        return Ok(None);
    }
    let mut file = NamedTempFile::new()?;
    file.write_all(args[index + 1].as_encoded_bytes())?;
    file.flush()?;
    args[index] = "-/filter_complex".into();
    file.path().as_os_str().clone_into(&mut args[index + 1]);
    Ok(Some(file))
}

/// Fills in the probed stream layout and collects the resulting warnings.
fn probed_options(
    requested: &RenderOptions,
    info: &crate::ffprobe::MediaInfo,
    analysis: &Analysis,
    output: &Path,
) -> (RenderOptions, Vec<String>) {
    let mut options = requested.clone();
    options.has_video = info.video.is_some();
    options.has_audio = !info.audio.is_empty();
    options.audio_stream_count = info.audio.len().max(1);
    options.audio_tags = info
        .audio
        .iter()
        .map(|stream| AudioTrackTags {
            language: stream.language.clone(),
            title: stream.title.clone(),
        })
        .collect();
    options.mix_audio = false;
    options.frame_rate = info.video.as_ref().and_then(|video| video.frame_rate);
    let mut warnings = Vec::new();
    let has_speedups = analysis
        .plan
        .edits
        .iter()
        .any(|edit| matches!(edit, Edit::SpeedUp { .. }));
    if has_speedups && options.copy {
        warnings.push(
            "--copy cannot apply silent-speed (atempo needs filters); re-encoding instead"
                .to_owned(),
        );
        options.copy = false;
    }
    if info.audio.len() > 1 && is_single_audio_container(output) {
        let extension = extension(output).unwrap_or_default();
        let count = info.audio.len();
        if options.copy {
            options.audio_stream_count = 1;
            warnings.push(format!(
                "a .{extension} file holds one audio stream; --copy kept only the first of {count} (use .m4a, .mkv or .mov to keep them all)"
            ));
        } else {
            options.mix_audio = true;
            warnings.push(format!(
                "a .{extension} file holds one audio stream; mixed {count} audio streams into one (use .m4a, .mkv or .mov to keep them separate)"
            ));
        }
    }
    if info.subtitle_count > 0 {
        warnings.push(format!(
            "dropped {} subtitle stream(s): cue times cannot be retimed yet",
            info.subtitle_count
        ));
    }
    if options.copy {
        warnings.push(
            "--copy keeps the original codecs but cuts are imprecise: ffmpeg can only start on keyframes"
                .to_owned(),
        );
    }
    (options, warnings)
}

/// Encodes every span of a concat-strategy plan with a bounded worker pool.
fn encode_segments(
    ffmpeg: &Path,
    plan: &RenderPlan,
    input: &Path,
    paths: &[PathBuf],
    options: &RenderOptions,
    total: f64,
    progress: Option<&(dyn Fn(RenderProgress) + Sync)>,
) -> Result<(), RenderError> {
    let count = plan.segments.len();
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let failed = Arc::new(AtomicBool::new(false));
    let first_error: Mutex<Option<RenderError>> = Mutex::new(None);
    let encoded: Mutex<Vec<f64>> = Mutex::new(vec![0.0; count]);
    let report = |index: usize, seconds: f64| {
        if let Some(callback) = progress {
            let fraction = {
                let mut encoded = encoded
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                encoded[index] = seconds;
                encoded.iter().sum::<f64>() / total
            };
            callback(RenderProgress {
                segments_done: done.load(Ordering::SeqCst),
                segments_total: count,
                fraction: fraction.clamp(0.0, 1.0),
            });
        }
    };
    std::thread::scope(|scope| {
        for _ in 0..options.workers(count) {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::SeqCst);
                    if index >= count || failed.load(Ordering::SeqCst) {
                        break;
                    }
                    let segment = &plan.segments[index];
                    let span = (segment.end - segment.start).to_f64();
                    let mut args = native_segment_args(segment, input, &paths[index], options);
                    let on_time = |seconds: f64| report(index, seconds.min(span));
                    let on_time = progress.is_some().then_some(&on_time as &dyn Fn(f64));
                    let result = (|| {
                        let _filter = stage_large_filter(&mut args)?;
                        run_ffmpeg_with_cancel(ffmpeg, &args, on_time, Some(&failed))
                    })();
                    if let Err(error) = result {
                        first_error
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .get_or_insert(error);
                        failed.store(true, Ordering::Release);
                        break;
                    }
                    done.fetch_add(1, Ordering::SeqCst);
                    report(index, span);
                }
            });
        }
    });
    first_error
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .map_or(Ok(()), Err)
}

/// Runs ffmpeg, optionally streaming `-progress` output time to `on_time`.
fn run_ffmpeg(
    ffmpeg: &Path,
    args: &[OsString],
    on_time: Option<&dyn Fn(f64)>,
) -> Result<(), RenderError> {
    run_ffmpeg_with_cancel(ffmpeg, args, on_time, None)
}

fn run_ffmpeg_with_cancel(
    ffmpeg: &Path,
    args: &[OsString],
    on_time: Option<&dyn Fn(f64)>,
    stop: Option<&Arc<AtomicBool>>,
) -> Result<(), RenderError> {
    let result = run_ffmpeg_once(ffmpeg, args, on_time, stop.cloned());
    if let Err(RenderError::ProcessFailed { stderr, .. }) = &result {
        if let Some(legacy) = legacy_filter_args(args, stderr) {
            return run_ffmpeg_once(ffmpeg, &legacy, on_time, stop.cloned());
        }
    }
    result
}

fn legacy_filter_args(args: &[OsString], stderr: &str) -> Option<Vec<OsString>> {
    let unsupported = stderr.contains("Unrecognized option '/filter_complex'");
    let index = args.iter().position(|arg| arg == "-/filter_complex")?;
    if !unsupported {
        return None;
    }
    // Old FFmpeg versions implement only the dedicated graph-file flag.
    let mut legacy = args.to_vec();
    legacy[index] = "-filter_complex_script".into();
    Some(legacy)
}

fn run_ffmpeg_once(
    ffmpeg: &Path,
    args: &[OsString],
    on_time: Option<&dyn Fn(f64)>,
    stop: Option<Arc<AtomicBool>>,
) -> Result<(), RenderError> {
    let spawn_error = |source| RenderError::Spawn {
        tool: "ffmpeg".to_owned(),
        source,
    };
    let mut command = Command::new(ffmpeg);
    if on_time.is_some() {
        command.args(["-progress", "pipe:2", "-nostats"]);
    }
    let mut child = command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(spawn_error)?;
    let mut stderr = BufReader::new(child.stderr.take().expect("stderr was piped"));
    let mut deadline = Deadline::watch_until(child, MEDIA_TIMEOUT, stop);
    let mut errors = Vec::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        if (&mut stderr).take(8192).read_until(b'\n', &mut line)? == 0 {
            break;
        }
        let progress = on_time.zip(std::str::from_utf8(&line).ok().and_then(progress_value));
        match progress {
            Some((on_time, ("out_time_us", value))) => {
                if let Ok(micros) = value.parse::<i64>() {
                    #[allow(
                        clippy::cast_precision_loss,
                        reason = "output times are far below 2^53 microseconds"
                    )]
                    on_time(micros.max(0) as f64 / 1_000_000.0);
                }
            }
            Some(_) => {}
            None => {
                let length = line.len().min(DIAGNOSTIC_LIMIT - errors.len());
                errors.extend_from_slice(&line[..length]);
            }
        }
    }
    let status = deadline.wait()?;
    finish(status, &String::from_utf8_lossy(&errors))
}

/// Splits an ffmpeg `-progress` line (`key=value`, key in `[a-z0-9_]`).
fn progress_value(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once('=')?;
    (!key.is_empty()
        && key
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'))
    .then_some((key, value.trim()))
}

fn finish(status: std::process::ExitStatus, stderr: &str) -> Result<(), RenderError> {
    if status.success() {
        Ok(())
    } else {
        Err(RenderError::ProcessFailed {
            tool: "ffmpeg".to_owned(),
            status: status.to_string(),
            stderr: stderr.trim().to_owned(),
        })
    }
}

/// Builds a concat list that joins already-trimmed segment files.
#[must_use]
pub fn segment_concat_list(paths: &[PathBuf]) -> String {
    let mut out = String::from("ffconcat version 1.0\n");
    for path in paths {
        if let Some(path) = checked_concat_path(path) {
            let _ = writeln!(out, "file '{path}'");
        } else {
            return String::from("ffconcat version 1.0\n");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::{
        AnalysisConfig, FrameConfig, Margins, StreamSelection, ThresholdSelection, analyze_file,
        analyze_samples,
    };
    use crate::rational::FrameRate;
    use crate::{DecodeOptions, Rational};
    use std::process::Command;

    fn config(speed: Option<f64>) -> AnalysisConfig {
        AnalysisConfig {
            frame: FrameConfig::default(),
            threshold: ThresholdSelection::Absolute(-35.0),
            hysteresis_db: 0.0,
            min_silence: Rational::new(1, 2).unwrap(),
            min_clip: Rational::new(1, 10).unwrap(),
            margins: Margins {
                before: Rational::ZERO,
                after: Rational::ZERO,
            },
            merge_gap: Rational::ZERO,
            silent_speed: speed,
            frame_rate: Some(FrameRate::new(10, 1).unwrap()),
            overrides: crate::analysis::EditOverrides::default(),
        }
    }

    #[test]
    fn requested_workers_still_obey_the_memory_bound() {
        let options = RenderOptions {
            parallel_segments: usize::MAX,
            ..RenderOptions::default()
        };
        // Fewer segments may use fewer workers; an arbitrarily large
        // explicit worker request still cannot exceed the four-process cap.
        assert_eq!(options.workers(2), 2);
        assert_eq!(options.workers(1_000), 4);
    }

    #[test]
    fn unrepresentable_chapter_boundary_does_not_panic_or_shift_other_chapters() {
        use crate::analysis::TimeSpan;

        let mut analysis = analyze_samples(&samples(), 16_000, &config(None)).unwrap();
        let span = |start, end| TimeSpan { start, end };
        analysis.plan.edits = vec![
            Edit::Cut {
                span: span(Rational::ZERO, Rational::new(1, 3).unwrap()),
            },
            Edit::Keep {
                span: span(Rational::new(1, 3).unwrap(), 4.into()),
            },
        ];
        // Subtracting 1/3 from 1 - 1/(2^127-1) requires a wider
        // denominator, so that cue cannot be represented. The regular
        // chapter at 2 s still maps to 5/3 s and ends at 11/3 s.
        let chapter = |start, title: &str| ChapterInfo {
            start,
            end: 4.into(),
            title: Some(title.to_owned()),
        };
        let too_precise = Rational::new(i128::MAX - 1, i128::MAX).unwrap();
        let chapters = [
            chapter(2.into(), "regular"),
            chapter(too_precise, "unrepresentable"),
        ];
        let result = remap_chapters(&chapters, &analysis.plan);
        assert_eq!(
            result,
            [ChapterInfo {
                start: Rational::new(5, 3).unwrap(),
                end: Rational::new(11, 3).unwrap(),
                title: Some("regular".to_owned()),
            }]
        );
    }

    #[test]
    fn ffmpeg_accepts_the_file_form_of_a_large_filter_graph() {
        let Some(ffmpeg) = crate::tool::find("ffmpeg") else {
            eprintln!("skipping large filter graph test: ffmpeg unavailable");
            return;
        };
        // FFmpeg CLI option-file syntax reads the option from a local file.
        // https://ffmpeg.org/ffmpeg.html#Options
        let graph = format!("[0:a]anull[out]{}", " ".repeat(40_000));
        let mut args = [
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=duration=0.1",
            "-filter_complex",
            &graph,
            "-map",
            "[out]",
            "-f",
            "null",
            "-",
        ]
        .map(OsString::from);
        let script = stage_large_filter(&mut args).unwrap().unwrap();
        assert_eq!(args[6], "-/filter_complex");
        assert_eq!(std::fs::read_to_string(script.path()).unwrap(), graph);
        run_ffmpeg(&ffmpeg, &args, None).unwrap();
    }

    #[test]
    fn legacy_filter_file_flag_is_used_only_for_an_unrecognized_option() {
        let args = ["-/filter_complex", "graph.txt", "out.mp4"].map(OsString::from);
        // FFmpeg before the generic -/ option syntax used the dedicated
        // -filter_complex_script flag. Filter parse and encoder errors do
        // not indicate that the flag is unavailable.
        assert_eq!(
            legacy_filter_args(&args, "Unrecognized option '/filter_complex'.").unwrap(),
            ["-filter_complex_script", "graph.txt", "out.mp4"]
        );
        assert!(legacy_filter_args(&args, "Invalid argument in filter graph").is_none());
    }

    /// 1 s speech, 1 s silence, 1 s speech, 1 s silence at 16 kHz.
    fn samples() -> Vec<f32> {
        let mut values = Vec::with_capacity(64_000);
        for &(count, amplitude) in &[
            (16_000, 0.5_f32),
            (16_000, 0.0),
            (16_000, 0.5),
            (16_000, 0.0),
        ] {
            values.resize(values.len() + count, amplitude);
        }
        values
    }

    fn plan(analysis: &Analysis, options: &RenderOptions) -> RenderPlan {
        RenderPlan::from_analysis(analysis, options).unwrap()
    }

    #[test]
    fn strategy_depends_on_segment_count_copy_and_speed() {
        assert_eq!(
            choose_strategy(2, false, false, 12),
            RenderStrategy::FilterScript
        );
        assert_eq!(
            choose_strategy(13, false, false, 12),
            RenderStrategy::ConcatDemuxer
        );
        assert_eq!(
            choose_strategy(1, true, false, 0),
            RenderStrategy::FilterScript
        );
        assert_eq!(
            choose_strategy(1, false, true, 12),
            RenderStrategy::ConcatDemuxer
        );
    }

    #[test]
    fn filter_script_trims_concats_and_chains_atempo() {
        let analysis = analyze_samples(&samples(), 16_000, &config(Some(4.0))).unwrap();
        let options = RenderOptions::default();
        let script = filter_script(&plan(&analysis, &options), &options);
        assert!(
            script.contains("trim=start=0.000000:end=1.000000,settb=1/1000000,setpts=PTS-STARTPTS")
        );
        assert!(script.contains("atrim=start=1.000000:end=2.000000"));
        assert!(script.contains("atempo=4.000000"));
        assert!(script.contains("settb=1/1000000,setpts=(PTS-STARTPTS)/4.000000"));
        assert!(script.contains("concat=n=4:v=1:a=1[outv][outa]"));
    }

    #[test]
    fn audio_only_and_video_only_graphs_use_the_right_concat_mode() {
        let analysis = analyze_samples(&samples(), 16_000, &config(None)).unwrap();
        let audio_only = RenderOptions {
            has_video: false,
            ..RenderOptions::default()
        };
        assert!(
            filter_script(&plan(&analysis, &audio_only), &audio_only)
                .contains("concat=n=2:v=0:a=1[outa]")
        );
        let video_only = RenderOptions {
            has_audio: false,
            ..RenderOptions::default()
        };
        assert!(
            filter_script(&plan(&analysis, &video_only), &video_only)
                .contains("concat=n=2:v=1:a=0[outv]")
        );
    }

    #[test]
    fn ffmpeg_args_reflect_default_hardware_and_copy_encoders() {
        let analysis = analyze_samples(&samples(), 16_000, &config(None)).unwrap();
        let input = Path::new("/media/in.mp4");
        let output = Path::new("/media/out.mp4");
        let default_options = RenderOptions::default();
        let default_plan = plan(&analysis, &default_options);
        let args = ffmpeg_args(&default_plan, input, output, &default_options, None);
        assert!(args.windows(2).any(|w| w == ["-c:v", "libx264"]));
        assert!(args.windows(2).any(|w| w == ["-crf", "18"]));
        assert!(args.windows(2).any(|w| w == ["-c:a", "aac"]));
        assert!(args.windows(2).any(|w| w == ["-b:a", "192k"]));
        assert!(args.contains(&"-filter_complex".to_owned()));

        let hw = RenderOptions {
            encoder: Some("h264_nvenc".to_owned()),
            ..RenderOptions::default()
        };
        let hw_args = ffmpeg_args(&plan(&analysis, &hw), input, output, &hw, None);
        assert!(hw_args.windows(2).any(|w| w == ["-c:v", "h264_nvenc"]));
        assert!(!hw_args.contains(&"-crf".to_owned()));

        let copy = RenderOptions {
            copy: true,
            ..RenderOptions::default()
        };
        let copy_plan = plan(&analysis, &copy);
        let list = Path::new("/tmp/list.txt");
        let copy_args = ffmpeg_args(&copy_plan, input, output, &copy, Some(list));
        assert!(copy_args.windows(2).any(|w| w == ["-c:v", "copy"]));
        assert!(copy_args.windows(2).any(|w| w == ["-c:a", "copy"]));
        assert!(copy_args.windows(2).any(|w| w == ["-safe", "0"]));
        assert!(copy_args.contains(&list.to_string_lossy().into_owned()));
    }

    #[cfg(unix)]
    #[test]
    fn native_render_arguments_preserve_non_utf8_path_bytes() {
        use std::os::unix::ffi::OsStrExt;

        // Unix argv preserves these bytes even on systems whose default
        // filesystem requires UTF-8. No files are needed to test the arguments.
        let input_bytes = b"/media/tone-\xff.wav";
        let output_bytes = b"/media/cut-\xfe.wav";
        let input = Path::new(OsStr::from_bytes(input_bytes));
        let output = Path::new(OsStr::from_bytes(output_bytes));
        let segment = RenderSegment {
            start: Rational::ZERO,
            end: Rational::ONE,
            speed: None,
        };
        let plan = RenderPlan {
            segments: vec![segment],
            strategy: RenderStrategy::FilterScript,
        };
        let options = RenderOptions {
            has_video: false,
            ..RenderOptions::default()
        };
        for args in [
            native_ffmpeg_args(&plan, input, output, &options, None, None),
            native_segment_args(&segment, input, output, &options),
        ] {
            let input_arg = args.windows(2).find(|pair| pair[0] == "-i").unwrap();
            assert_eq!(input_arg[1].as_bytes(), input_bytes);
            assert_eq!(args.last().unwrap().as_bytes(), output_bytes);
        }
    }

    #[test]
    fn audio_codec_follows_the_output_container() {
        // Container codec support (ffmpeg muxer defaults): WAV carries PCM,
        // MP4/MOV carry AAC, WebM/MKV carry Opus. Writing AAC into a WAV makes
        // ffprobe report `codec aac in WAV`, which decoders cannot read.
        let analysis = analyze_samples(&samples(), 16_000, &config(None)).unwrap();
        let options = RenderOptions::default();
        let plan = plan(&analysis, &options);

        let wav = ffmpeg_args(
            &plan,
            Path::new("/media/in.mp4"),
            Path::new("/media/episode-cut.wav"),
            &options,
            None,
        );
        assert!(wav.windows(2).any(|pair| pair == ["-c:a", "pcm_s16le"]));
        assert!(!wav.iter().any(|arg| arg == "-b:a"));

        for output in ["/media/out.mp4", "/media/out.mov", "/media/out.m4a"] {
            let args = ffmpeg_args(
                &plan,
                Path::new("/media/in.mp4"),
                Path::new(output),
                &options,
                None,
            );
            assert!(
                args.windows(2).any(|pair| pair == ["-c:a", "aac"]),
                "{output}"
            );
            assert!(
                args.windows(2).any(|pair| pair == ["-b:a", "192k"]),
                "{output}"
            );
        }

        let webm = ffmpeg_args(
            &plan,
            Path::new("/media/in.mp4"),
            Path::new("/media/out.webm"),
            &options,
            None,
        );
        assert!(webm.windows(2).any(|pair| pair == ["-c:a", "libopus"]));
    }

    #[test]
    fn concat_list_has_one_in_out_pair_per_segment() {
        let analysis = analyze_samples(&samples(), 16_000, &config(None)).unwrap();
        let list = concat_list(
            &plan(&analysis, &RenderOptions::default()),
            Path::new("/media/in.mp4"),
        );
        assert!(list.starts_with("ffconcat version 1.0\n"));
        assert_eq!(list.matches("file ").count(), 2);
        assert!(list.contains("inpoint 2.000000\noutpoint 3.000000\n"));
    }

    #[test]
    fn segment_concat_list_references_trimmed_files() {
        let list = segment_concat_list(&[
            PathBuf::from("/tmp/segment-00000.mp4"),
            PathBuf::from("/tmp/segment-00001.mp4"),
        ]);
        assert_eq!(
            list,
            "ffconcat version 1.0\nfile '/tmp/segment-00000.mp4'\nfile '/tmp/segment-00001.mp4'\n"
        );
    }

    #[test]
    fn invalid_render_options_are_rejected() {
        assert!(
            RenderOptions {
                crf: 52,
                ..RenderOptions::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            RenderOptions {
                audio_bitrate_kbps: 0,
                ..RenderOptions::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            RenderOptions {
                encoder: Some(String::new()),
                ..RenderOptions::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            RenderOptions {
                has_video: false,
                has_audio: false,
                ..RenderOptions::default()
            }
            .validate()
            .is_err()
        );
        assert!(RenderOptions::default().validate().is_ok());
    }

    #[test]
    fn empty_plan_is_rejected() {
        let analysis = analyze_samples(&vec![0.0_f32; 16_000], 16_000, &config(None)).unwrap();
        assert!(matches!(
            RenderPlan::from_analysis(&analysis, &RenderOptions::default()),
            Err(RenderError::NoKeptSegments)
        ));
    }

    fn generate_media(path: &Path) -> bool {
        if !tool::is_available("ffmpeg") || !tool::is_available("ffprobe") {
            eprintln!("skipping end-to-end render: ffmpeg/ffprobe not installed");
            return false;
        }
        let graph = "[1:a]volume='if(between(t,1,2)+between(t,3,4),0,1)':eval=frame[a]";
        let status = crate::process::test_status(
            Command::new("ffmpeg")
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-nostdin",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc=size=160x120:rate=10:duration=4",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:sample_rate=48000:duration=4",
                    "-filter_complex",
                    graph,
                    "-map",
                    "0:V:0",
                    "-map",
                    "[a]",
                    "-c:v",
                    "libx264",
                    "-g",
                    "10",
                    "-pix_fmt",
                    "yuv420p",
                    "-c:a",
                    "aac",
                    "-shortest",
                ])
                .arg(path),
        )
        .unwrap();
        assert!(status.success(), "ffmpeg could not generate the test video");
        true
    }

    fn duration(path: &Path) -> f64 {
        probe_file(path)
            .unwrap()
            .duration_seconds()
            .expect("output duration was not reported")
    }

    #[test]
    fn end_to_end_filter_render_duration_matches_plan() {
        let directory = tempfile::tempdir().unwrap();
        let input = directory.path().join("source.mp4");
        let output = directory.path().join("filter.mp4");
        if !generate_media(&input) {
            return;
        }
        let analysis = analyze_file(
            &input,
            StreamSelection::Single(0),
            DecodeOptions::default(),
            config(None),
        )
        .unwrap();
        assert_eq!(analysis.plan.kept_segments().len(), 2);
        assert_eq!(analysis.output_duration(), Rational::new(2, 1).unwrap());
        let outcome = render(&input, &output, &analysis, &RenderOptions::default()).unwrap();
        assert_eq!(outcome.strategy, RenderStrategy::FilterScript);
        assert!(
            (duration(&output) - 2.0).abs() <= 0.1,
            "duration {}",
            duration(&output)
        );
    }

    #[test]
    fn end_to_end_wav_render_produces_valid_pcm_wav() {
        if !tool::is_available("ffmpeg") || !tool::is_available("ffprobe") {
            eprintln!("skipping end-to-end WAV render: ffmpeg/ffprobe not installed");
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        // The README example: episode.wav -> episode-cut.wav, with two quiet
        // seconds between three speech spans.
        let input = directory.path().join("episode.wav");
        let output = directory.path().join("episode-cut.wav");
        let graph = "volume='if(between(t,1,2)+between(t,3,4),0,1)':eval=frame";
        let status = crate::process::test_status(
            Command::new("ffmpeg")
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-nostdin",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:sample_rate=16000:duration=4",
                    "-af",
                    graph,
                    "-ac",
                    "1",
                    "-c:a",
                    "pcm_s16le",
                    "-y",
                ])
                .arg(&input),
        )
        .unwrap();
        assert!(status.success(), "ffmpeg could not generate the test WAV");

        let analysis = analyze_file(
            &input,
            StreamSelection::Single(0),
            DecodeOptions::default(),
            config(None),
        )
        .unwrap();
        assert_eq!(analysis.plan.kept_segments().len(), 2);
        render(&input, &output, &analysis, &RenderOptions::default()).unwrap();

        let info = probe_file(&output).unwrap();
        assert_eq!(info.format_name.as_deref(), Some("wav"));
        let audio = &info.audio[0];
        assert_eq!(
            audio.codec, "pcm_s16le",
            "WAV must contain PCM, not {}",
            audio.codec
        );
        assert_eq!(audio.sample_rate, 16_000);
        assert_eq!(audio.channels, 1);
        assert!((duration(&output) - 2.0).abs() <= 0.1);
    }

    #[test]
    fn end_to_end_concat_render_duration_matches_plan() {
        let directory = tempfile::tempdir().unwrap();
        let input = directory.path().join("source.mp4");
        let output = directory.path().join("concat.mp4");
        if !generate_media(&input) {
            return;
        }
        let analysis = analyze_file(
            &input,
            StreamSelection::Single(0),
            DecodeOptions::default(),
            config(None),
        )
        .unwrap();
        let options = RenderOptions {
            max_filter_segments: 0,
            ..RenderOptions::default()
        };
        let outcome = render(&input, &output, &analysis, &options).unwrap();
        assert_eq!(outcome.strategy, RenderStrategy::ConcatDemuxer);
        assert!(
            (duration(&output) - 2.0).abs() <= 0.1,
            "duration {}",
            duration(&output)
        );
    }

    #[test]
    fn end_to_end_silent_speed_uses_atempo_and_shortens_output() {
        let directory = tempfile::tempdir().unwrap();
        let input = directory.path().join("source.mp4");
        let output = directory.path().join("speed.mp4");
        if !generate_media(&input) {
            return;
        }
        let analysis = analyze_file(
            &input,
            StreamSelection::Single(0),
            DecodeOptions::default(),
            config(Some(4.0)),
        )
        .unwrap();
        assert_eq!(analysis.output_duration(), Rational::new(5, 2).unwrap());
        render(&input, &output, &analysis, &RenderOptions::default()).unwrap();
        assert!(
            (duration(&output) - 2.5).abs() <= 0.1,
            "duration {}",
            duration(&output)
        );
    }

    #[test]
    fn end_to_end_copy_keeps_codecs_and_warns() {
        let directory = tempfile::tempdir().unwrap();
        let input = directory.path().join("source.mp4");
        let output = directory.path().join("copy.mp4");
        if !generate_media(&input) {
            return;
        }
        let analysis = analyze_file(
            &input,
            StreamSelection::Single(0),
            DecodeOptions::default(),
            config(None),
        )
        .unwrap();
        let outcome = render(
            &input,
            &output,
            &analysis,
            &RenderOptions {
                copy: true,
                ..RenderOptions::default()
            },
        )
        .unwrap();
        assert_eq!(outcome.strategy, RenderStrategy::ConcatDemuxer);
        assert!(
            outcome
                .warnings
                .iter()
                .any(|warning| warning.contains("keyframe"))
        );
        let info = probe_file(&output).unwrap();
        assert_eq!(info.video.unwrap().codec, "h264");
        assert_eq!(info.audio[0].codec, "aac");
    }

    #[test]
    fn concat_segments_seek_before_input() {
        // Item 4: an input seek (`-ss` before `-i`) makes ffmpeg start decoding
        // at the span instead of at t = 0; `-t` must be the exact span length.
        let rate = FrameRate::NTSC_2997;
        let segment = RenderSegment {
            start: Rational::from_frames(63, rate),
            end: Rational::from_frames(153, rate),
            speed: None,
        };
        let args = segment_args(
            &segment,
            Path::new("/media/in.mp4"),
            Path::new("/tmp/segment-00000.mp4"),
            &RenderOptions::default(),
        );
        let position = |flag: &str| args.iter().position(|arg| arg == flag).unwrap();
        assert!(position("-ss") < position("-i"), "{args:?}");
        assert_eq!(args[position("-ss") + 1], "2.102100");
        // 90 frames * 1001/30000 s = 3.003 s exactly.
        assert_eq!(args[position("-t") + 1], "3.003000");
        assert!(position("-t") > position("-i"), "-t limits the output");
        assert!(!args.iter().any(|arg| arg.contains("trim")));
        assert!(args.windows(2).any(|pair| pair == ["-map_chapters", "-1"]));
    }

    #[test]
    fn multi_stream_graph_trims_and_maps_every_audio_stream() {
        let analysis = analyze_samples(&samples(), 16_000, &config(None)).unwrap();
        let options = RenderOptions {
            audio_stream_count: 2,
            audio_tags: vec![
                AudioTrackTags {
                    language: Some("eng".to_owned()),
                    title: None,
                },
                AudioTrackTags {
                    language: Some("por".to_owned()),
                    title: Some("Guest".to_owned()),
                },
            ],
            ..RenderOptions::default()
        };
        let plan = plan(&analysis, &options);
        let script = filter_script(&plan, &options);
        assert!(script.contains(
            "[0:a:0]aresample=async=1:first_pts=0,apad,atrim=start=0.000000:end=1.000000"
        ));
        assert!(script.contains(
            "[0:a:1]aresample=async=1:first_pts=0,apad,atrim=start=2.000000:end=3.000000"
        ));
        assert!(script.contains("[v0][a0_0][a0_1][v1][a1_0][a1_1]concat=n=2:v=1:a=2"));
        assert!(script.ends_with("[outv][outa0][outa1]"));
        let args = ffmpeg_args(
            &plan,
            Path::new("/media/in.mkv"),
            Path::new("/media/out.mkv"),
            &options,
            None,
        );
        for pair in [
            ["-map", "[outa0]"],
            ["-map", "[outa1]"],
            ["-metadata:s:a:0", "language=eng"],
            ["-metadata:s:a:1", "language=por"],
            ["-metadata:s:a:1", "title=Guest"],
            ["-map_chapters", "-1"],
        ] {
            assert!(args.windows(2).any(|w| w == pair), "{pair:?} in {args:?}");
        }
    }

    #[test]
    fn single_stream_containers_mix_every_audio_stream() {
        let analysis = analyze_samples(&samples(), 16_000, &config(None)).unwrap();
        let options = RenderOptions {
            has_video: false,
            audio_stream_count: 3,
            mix_audio: true,
            ..RenderOptions::default()
        };
        let plan = plan(&analysis, &options);
        let script = filter_script(&plan, &options);
        assert!(script.contains("concat=n=2:v=0:a=3[outa0][outa1][outa2]"));
        assert!(script.ends_with(";[outa0][outa1][outa2]amix=inputs=3:normalize=0[outa]"));
        let segment = segment_args(
            &plan.segments[0],
            Path::new("/media/in.m4a"),
            Path::new("/tmp/s.wav"),
            &options,
        );
        let graph = segment
            .windows(2)
            .find(|pair| pair[0] == "-filter_complex")
            .unwrap();
        for stream in 0..3 {
            // Each input must keep its seek-relative position and pad to
            // the same one-second tone segment before the streams are mixed.
            assert!(graph[1].contains(&format!(
                "[0:a:{stream}]aresample=async=1:first_pts=0,apad=whole_dur=1.000000[a{stream}];"
            )));
        }
        assert!(graph[1].ends_with("[a0][a1][a2]amix=inputs=3:normalize=0[a]"));
        assert!(is_single_audio_container(Path::new("x.WAV")));
        assert!(!is_single_audio_container(Path::new("x.m4a")));
    }

    #[test]
    fn concat_join_maps_every_audio_stream() {
        let analysis = analyze_samples(&samples(), 16_000, &config(None)).unwrap();
        let options = RenderOptions {
            copy: true,
            audio_stream_count: 2,
            ..RenderOptions::default()
        };
        let args = ffmpeg_args_with_chapters(
            &plan(&analysis, &options),
            Path::new("/media/in.mp4"),
            Path::new("/media/out.mp4"),
            &options,
            Some(Path::new("/tmp/list.txt")),
            Some(Path::new("/tmp/chapters.txt")),
        );
        assert!(args.windows(2).any(|w| w == ["-map", "0:V:0"]));
        assert!(args.windows(2).any(|w| w == ["-map", "0:a"]));
        assert!(args.windows(2).any(|w| w == ["-map_chapters", "1"]));
        assert!(
            args.windows(4)
                .any(|w| w == ["-f", "ffmetadata", "-i", "/tmp/chapters.txt"])
        );
    }

    fn chapter(start: (i128, i128), end: (i128, i128), title: &str) -> ChapterInfo {
        ChapterInfo {
            start: Rational::new(start.0, start.1).unwrap(),
            end: Rational::new(end.0, end.1).unwrap(),
            title: Some(title.to_owned()),
        }
    }

    #[test]
    fn chapters_move_through_the_plan() {
        // samples(): keep 0..1 and 2..3, cut 1..2 and 3..4; output is 2 s.
        let analysis = analyze_samples(&samples(), 16_000, &config(None)).unwrap();
        let chapters = [
            chapter((0, 1), (3, 2), "Intro"),
            // Starts inside the 1..2 cut: moves to the next kept point (1 s).
            chapter((3, 2), (5, 2), "Moved"),
            // Source 2.5 s is 0.5 s into the second kept span: 1 + 0.5.
            chapter((5, 2), (7, 2), "Main"),
            // Inside the trailing cut with nothing kept after it: dropped.
            chapter((7, 2), (4, 1), "Outro"),
        ];
        let remapped = remap_chapters(&chapters, &analysis.plan);
        let summary: Vec<(Rational, Rational, &str)> = remapped
            .iter()
            .map(|c| (c.start, c.end, c.title.as_deref().unwrap()))
            .collect();
        let sec = |n, d| Rational::new(n, d).unwrap();
        assert_eq!(
            summary,
            vec![
                (sec(0, 1), sec(1, 1), "Intro"),
                (sec(1, 1), sec(3, 2), "Moved"),
                (sec(3, 2), sec(2, 1), "Main"),
            ]
        );
        let text = ffmetadata_chapters(&remapped);
        assert!(
            text.starts_with(";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000000\nSTART=0\nEND=1000000\n")
        );
        assert!(text.contains("START=1500000\nEND=2000000\ntitle=Main\n"));
        assert_eq!(ffmetadata_escape("a=b;c#d\\e"), "a\\=b\\;c\\#d\\\\e");
    }

    #[test]
    fn progress_lines_are_separated_from_errors() {
        assert_eq!(
            progress_value("out_time_us=1500000"),
            Some(("out_time_us", "1500000"))
        );
        assert_eq!(progress_value("progress=end"), Some(("progress", "end")));
        assert_eq!(progress_value("Option x=y not found."), None);
        assert_eq!(progress_value("[aac @ 0x1] error"), None);
    }
}
