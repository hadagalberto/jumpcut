//! Reading media metadata from `ffprobe` as JSON.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::process::{METADATA_LIMIT, capture};
use crate::rational::{FrameRate, Rational};
use crate::timecode::Timecode;
use crate::tool;

/// Errors produced while probing a media file.
#[derive(Debug, Error)]
pub enum ProbeError {
    /// The requested input file does not exist.
    #[error("input file not found: `{0}`")]
    InputNotFound(PathBuf),
    /// ffprobe could not be found on `PATH`.
    #[error("{}", tool::missing_message(tool))]
    ToolMissing {
        /// Name of the missing executable.
        tool: String,
    },
    /// ffprobe could not be started.
    #[error("failed to spawn `{tool}`: {source}")]
    Spawn {
        /// Name of the executable.
        tool: String,
        /// Underlying I/O error.
        source: io::Error,
    },
    /// ffprobe exited with a failure status.
    #[error("`{tool}` failed with {status}: {stderr}")]
    CommandFailed {
        /// Name of the executable.
        tool: String,
        /// Exit status as reported by the OS.
        status: String,
        /// Captured standard error.
        stderr: String,
    },
    /// The JSON emitted by ffprobe could not be decoded.
    #[error("could not parse ffprobe output: {0}")]
    Json(#[from] serde_json::Error),
    /// A metadata field had an unexpected value.
    #[error("invalid ffprobe metadata: {0}")]
    InvalidMetadata(String),
}

/// Metadata for one video stream.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct VideoStream {
    /// ffprobe stream index.
    pub index: u32,
    /// Video codec name.
    pub codec: String,
    /// Coded width in pixels.
    pub width: u32,
    /// Coded height in pixels.
    pub height: u32,
    /// Exact frame rate when reported.
    pub frame_rate: Option<FrameRate>,
    /// Stream duration in seconds.
    pub duration: Option<Rational>,
    /// Number of frames, when ffprobe knows it.
    pub nb_frames: Option<u64>,
    /// ffprobe colour-space tag (for example `bt709`).
    pub color_space: Option<String>,
    /// ffprobe colour-primaries tag (for example `bt709`).
    pub color_primaries: Option<String>,
    /// ffprobe colour-transfer tag (for example `bt709`).
    pub color_transfer: Option<String>,
    /// ffprobe field order (`progressive`, `tt`, `bb`, `tb` or `bt`).
    pub field_order: Option<String>,
}

/// Metadata for one audio stream.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct AudioStream {
    /// ffprobe stream index.
    pub index: u32,
    /// Audio codec name.
    pub codec: String,
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Channel count.
    pub channels: u16,
    /// Stream duration in seconds.
    pub duration: Option<Rational>,
    /// ISO 639 language tag, when the container stores one.
    pub language: Option<String>,
    /// Stream title tag (for example a speaker name), when present.
    pub title: Option<String>,
}

/// A start timecode declared by the media (`tmcd` track or `timecode` tag).
///
/// Cameras, field recorders and broadcast files commonly start at
/// `01:00:00:00` instead of zero. NLEs conform EDL/XML source times against
/// this label, so exporters must add it to every source position.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct StartTimecode {
    /// The label exactly as the media declares it, e.g. `01:00:00;00`.
    pub label: String,
    /// Elapsed frames from `00:00:00:00` to the label at [`Self::frame_rate`].
    pub frames: u64,
    /// Frame rate the label counts in (the video rate, or 30 fps without video).
    pub frame_rate: FrameRate,
    /// Whether the label uses drop-frame counting (`;` before the frames).
    pub drop_frame: bool,
}

impl StartTimecode {
    /// Offset of the first media sample from `00:00:00:00`, in exact seconds.
    pub fn seconds(&self) -> Rational {
        Rational::from_frames(i128::from(self.frames), self.frame_rate)
    }
}

/// One embedded chapter.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ChapterInfo {
    /// Chapter start in the source timeline (exact seconds).
    pub start: Rational,
    /// Chapter end in the source timeline (exact seconds).
    pub end: Rational,
    /// Chapter title, when the container stores one.
    pub title: Option<String>,
}

