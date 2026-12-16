//! Command-line interface for jumpcut.
//!
//! The binary in `main.rs` only parses arguments and maps errors to an exit
//! code; everything else lives here so tests can parse command lines with
//! [`Cli::try_parse_from`](clap::Parser::try_parse_from) and run them.

#![warn(clippy::pedantic)]
#![deny(unsafe_code)]

use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::Mutex;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use jumpcut_core::{
    AnalysisConfig, Dbfs, DecodeOptions, EditOverrides, ExportContext, ExportFormat, FrameRate,
    RenderOptions, RenderProgress, Seconds, StreamSelection, ThresholdSelection, TimeSpan,
    Timecode, VideoInfo, analyze_file, compact_analysis, export, parse_margins, parse_range,
    probe_file, render_preview_with, render_with_progress,
};

/// Parsed command line.
#[derive(Debug, Parser)]
#[command(
    name = "jumpcut",
    version,
    about = "Remove silences from videos and podcasts, fast",
    long_about = "Single-binary CLI for silence removal, ffmpeg rendering and NLE timeline export.",
    subcommand_precedence_over_arg = true
)]
pub struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    /// Options for the top-level `jumpcut INPUT -o OUTPUT` form.
    #[command(flatten)]
    render: RenderArgs,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Read media metadata with ffprobe.
    Probe {
        /// Input media file.
        input: PathBuf,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Format an elapsed frame count as SMPTE timecode.
    Timecode {
        /// Number of elapsed frames.
        frames: u64,
        /// Frame rate, e.g. 25, 29.97 or 30000/1001.
        #[arg(long, default_value = "29.97")]
        rate: FrameRate,
        /// Use drop-frame counting (exact multiples of 30000/1001).
        #[arg(long)]
        drop_frame: bool,
    },
    /// Analyse audio and preview silence removal without rendering.
    Analyze(Box<AnalyzeArgs>),
    /// Render or export an edit timeline (also available as the top-level form).
    Render(Box<RenderArgs>),
}

/// Analysis knobs shared by the `analyze` and `render` commands.
#[derive(Debug, clap::Args)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent command-line switches"
)]
struct AnalyzeOptions {
    /// Measurement window length (default 30 ms).
    #[arg(long)]
    window: Option<Seconds>,
    /// Distance between frames (default 10 ms).
    #[arg(long)]
    hop: Option<Seconds>,
    /// Absolute silence threshold in dBFS, e.g. -35dB.
    #[arg(
        long,
        value_name = "dB",
        conflicts_with = "auto",
        allow_hyphen_values = true
    )]
    threshold: Option<Dbfs>,
    /// Adapt the threshold from the loudness distribution.
    #[arg(long)]
    auto: bool,
    /// Hysteresis width in dB (default 3).
    #[arg(long, default_value_t = 3.0)]
    hysteresis: f64,
    /// Shortest silence worth removing (default 0.5s).
    #[arg(long, default_value = "0.5s")]
    min_silence: Seconds,
    /// Shortest kept segment (default 0.3s).
    #[arg(long, default_value = "0.3s")]
    min_clip: Seconds,
    /// Margin before and after speech, or `before,after`.
    #[arg(long, default_value = "0.1s", value_name = "SECONDS")]
    margin: String,
    /// Join kept spans separated by a shorter silence.
    #[arg(long, default_value = "0s")]
    merge_gap: Seconds,
    /// Speed up silences by this factor instead of cutting them.
    #[arg(long, value_name = "FACTOR")]
    silent_speed: Option<f64>,
    /// Always keep START-END (seconds or [HH:]MM:SS[.fff]); repeatable.
    #[arg(long, value_name = "RANGE", value_parser = range_arg)]
    keep: Vec<TimeSpan>,
    /// Always cut START-END (seconds or [HH:]MM:SS[.fff]); repeatable.
    #[arg(long, value_name = "RANGE", value_parser = range_arg)]
    cut: Vec<TimeSpan>,
    /// Keep only what would be removed, to review the cuts.
    #[arg(long, conflicts_with = "silent_speed")]
    invert: bool,
    /// Analyse one audio-relative stream index (default: first).
    #[arg(long, conflicts_with = "combine_streams")]
    audio_stream: Option<u32>,
    /// Combine all audio streams by maximum loudness.
    #[arg(long)]
    combine_streams: bool,
    /// Override the frame rate used for exact boundary snapping.
    #[arg(long, value_name = "RATE")]
    fps: Option<FrameRate>,
    /// List every edit in the preview instead of the first 20.
    #[arg(long, short)]
    verbose: bool,
}