/// Summary of a media file, using exact rational durations and frame rates.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct MediaInfo {
    /// Path that was probed.
    pub path: PathBuf,
    /// Container duration in seconds.
    pub duration: Option<Rational>,
    /// ffprobe container format name.
    pub format_name: Option<String>,
    /// First video stream, if any.
    pub video: Option<VideoStream>,
    /// All audio streams, in ffprobe order.
    pub audio: Vec<AudioStream>,
    /// Number of subtitle streams (which rendering cannot currently preserve).
    pub subtitle_count: usize,
    /// Source start timecode, when the media declares one.
    ///
    /// Camera and broadcast files often start at `01:00:00:00` rather than
    /// zero; exporters add this offset so source timecodes are conformable.
    pub start_timecode: Option<StartTimecode>,
    /// Embedded chapters, in container order.
    pub chapters: Vec<ChapterInfo>,
}

impl MediaInfo {
    /// The first audio stream, if the file contains one.
    pub fn primary_audio_stream(&self) -> Option<&AudioStream> {
        self.audio.first()
    }

    /// Container duration as `f64`, for display only.
    pub fn duration_seconds(&self) -> Option<f64> {
        self.duration.map(Rational::to_f64)
    }

    /// Effective frame rate: the reported rate, or 30 fps as a conservative
    /// fallback for still/image inputs.
    pub fn frame_rate_or_default(&self) -> FrameRate {
        self.video
            .as_ref()
            .and_then(|video| video.frame_rate)
            .unwrap_or(FrameRate::FPS_30)
    }
}

#[derive(Debug, Deserialize)]
struct RawProbe {
    #[serde(default)]
    format: RawFormat,
    #[serde(default)]
    streams: Vec<RawStream>,
    #[serde(default)]
    chapters: Vec<RawChapter>,
}

#[derive(Debug, Default, Deserialize)]
struct RawFormat {
    duration: Option<String>,
    format_name: Option<String>,
    #[serde(default)]
    tags: RawTags,
}

#[derive(Debug, Default, Deserialize)]
struct RawTags {
    timecode: Option<String>,
    title: Option<String>,
    language: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawStream {
    index: u32,
    codec_type: Option<String>,
    codec_name: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    avg_frame_rate: Option<String>,
    r_frame_rate: Option<String>,
    sample_rate: Option<String>,
    channels: Option<u16>,
    duration: Option<String>,
    duration_ts: Option<i64>,
    time_base: Option<String>,
    nb_frames: Option<String>,
    color_space: Option<String>,
    color_primaries: Option<String>,
    color_transfer: Option<String>,
    field_order: Option<String>,
    #[serde(default)]
    disposition: RawDisposition,
    #[serde(default)]
    tags: RawTags,
}

#[derive(Debug, Default, Deserialize)]
struct RawDisposition {
    #[serde(default)]
    attached_pic: u8,
}

#[derive(Debug, Deserialize)]
struct RawChapter {
    start_time: Option<String>,
    end_time: Option<String>,
    #[serde(default)]
    tags: RawTags,
}

fn non_empty(text: Option<&String>) -> Option<String> {
    text.map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn parse_duration(raw: Option<&String>) -> Option<Rational> {
    raw.and_then(|text| Rational::parse(text).ok())
}

fn stream_duration(stream: &RawStream) -> Option<Rational> {
    stream
        .duration_ts
        .zip(parse_duration(stream.time_base.as_ref()))
        .and_then(|(ticks, base)| base.checked_mul(Rational::from(ticks)))
        .filter(|time| !time.is_negative())
        .or_else(|| parse_duration(stream.duration.as_ref()).filter(|time| !time.is_negative()))
}

fn parse_rate(stream: &RawStream) -> Option<FrameRate> {
    [&stream.avg_frame_rate, &stream.r_frame_rate]
        .into_iter()
        .flatten()
        .find_map(|text| FrameRate::parse(text).ok())
}

fn convert(tool_output: RawProbe, path: &Path) -> MediaInfo {
    let RawProbe {
        format,
        streams,
        chapters,
    } = tool_output;
    let mut video = None;
    let mut audio = Vec::new();
    let mut subtitle_count = 0_usize;
    let mut stream_timecodes = Vec::new();
    for stream in streams {
        if let Some(label) = non_empty(stream.tags.timecode.as_ref()) {
            stream_timecodes.push(label);
        }
        match stream.codec_type.as_deref() {
            Some("video") if video.is_none() && stream.disposition.attached_pic == 0 => {
                video = Some(VideoStream {
                    index: stream.index,
                    codec: stream
                        .codec_name
                        .clone()
                        .unwrap_or_else(|| "unknown".to_owned()),
                    width: stream.width.unwrap_or(0),
                    height: stream.height.unwrap_or(0),
                    frame_rate: parse_rate(&stream),
                    duration: stream_duration(&stream),
                    nb_frames: stream.nb_frames.and_then(|text| text.parse().ok()),
                    color_space: stream.color_space,
                    color_primaries: stream.color_primaries,
                    color_transfer: stream.color_transfer,
                    field_order: stream.field_order,
                });
            }
            Some("audio") => {
                audio.push(AudioStream {
                    index: stream.index,
                    codec: stream
                        .codec_name
                        .clone()
                        .unwrap_or_else(|| "unknown".to_owned()),
                    sample_rate: stream
                        .sample_rate
                        .as_deref()
                        .and_then(|text| text.parse().ok())
                        .unwrap_or(0),
                    channels: stream.channels.unwrap_or(0),
                    duration: stream_duration(&stream),
                    language: non_empty(stream.tags.language.as_ref()),
                    title: non_empty(stream.tags.title.as_ref()),
                });
            }
            Some("subtitle") => subtitle_count += 1,
            _ => {}
        }
    }
    // A container-level timecode (QuickTime `tmcd` is usually a data stream,
    // so its tag wins below) is the fallback when no stream declares one.
    let rate = video
        .as_ref()
        .and_then(|video| video.frame_rate)
        .unwrap_or(FrameRate::FPS_30);
    let start_timecode = stream_timecodes
        .into_iter()
        .chain(non_empty(format.tags.timecode.as_ref()))
        .find_map(|label| {
            // SMPTE 12M: a `;` (or `.`) before the frame field marks drop-frame
            // counting. Drop-frame is only defined for NTSC rates; a `;` label on
            // any other rate is read as non-drop rather than rejected.
            let drop_frame = (label.contains(';') || label.contains('.'))
                && rate.drop_frames_per_minute().is_some();
            let normalized = label.replace('.', ";");
            Timecode::parse(&normalized, rate, drop_frame)
                .ok()
                .map(|timecode| StartTimecode {
                    frames: timecode.frames(),
                    frame_rate: rate,
                    drop_frame,
                    label,
                })
        });
    let chapters = chapters
        .into_iter()
        .filter_map(|chapter| {
            Some(ChapterInfo {
                start: parse_duration(chapter.start_time.as_ref())?,
                end: parse_duration(chapter.end_time.as_ref())?,
                title: non_empty(chapter.tags.title.as_ref()),
            })
        })
        .collect();
    let duration = reconcile_duration(format.duration.as_ref(), video.as_ref(), &audio);
    MediaInfo {
        path: path.to_path_buf(),
        duration,
        format_name: format.format_name,
        video,
        audio,
        subtitle_count,
        start_timecode,
        chapters,
    }
}

fn reconcile_duration(
    duration: Option<&String>,
    video: Option<&VideoStream>,
    audio: &[AudioStream],
) -> Option<Rational> {
    let duration = parse_duration(duration).filter(|time| !time.is_negative());
    let stream_end = video
        .and_then(|stream| stream.duration)
        .into_iter()
        .chain(audio.iter().filter_map(|stream| stream.duration))
        .max();
    // ffprobe serializes format duration at microsecond precision. Recover
    // the exact boundary when the longest stream agrees within that unit.
    let one_us = Rational::new(1, 1_000_000).expect("constant fraction");
    match (duration, stream_end) {
        (Some(approx), Some(exact))
            if approx
                .checked_sub(exact)
                .is_some_and(|delta| delta.abs() <= one_us) =>
        {
            Some(exact)
        }
        (duration, stream_end) => duration.or(stream_end),
    }
}

/// Probes `path` with the `ffprobe` executable on `PATH`.
///
/// # Errors
///
/// Returns [`ProbeError::InputNotFound`] before spawning when the file is
/// absent, [`ProbeError::ToolMissing`] when ffprobe is unavailable, a command
/// failure for a corrupt input, or a JSON error for unexpected output.
pub fn probe_file(path: &Path) -> Result<MediaInfo, ProbeError> {
    probe_with_tool(OsStr::new("ffprobe"), path)
}

fn probe_with_tool(tool: &OsStr, path: &Path) -> Result<MediaInfo, ProbeError> {
    let tool_name = tool.to_string_lossy().into_owned();
    if !path.is_file() {
        return Err(ProbeError::InputNotFound(path.to_path_buf()));
    }
    let executable = tool::find_media_tool(&tool_name).ok_or_else(|| ProbeError::ToolMissing {
        tool: tool_name.clone(),
    })?;
    let spawn_error = |source: io::Error| match source.kind() {
        io::ErrorKind::NotFound => ProbeError::ToolMissing {
            tool: tool_name.clone(),
        },
        io::ErrorKind::TimedOut => ProbeError::CommandFailed {
            tool: tool_name.clone(),
            status: "a timeout".to_owned(),
            stderr: source.to_string(),
        },
        _ => ProbeError::Spawn {
            tool: tool_name.clone(),
            source,
        },
    };
    let output = capture(
        Command::new(executable)
            .args([
                "-v",
                "error",
                "-print_format",
                "json",
                "-show_format",
                "-show_streams",
                "-show_chapters",
                "-protocol_whitelist",
                "file",
                "-i",
            ])
            .arg(std::path::absolute(path).map_err(spawn_error)?),
        std::time::Duration::from_secs(30),
        METADATA_LIMIT,
    )
    .map_err(spawn_error)?;
    if !output.status.success() {
        return Err(ProbeError::CommandFailed {
            tool: tool_name,
            status: output.status.to_string(),
            stderr: String::from_utf8_lossy(&output.stderr.bytes)
                .trim()
                .to_owned(),
        });
    }
    if output.stdout.truncated {
        return Err(ProbeError::InvalidMetadata(
            "ffprobe JSON exceeds 8 MiB".to_owned(),
        ));
    }
    let raw: RawProbe = serde_json::from_slice(&output.stdout.bytes)?;
    Ok(convert(raw, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falls_back_to_stream_ticks_only_when_container_duration_is_missing_or_rounded() {
        // FFprobe's stream duration_ts is measured in stream time_base units.
        // https://ffmpeg.org/doxygen/8.1/structAVStream.html
        // The video has 60 NTSC frames (2.002 s). The audio is shorter, so
        // the video defines the stream-based fallback. Prefer a usable
        // container duration if it differs by more than one microsecond.
        for (container_duration, expected) in [
            (None, Rational::new(1001, 500).unwrap()),
            (Some("N/A"), Rational::new(1001, 500).unwrap()),
            (Some("-1"), Rational::new(1001, 500).unwrap()),
            (Some("2.002001"), Rational::new(1001, 500).unwrap()),
            (Some("2.002002"), Rational::new(1_001_001, 500_000).unwrap()),
        ] {
            let raw = serde_json::from_value(serde_json::json!({
                "format": {"duration": container_duration},
                "streams": [
                    {"index": 0, "codec_type": "video", "time_base": "1001/30000",
                     "duration_ts": 60, "duration": "2.002"},
                    {"index": 1, "codec_type": "audio", "time_base": "1/48000",
                     "duration_ts": 96000, "duration": "2"}
                ]
            }))
            .unwrap();
            let info = convert(raw, Path::new("fixture.mp4"));
            assert_eq!(info.duration, Some(expected), "{container_duration:?}");
        }
    }

    #[test]
    fn duration_ticks_preserve_the_last_ntsc_frame() {
        // AVStream.duration is in units of time_base:
        // https://ffmpeg.org/doxygen/8.1/structAVStream.html
        // Two ticks of 1001/30000 s give 1001/15000 s; 0.066733 s
        // from the format field is just below the second frame boundary.
        let input = r#"{
            "format": {"duration":"0.066733"},
            "streams": [{"index":0,"codec_type":"video","avg_frame_rate":"30000/1001",
                         "time_base":"1001/30000","duration_ts":2,"duration":"0.066733"}]
        }"#;
        let info = convert(
            serde_json::from_str(input).unwrap(),
            Path::new("synthetic.mov"),
        );
        let expected = Rational::new(1001, 15_000).unwrap();
        assert_eq!(info.duration, Some(expected));
        assert_eq!(info.video.unwrap().duration, Some(expected));
    }

    #[test]
    fn attached_artwork_is_not_a_timed_video_stream() {
        // The FFmpeg "V" stream specifier excludes attached pictures.
        // https://ffmpeg.org/ffmpeg.html#Stream-specifiers
        let input = r#"{
            "streams":[{"index":0,"codec_type":"video","codec_name":"png",
                         "disposition":{"attached_pic":1}},
                       {"index":1,"codec_type":"audio","codec_name":"mp3",
                         "sample_rate":"48000"}]
        }"#;
        let info = convert(serde_json::from_str(input).unwrap(), Path::new("album.mp3"));
        assert!(info.video.is_none());
        assert_eq!(info.audio[0].index, 1);
    }

    #[test]
    fn invalid_stream_timecode_does_not_hide_valid_container_timecode() {
        let input = r#"{
            "format": {"tags":{"timecode":"01:00:00:00"}},
            "streams":[{"index":0,"codec_type":"video","avg_frame_rate":"25/1",
                         "tags":{"timecode":"00:00:00:99"}}]
        }"#;
        let info = convert(
            serde_json::from_str(input).unwrap(),
            Path::new("camera.mov"),
        );
        // At 25 fps the first frame at hour one is 25 * 3600. Frame 99
        // cannot occur within a second on the same timeline.
        let start = info.start_timecode.unwrap();
        assert_eq!(start.label, "01:00:00:00");
        assert_eq!(start.frames, 90_000);
    }

    const SAMPLE: &str = r#"{
        "format": {
            "filename": "sample.mov",
            "format_name": "mov,mp4,m4a,3gp,3g2,mj2",
            "duration": "10.010000"
        },
        "streams": [
            {
                "index": 0,
                "codec_type": "video",
                "codec_name": "h264",
                "width": 1920,
                "height": 1080,
                "r_frame_rate": "30000/1001",
                "avg_frame_rate": "30000/1001",
                "duration": "10.010000",
                "nb_frames": "300"
            },
            {
                "index": 1,
                "codec_type": "audio",
                "codec_name": "aac",
                "sample_rate": "48000",
                "channels": 2,
                "duration": "10.010000"
            }
        ]
    }"#;