/// Arguments for the `analyze` subcommand, boxed to keep [`Command`] small.
#[derive(Debug, clap::Args)]
struct AnalyzeArgs {
    /// Input media file.
    input: PathBuf,
    #[command(flatten)]
    options: AnalyzeOptions,
    /// Emit machine-readable analysis JSON instead of a terminal preview.
    #[arg(long)]
    json: bool,
    /// Emit only the edit summary with --json (no per-frame measurements).
    #[arg(long)]
    compact: bool,
}

/// Arguments for rendering and exporting, also flattened at the top level.
#[derive(Debug, clap::Args)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent command-line switches"
)]
struct RenderArgs {
    /// Input media file (top-level render/export form).
    input: Option<PathBuf>,
    /// Rendered media file, or destination for `--export`.
    #[arg(short, long, value_name = "FILE")]
    output: Option<PathBuf>,
    #[command(flatten)]
    options: AnalyzeOptions,
    /// Write an edit timeline instead of rendering.
    #[arg(long, value_name = "FORMAT")]
    export: Option<ExportFormat>,
    /// Print a terminal summary (segments, removed time, sparkline).
    #[arg(long)]
    preview: bool,
    /// Print the analysis as JSON (same as `jumpcut analyze --json`).
    #[arg(long, conflicts_with_all = ["export", "preview", "output"])]
    json: bool,
    /// With --json, print only the edit summary (no per-frame measurements).
    #[arg(long, requires = "json")]
    compact: bool,
    /// Stream-copy codecs; cuts may snap to the nearest keyframe (warns).
    #[arg(long)]
    copy: bool,
    /// Video encoder passed through to ffmpeg, e.g. `h264_nvenc`.
    #[arg(long, value_name = "ENCODER")]
    hw_encoder: Option<String>,
    /// Force drop-frame timecodes in exported timelines.
    #[arg(long)]
    drop_frame: bool,
}

fn range_arg(text: &str) -> Result<TimeSpan, String> {
    parse_range(text).map_err(|error| error.to_string())
}

/// Whether `error` was caused by writing to a closed stdout pipe, as in
/// `jumpcut analyze x --json | head`. The process should then exit quietly.
#[must_use]
pub fn is_broken_pipe(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<io::Error>()
            .is_some_and(|io| io.kind() == io::ErrorKind::BrokenPipe)
    })
}

/// Runs a parsed command line, writing results to stdout.
///
/// # Errors
///
/// Returns analysis, render, export and I/O errors. Use [`is_broken_pipe`]
/// to recognise a closed stdout.
pub fn run(cli: Cli) -> Result<()> {
    let mut out = io::stdout().lock();
    match cli.command {
        Some(Command::Probe { input, json }) => {
            let info = probe_file(&input)
                .with_context(|| format!("failed to probe {}", input.display()))?;
            if json {
                writeln!(out, "{}", serde_json::to_string_pretty(&info)?)?;
            } else {
                write_probe_report(&mut out, &info)?;
            }
        }
        Some(Command::Timecode {
            frames,
            rate,
            drop_frame,
        }) => {
            let timecode = Timecode::new(frames, rate, drop_frame)?;
            writeln!(out, "{}", timecode.format())?;
        }
        Some(Command::Analyze(args)) => run_analyze(&mut out, *args)?,
        Some(Command::Render(args)) => run_render(&mut out, *args)?,
        None => run_render(&mut out, cli.render)?,
    }
    out.flush()?;
    Ok(())
}