    #[test]
    fn decodes_probe_json_with_exact_values() {
        let raw: RawProbe = serde_json::from_str(SAMPLE).unwrap();
        let info = convert(raw, Path::new("sample.mov"));
        assert_eq!(info.duration, Some(Rational::new(10_010, 1_000).unwrap()));
        assert_eq!(info.format_name.as_deref(), Some("mov,mp4,m4a,3gp,3g2,mj2"));
        let video = info.video.as_ref().unwrap();
        assert_eq!(video.frame_rate, Some(FrameRate::NTSC_2997));
        assert_eq!((video.width, video.height), (1920, 1080));
        assert_eq!(video.nb_frames, Some(300));
        let audio = info.primary_audio_stream().unwrap();
        assert_eq!((audio.sample_rate, audio.channels), (48_000, 2));
        assert_eq!(info.frame_rate_or_default(), FrameRate::NTSC_2997);
    }

    #[test]
    fn parses_stream_timecode_tag() {
        // SMPTE drop-frame at 30000/1001: one hour is 60 * 60 * 30 - 2 * 54
        // = 107892 real frames (two labels are dropped in every minute except
        // each tenth minute, so 54 minutes drop two frames each).
        let raw: RawProbe = serde_json::from_str(
            r#"{"format":{},"streams":[
                {"index":0,"codec_type":"video","codec_name":"h264",
                 "width":1920,"height":1080,
                 "avg_frame_rate":"30000/1001","r_frame_rate":"30000/1001",
                 "tags":{"timecode":"01:00:00;00"}},
                {"index":1,"codec_type":"audio","codec_name":"aac"}
            ]}"#,
        )
        .unwrap();
        let info = convert(raw, Path::new("camera.mov"));
        let timecode = info.start_timecode.expect("timecode tag was parsed");
        assert_eq!(timecode.frames, 107_892);
        assert!(timecode.drop_frame);
        assert_eq!(timecode.label, "01:00:00;00");
        assert_eq!(
            timecode.seconds(),
            Rational::new(107_892 * 1_001, 30_000).unwrap()
        );
    }

    #[test]
    fn parses_format_timecode_and_chapters() {
        let raw: RawProbe = serde_json::from_str(
            r#"{"format":{"duration":"10","tags":{"timecode":"00:00:05:00"}},
                "streams":[{"index":0,"codec_type":"video","codec_name":"h264",
                  "avg_frame_rate":"30","r_frame_rate":"30"}],
                "chapters":[
                  {"start_time":"0.000000","end_time":"3.000000","tags":{"title":"Intro"}},
                  {"start_time":"3.000000","end_time":"10.000000","tags":{"title":"Main"}}
                ]}"#,
        )
        .unwrap();
        let info = convert(raw, Path::new("clip.mp4"));
        // Non-drop 30 fps: 5 s * 30 = 150 frames.
        let timecode = info.start_timecode.unwrap();
        assert_eq!(timecode.frames, 150);
        assert!(!timecode.drop_frame);
        assert_eq!(info.chapters.len(), 2);
        assert_eq!(info.chapters[1].title.as_deref(), Some("Main"));
        assert_eq!(info.chapters[1].start, Rational::new(3, 1).unwrap());
    }

    #[test]
    fn ignores_unusable_frame_rates() {
        let raw: RawProbe = serde_json::from_str(
            r#"{"format":{},"streams":[{"index":0,"codec_type":"video",
                "avg_frame_rate":"0/0","r_frame_rate":"0/0"}]}"#,
        )
        .unwrap();
        let info = convert(raw, Path::new("x"));
        assert_eq!(info.video.as_ref().unwrap().frame_rate, None);
        assert_eq!(info.frame_rate_or_default(), FrameRate::FPS_30);
        assert_eq!(info.duration_seconds(), None);
    }

    #[test]
    fn decodes_video_color_and_field_metadata() {
        let raw: RawProbe = serde_json::from_str(
            r#"{"format":{},"streams":[{"index":0,"codec_type":"video",
                "width":1920,"height":1080,"r_frame_rate":"30000/1001",
                "color_space":"bt709","color_primaries":"bt709",
                "color_transfer":"bt709","field_order":"tt"}]}"#,
        )
        .unwrap();
        let info = convert(raw, Path::new("interlaced.mov"));
        let video = info.video.as_ref().unwrap();
        assert_eq!(video.color_space.as_deref(), Some("bt709"));
        assert_eq!(video.color_primaries.as_deref(), Some("bt709"));
        assert_eq!(video.color_transfer.as_deref(), Some("bt709"));
        assert_eq!(video.field_order.as_deref(), Some("tt"));
    }

    #[test]
    fn absent_video_color_metadata_stays_none() {
        let raw: RawProbe = serde_json::from_str(
            r#"{"format":{},"streams":[{"index":0,"codec_type":"video",
                "width":320,"height":240,"color_space":null,"field_order":null}]}"#,
        )
        .unwrap();
        let video = convert(raw, Path::new("small.mp4")).video.unwrap();
        assert_eq!(video.color_space, None);
        assert_eq!(video.color_primaries, None);
        assert_eq!(video.color_transfer, None);
        assert_eq!(video.field_order, None);
        assert_eq!((video.width, video.height), (320, 240));
    }

    #[test]
    fn reports_missing_ffprobe_clearly() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("input.mp4");
        std::fs::write(&file, b"dummy").unwrap();
        let error = probe_with_tool(OsStr::new("jumpcut-ffprobe-absent-12345"), &file).unwrap_err();
        assert!(matches!(error, ProbeError::ToolMissing { .. }));
        assert!(error.to_string().contains("ffprobe"));
    }

    #[test]
    fn reports_missing_input_before_spawning() {
        let error = probe_with_tool(
            OsStr::new("ffprobe"),
            Path::new("jumpcut-no-such-file-12345.mp4"),
        )
        .unwrap_err();
        assert!(matches!(error, ProbeError::InputNotFound(_)));
    }

    #[test]
    fn probes_a_generated_wav_with_real_ffprobe() {
        if !tool::is_available("ffprobe") || !tool::is_available("ffmpeg") {
            eprintln!("skipping: ffmpeg/ffprobe not installed");
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let wav = directory.path().join("tone.wav");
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
                    "sine=frequency=440:sample_rate=44100:duration=1",
                    "-ac",
                    "1",
                    "-y",
                ])
                .arg(&wav),
        )
        .unwrap();
        assert!(status.success());
        let info = probe_file(&wav).unwrap();
        assert_eq!(info.audio.len(), 1);
        assert_eq!(info.audio[0].sample_rate, 44_100);
        assert_eq!(info.audio[0].channels, 1);
        let duration = info.duration_seconds().unwrap();
        assert!((1.0 - duration).abs() < 0.05, "duration was {duration}");
    }
}