fn settings(options: &AnalyzeOptions) -> Result<(AnalysisConfig, StreamSelection)> {
    let mut frame = jumpcut_core::FrameConfig::default();
    if let Some(window) = options.window {
        frame.window = window;
    }
    if let Some(hop) = options.hop {
        frame.hop = hop;
    }
    let config = AnalysisConfig {
        frame,
        threshold: if options.auto {
            ThresholdSelection::Auto
        } else {
            ThresholdSelection::Absolute(options.threshold.map_or(-35.0, |value| value.0))
        },
        hysteresis_db: options.hysteresis,
        min_silence: options.min_silence.0,
        min_clip: options.min_clip.0,
        margins: parse_margins(&options.margin).context("invalid --margin")?,
        merge_gap: options.merge_gap.0,
        silent_speed: options.silent_speed,
        frame_rate: options.fps,
        overrides: EditOverrides {
            keep: options.keep.clone(),
            cut: options.cut.clone(),
            invert: options.invert,
        },
    };
    config.validate()?;
    let selection = if options.combine_streams {
        StreamSelection::CombineMax
    } else {
        StreamSelection::Single(options.audio_stream.unwrap_or(0))
    };
    Ok((config, selection))
}

fn preview_text(analysis: &jumpcut_core::Analysis, verbose: bool) -> String {
    render_preview_with(
        analysis,
        jumpcut_core::DEFAULT_SPARKLINE_WIDTH,
        (!verbose).then_some(jumpcut_core::DEFAULT_MAX_EDIT_LINES),
    )
}

fn write_json(
    out: &mut impl Write,
    analysis: &jumpcut_core::Analysis,
    compact: bool,
) -> Result<()> {
    let result = if compact {
        serde_json::to_writer_pretty(&mut *out, &compact_analysis(analysis))
    } else {
        serde_json::to_writer_pretty(&mut *out, analysis)
    };
    // Preserve BrokenPipe in the error chain without buffering the entire
    // per-frame JSON document.
    result.map_err(|error| {
        error.io_error_kind().map_or_else(
            || anyhow::anyhow!("{error}"),
            |kind| io::Error::new(kind, error.to_string()).into(),
        )
    })?;
    writeln!(out)?;
    Ok(())
}

fn run_analyze(out: &mut impl Write, args: AnalyzeArgs) -> Result<()> {
    let AnalyzeArgs {
        input,
        options,
        json,
        compact,
    } = args;
    let (config, selection) = settings(&options)?;
    let analysis = analyze_file(&input, selection, DecodeOptions::default(), config)
        .with_context(|| format!("failed to analyse {}", input.display()))?;
    if json {
        write_json(out, &analysis, compact)?;
    } else {
        if compact {
            eprintln!("warning: --compact only affects --json output");
        }
        write!(out, "{}", preview_text(&analysis, options.verbose))?;
    }
    Ok(())
}

fn run_render(out: &mut impl Write, args: RenderArgs) -> Result<()> {
    const OUTPUT_REQUIRED: &str =
        "output file required (-o OUTPUT) when rendering; use --preview to inspect the edits";
    let RenderArgs {
        input,
        output,
        options,
        export: format,
        preview: show_preview,
        json,
        compact,
        copy,
        hw_encoder,
        drop_frame,
    } = args;
    let input = input.context("missing input file; usage: jumpcut INPUT -o OUTPUT")?;
    if !show_preview && !json && format.is_none() {
        output.as_ref().context(OUTPUT_REQUIRED)?;
    }
    let (mut config, selection) = settings(&options)?;

    // Timelines need frame-aligned cuts. Video inputs snap to their own rate;
    // audio-only inputs have none, so snap to the 30 fps export default.
    let media = if format.is_some() {
        let media =
            probe_file(&input).with_context(|| format!("failed to probe {}", input.display()))?;
        if media.video.is_none() && config.frame_rate.is_none() {
            config.frame_rate = Some(FrameRate::FPS_30);
        }
        Some(media)
    } else {
        None
    };

    let analysis = analyze_file(&input, selection, DecodeOptions::default(), config.clone())
        .with_context(|| format!("failed to analyse {}", input.display()))?;

    if json {
        return write_json(out, &analysis, compact);
    }
    if show_preview {
        write!(out, "{}", preview_text(&analysis, options.verbose))?;
    }

    if let (Some(format), Some(media)) = (format, media) {
        let frame_rate = config
            .frame_rate
            .or(analysis.plan.frame_rate)
            .or_else(|| media.video.as_ref().and_then(|video| video.frame_rate))
            .unwrap_or(FrameRate::FPS_30);
        // --drop-frame forces DF; otherwise follow the source timecode's own
        // counting, and fall back to DF for 29.97/59.94.
        let use_drop_frame = drop_frame
            || media.start_timecode.as_ref().map_or_else(
                || frame_rate.drop_frames_per_minute().is_some(),
                |timecode| timecode.drop_frame && frame_rate.drop_frames_per_minute().is_some(),
            );
        let has_video = media.video.is_some();
        let video = media
            .video
            .as_ref()
            .map(VideoInfo::from_stream)
            .unwrap_or_default();
        let context = ExportContext::with_timecode(&input, &analysis, frame_rate, use_drop_frame)
            .with_video(video)
            .with_has_video(has_video)
            .with_source_timecode(media.start_timecode.clone());
        let text = export(&context, format)
            .with_context(|| format!("failed to export {} as {format}", input.display()))?;
        match output {
            Some(path) => {
                write_export(&input, &path, &text)
                    .with_context(|| format!("failed to write {}", path.display()))?;
                writeln!(out, "wrote {format} timeline to {}", path.display())?;
            }
            None => write!(out, "{text}")?,
        }
        return Ok(());
    }

    if show_preview && output.is_none() {
        return Ok(());
    }
    let output = output.context(OUTPUT_REQUIRED)?;
    let render_options = RenderOptions {
        copy,
        encoder: hw_encoder,
        ..RenderOptions::default()
    };
    let meter = ProgressMeter::default();
    let report = |progress: RenderProgress| meter.update(progress);
    let callback: Option<&(dyn Fn(RenderProgress) + Sync)> =
        io::stderr().is_terminal().then_some(&report);
    let result = render_with_progress(&input, &output, &analysis, &render_options, callback);
    meter.finish();
    let outcome = result.with_context(|| format!("failed to render {}", output.display()))?;
    for warning in outcome.warnings {
        eprintln!("warning: {warning}");
    }
    writeln!(
        out,
        "rendered {} -> {} ({} strategy, {:.3} s)",
        input.display(),
        output.display(),
        outcome.strategy,
        analysis.output_duration().to_f64()
    )?;
    Ok(())
}

fn write_export(input: &std::path::Path, path: &std::path::Path, text: &str) -> Result<()> {
    let destination = std::path::absolute(path)?;
    if let Ok(existing) = destination.canonicalize() {
        anyhow::ensure!(
            input.canonicalize()? != existing,
            "input and output are the same file"
        );
    }
    let parent = destination.parent().context("output must be a file")?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged.write_all(text.as_bytes())?;
    staged.persist(&destination)?;
    Ok(())
}

/// One-line render progress on an interactive stderr, redrawn in place.
#[derive(Default)]
struct ProgressMeter {
    /// Last drawn `(segments_done, percent)`, to skip identical redraws.
    last: Mutex<Option<(usize, u32)>>,
}

impl ProgressMeter {
    fn update(&self, progress: RenderProgress) {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "fraction is clamped to 0..=1"
        )]
        let percent = if progress.segments_done >= progress.segments_total {
            100
        } else {
            // Floored, so 100% only shows once everything is encoded (the
            // fraction is a float sum that can stop just short of 1.0).
            ((progress.fraction.clamp(0.0, 1.0) * 100.0).floor() as u32).min(99)
        };
        let Ok(mut last) = self.last.lock() else {
            return;
        };
        if *last == Some((progress.segments_done, percent)) {
            return;
        }
        *last = Some((progress.segments_done, percent));
        let mut err = io::stderr().lock();
        let _ = if progress.segments_total > 1 {
            write!(
                err,
                "\rrendering: segment {}/{} ({percent:3}%)",
                progress.segments_done, progress.segments_total
            )
        } else {
            write!(err, "\rrendering: {percent:3}%")
        };
        let _ = err.flush();
    }

    fn finish(&self) {
        if self.last.lock().is_ok_and(|last| last.is_some()) {
            eprintln!();
        }
    }
}

fn write_probe_report(out: &mut impl Write, info: &jumpcut_core::MediaInfo) -> io::Result<()> {
    writeln!(out, "file:     {}", info.path.display())?;
    writeln!(
        out,
        "duration: {}",
        info.duration_seconds()
            .map_or_else(|| "unknown".to_owned(), |seconds| format!("{seconds:.3} s"))
    )?;
    if let Some(video) = &info.video {
        writeln!(
            out,
            "video:    {} {}x{} @ {}",
            video.codec,
            video.width,
            video.height,
            video
                .frame_rate
                .map_or_else(|| "unknown fps".to_owned(), |rate| format!("{rate} fps"))
        )?;
    }
    if let Some(timecode) = &info.start_timecode {
        writeln!(out, "timecode: {}", timecode.label)?;
    }
    for audio in &info.audio {
        writeln!(
            out,
            "audio:    stream {} {} {} Hz, {} ch",
            audio.index, audio.codec, audio.sample_rate, audio.channels
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_flag_is_parsed_for_json_analysis() {
        let cli = Cli::try_parse_from(["jumpcut", "analyze", "episode.wav", "--json", "--compact"])
            .unwrap();
        match cli.command {
            Some(Command::Analyze(args)) => {
                assert!(args.json);
                assert!(args.compact);
            }
            other => panic!("expected analyze command, got {other:?}"),
        }
    }

    #[test]
    fn top_level_json_matches_the_analyze_form() {
        let cli = Cli::try_parse_from(["jumpcut", "input.mp4", "--auto", "--json"]).unwrap();
        assert!(cli.command.is_none());
        assert!(cli.render.json);
        assert!(cli.render.options.auto);
        // --json prints the analysis, so a render target makes no sense.
        assert!(Cli::try_parse_from(["jumpcut", "in.mp4", "--json", "-o", "out.mp4"]).is_err());
        assert!(Cli::try_parse_from(["jumpcut", "in.mp4", "--compact"]).is_err());
    }

    #[test]
    fn keep_and_cut_ranges_are_repeatable() {
        let cli = Cli::try_parse_from([
            "jumpcut",
            "in.mp4",
            "--keep",
            "1:00-1:30",
            "--keep",
            "5-6",
            "--cut",
            "10s-12s",
            "--invert",
            "--preview",
        ])
        .unwrap();
        let options = &cli.render.options;
        assert_eq!(options.keep.len(), 2);
        assert_eq!(
            options.keep[0].start,
            jumpcut_core::Rational::new(60, 1).unwrap()
        );
        assert_eq!(
            options.keep[0].end,
            jumpcut_core::Rational::new(90, 1).unwrap()
        );
        assert_eq!(options.cut.len(), 1);
        assert!(options.invert);
        assert!(Cli::try_parse_from(["jumpcut", "in.mp4", "--cut", "20-10"]).is_err());
        assert!(
            Cli::try_parse_from(["jumpcut", "in.mp4", "--invert", "--silent-speed", "4"]).is_err()
        );
    }
}
