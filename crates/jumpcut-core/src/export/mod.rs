//! Timeline exporters for NLEs and ffmpeg.
//!
//! Every exporter consumes the same [`ExportContext`] built from an
//! [`Analysis`], so all formats describe exactly the same edit decisions.
//! Source and record positions stay as exact [`Rational`] values until the
//! final formatting step; formats that count frames (Premiere, EDL, OTIO)
//! convert through [`Timecode`] with the correct NTSC drop-frame mode.

use std::fmt;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::Serialize;
use thiserror::Error;

use crate::analysis::Analysis;
use crate::ffprobe::StartTimecode;
use crate::rational::{FrameRate, Rational};
use crate::timecode::{Timecode, TimecodeError};

pub mod concat;
pub mod edl;
pub mod fcpxml;
pub mod json;
pub mod otio;
pub mod premiere;
pub mod video;

pub use json::compact_analysis;
pub use video::{Scan, VideoInfo};

/// Errors produced while formatting an edit timeline.
#[derive(Debug, Error)]
pub enum ExportError {
    /// A timeline boundary could not be represented as a timecode.
    #[error(transparent)]
    Timecode(#[from] TimecodeError),
    /// Formatted JSON could not be serialised.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

/// The timeline formats jumpcut can write.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    /// Final Cut Pro X FCPXML 1.10.
    Fcpxml,
    /// Adobe Premiere xmeml v4.
    Premiere,
    /// CMX3600 EDL (with drop-frame support).
    Edl,
    /// `OpenTimelineIO` JSON.
    Otio,
    /// ffmpeg concat demuxer list.
    Concat,
    /// jumpcut's machine-readable JSON timeline.
    Json,
}

impl ExportFormat {
    /// All formats in their canonical CLI order.
    pub const ALL: [Self; 6] = [
        Self::Fcpxml,
        Self::Premiere,
        Self::Edl,
        Self::Otio,
        Self::Concat,
        Self::Json,
    ];

    /// The canonical CLI spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fcpxml => "fcpxml",
            Self::Premiere => "premiere",
            Self::Edl => "edl",
            Self::Otio => "otio",
            Self::Concat => "concat",
            Self::Json => "json",
        }
    }
}

impl fmt::Display for ExportFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ExportFormat {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.trim().to_ascii_lowercase().as_str() {
            "fcpxml" | "fcp" => Ok(Self::Fcpxml),
            "premiere" | "xmeml" => Ok(Self::Premiere),
            "edl" | "cmx3600" => Ok(Self::Edl),
            "otio" => Ok(Self::Otio),
            "concat" => Ok(Self::Concat),
            "json" => Ok(Self::Json),
            other => Err(format!(
                "unknown export format `{other}`; expected one of: {}",
                {
                    Self::ALL
                        .iter()
                        .map(|format| format.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            )),
        }
    }
}

/// One retained clip in the exported timeline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimelineClip {
    /// Zero-based clip index in record order.
    pub index: usize,
    /// In point in the source timeline (exact seconds).
    pub source_start: Rational,
    /// Out point in the source timeline (exact seconds).
    pub source_end: Rational,
    /// In point in the rendered timeline (exact seconds).
    pub record_start: Rational,
    /// Out point in the rendered timeline (exact seconds).
    pub record_end: Rational,
    /// Playback speed multiplier when this clip is sped up.
    pub speed: Option<f64>,
}

impl TimelineClip {
    /// Length of this clip in the rendered timeline.
    #[must_use]
    pub fn record_duration(&self) -> Rational {
        self.record_end - self.record_start
    }

    /// Length of source audio/video consumed by this clip.
    #[must_use]
    pub fn source_duration(&self) -> Rational {
        self.source_end - self.source_start
    }
}

/// Immutable input shared by all exporters.
#[derive(Clone, Debug)]
pub struct ExportContext<'a> {
    /// Media file referenced by the exported timeline.
    pub source: &'a Path,
    /// Analysis whose edit plan is exported.
    pub analysis: &'a Analysis,
    /// Frame rate used for timecode conversion.
    pub frame_rate: FrameRate,
    /// Whether timecodes count in drop-frame mode.
    pub drop_frame: bool,
    /// Source video characteristics used by the NLE exporters.
    pub video: VideoInfo,
    /// Whether the source actually has a video stream (audio-only files do not).
    pub has_video: bool,
    /// Start timecode declared by the source media, if any.
    ///
    /// Camera and broadcast media commonly start at `01:00:00:00`; exporters
    /// add this offset to source positions so NLEs can conform the media.
    pub source_timecode: Option<StartTimecode>,
}

impl<'a> ExportContext<'a> {
    /// Builds a context, defaulting to non-drop timecode on integer rates and
    /// drop-frame timecode on NTSC 29.97 / 59.94 rates.
    #[must_use]
    pub fn new(source: &'a Path, analysis: &'a Analysis) -> Self {
        let frame_rate = analysis.plan.frame_rate.unwrap_or(FrameRate::FPS_30);
        Self {
            source,
            analysis,
            frame_rate,
            drop_frame: frame_rate.drop_frames_per_minute().is_some(),
            video: VideoInfo::DEFAULT,
            has_video: true,
            source_timecode: None,
        }
    }

    /// Builds a context with explicit timecode settings.
    #[must_use]
    pub const fn with_timecode(
        source: &'a Path,
        analysis: &'a Analysis,
        frame_rate: FrameRate,
        drop_frame: bool,
    ) -> Self {
        Self {
            source,
            analysis,
            frame_rate,
            drop_frame,
            video: VideoInfo::DEFAULT,
            has_video: true,
            source_timecode: None,
        }
    }

    /// Attaches the start timecode read by ffprobe.
    #[must_use]
    pub fn with_source_timecode(mut self, timecode: Option<StartTimecode>) -> Self {
        self.source_timecode = timecode;
        self
    }

    /// Source time of the first media sample: the start timecode as exact
    /// seconds, or zero when the media declares none.
    #[must_use]
    pub fn source_offset(&self) -> Rational {
        self.source_timecode
            .as_ref()
            .map_or(Rational::ZERO, StartTimecode::seconds)
    }

    /// Attaches the source video characteristics read by ffprobe.
    #[must_use]
    pub fn with_video(mut self, video: VideoInfo) -> Self {
        self.video = video;
        self
    }

    /// Records whether the source has a video stream.
    ///
    /// Audio-only sources must not be exported as A/V events in CMX3600 EDLs.
    #[must_use]
    pub const fn with_has_video(mut self, has_video: bool) -> Self {
        self.has_video = has_video;
        self
    }

    /// All retained clips with their source and record positions.
    ///
    /// # Panics
    ///
    /// Panics when the edit durations or record positions cannot be
    /// represented as rational numbers.
    #[must_use]
    pub fn clips(&self) -> Vec<TimelineClip> {
        self.checked_clips().expect("clip timing overflow")
    }

    fn checked_clips(&self) -> Option<Vec<TimelineClip>> {
        let mut cursor = Rational::ZERO;
        let mut clips = Vec::new();
        for (index, edit) in self
            .analysis
            .plan
            .edits
            .iter()
            .filter(|edit| edit.is_kept())
            .enumerate()
        {
            let span = edit.span();
            let speed = match edit {
                crate::analysis::Edit::SpeedUp { speed, .. } => Some(*speed),
                _ => None,
            };
            let duration = span.end.checked_sub(span.start)?;
            let played = match speed {
                Some(speed) => duration.checked_div(speed_ratio(speed))?,
                None => duration,
            };
            let end = cursor.checked_add(played)?;
            clips.push(TimelineClip {
                index,
                source_start: span.start,
                source_end: span.end,
                record_start: cursor,
                record_end: end,
                speed,
            });
            cursor = end;
        }
        Some(clips)
    }

    /// Project the exact edit durations onto an NLE record frame grid.
    /// Carry rounding in the cumulative cursor and retain at least one
    /// frame for each nonempty sped-up source span.
    fn nle_clips(&self) -> Result<Vec<TimelineClip>, ExportError> {
        let mut clips = self.checked_clips().ok_or_else(invalid_timeline)?;
        let source_limit = self.nle_end_frames()?;
        let mut cursor = 0_u64;
        for clip in &mut clips {
            let source_start = self.checked_frames(clip.source_start)?.min(source_limit);
            let source_end = self.checked_frames(clip.source_end)?.min(source_limit);
            let source_length = source_end
                .checked_sub(source_start)
                .ok_or_else(invalid_timeline)?;
            clip.source_start = self.frame_time(source_start)?;
            clip.source_end = self.frame_time(source_end)?;
            if source_length == 0 {
                continue;
            }
            let duration = if clip.speed.is_some() {
                self.checked_frames(clip.record_end)?
                    .saturating_sub(cursor)
                    .clamp(1, source_length)
            } else {
                source_length
            };
            clip.record_start = self.frame_time(cursor)?;
            cursor = cursor.checked_add(duration).ok_or_else(invalid_timeline)?;
            clip.record_end = self.frame_time(cursor)?;
        }
        clips.retain(|clip| clip.source_start < clip.source_end);
        for (index, clip) in clips.iter_mut().enumerate() {
            clip.index = index;
        }
        Ok(clips)
    }

    /// File name of the referenced media, or `input` when unavailable.
    #[must_use]
    pub fn source_name(&self) -> String {
        self.source.file_name().map_or_else(
            || "input".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        )
    }

    /// Duration of the rendered timeline.
    #[must_use]
    pub fn output_duration(&self) -> Rational {
        self.analysis.output_duration()
    }

    /// Formats an exact duration as NLE timecode.
    ///
    /// # Errors
    ///
    /// Returns [`ExportError::Timecode`] for a negative or unrepresentable time.
    pub fn timecode(&self, seconds: Rational) -> Result<Timecode, ExportError> {
        Ok(Timecode::from_seconds(
            seconds,
            self.frame_rate,
            self.drop_frame,
        )?)
    }

    /// Formats an exact duration as a frame count at the export frame rate.
    #[must_use]
    pub fn frames(&self, seconds: Rational) -> u64 {
        self.checked_frames(seconds).unwrap_or(0)
    }

    fn checked_frames(&self, seconds: Rational) -> Result<u64, ExportError> {
        let frames = seconds
            .checked_scaled_round(self.frame_rate.as_rational())
            .and_then(|frames| u64::try_from(frames).ok())
            .ok_or_else(invalid_timeline)?;
        Ok(frames)
    }

    fn frame_time(&self, frames: u64) -> Result<Rational, ExportError> {
        Rational::new(i128::from(frames), 1)
            .ok()
            .and_then(|frames| frames.checked_div(self.frame_rate.as_rational()))
            .ok_or_else(invalid_timeline)
    }

    fn nle_end_frames(&self) -> Result<u64, ExportError> {
        self.analysis
            .plan
            .timeline_end
            .checked_mul(self.frame_rate.as_rational())
            .and_then(|count| u64::try_from(count.floor()).ok())
            .ok_or_else(invalid_timeline)
    }

    fn nle_source_offset(&self) -> Result<Rational, ExportError> {
        let Some(tc) = self.source_timecode.as_ref() else {
            return Ok(Rational::ZERO);
        };
        let offset = Rational::new(i128::from(tc.frames), 1)
            .ok()
            .and_then(|count| count.checked_div(tc.frame_rate.as_rational()))
            .ok_or_else(invalid_timeline)?;
        self.frame_time(self.checked_frames(offset)?)
    }

    /// Duration of one frame as rational seconds (`1001/30000s` for 29.97).
    #[must_use]
    pub fn frame_duration(&self) -> Rational {
        Rational::ONE / self.frame_rate.as_rational()
    }
}

fn invalid_timeline() -> ExportError {
    TimecodeError::InvalidComponent("unrepresentable export timeline boundary".to_owned()).into()
}

fn speed_ratio(speed: f64) -> Rational {
    Rational::parse(&format!("{speed}")).unwrap_or(Rational::ONE)
}

/// Formats exact seconds as the `N/Ds` notation required by FCPXML.
#[must_use]
pub fn rational_seconds(seconds: Rational) -> String {
    format!("{}/{}s", seconds.num(), seconds.den())
}

/// Escapes text for use in an XML attribute or element body.
#[must_use]
pub fn xml_escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            '\t' => escaped.push_str("&#x9;"),
            '\n' => escaped.push_str("&#xA;"),
            '\r' => escaped.push_str("&#xD;"),
            '\u{0}'..='\u{1F}' | '\u{FFFE}' | '\u{FFFF}' => escaped.push('\u{FFFD}'),
            _ => escaped.push(character),
        }
    }
    escaped
}

/// Resolves `path` to an absolute path without requiring it to exist.
#[must_use]
pub fn absolute_path(path: &Path) -> PathBuf {
    // Treat POSIX-style rooted paths as absolute on every platform so exported
    // URLs and snapshots stay stable in cross-platform test fixtures.
    if path.is_absolute() || path.to_string_lossy().starts_with('/') {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    }
}

/// Converts a path to a percent-encoded `file://` URL with forward slashes.
#[must_use]
pub fn file_url(path: &Path) -> String {
    let absolute = absolute_path(path);
    #[cfg(windows)]
    let text = absolute.to_string_lossy().replace('\\', "/");
    #[cfg(windows)]
    let text = text.strip_prefix("//?/UNC/").map_or_else(
        || text.strip_prefix("//?/").unwrap_or(&text).to_owned(),
        |rest| format!("//{rest}"),
    );
    let mut url = String::from("file://");
    #[cfg(windows)]
    let bytes = if let Some(authority) = text.strip_prefix("//") {
        authority.as_bytes()
    } else {
        if !text.starts_with('/') {
            url.push('/');
        }
        text.as_bytes()
    };
    #[cfg(unix)]
    let bytes = {
        use std::os::unix::ffi::OsStrExt;
        absolute.as_os_str().as_bytes()
    };
    #[cfg(not(any(unix, windows)))]
    let text = absolute.to_string_lossy();
    #[cfg(not(any(unix, windows)))]
    let bytes = text.as_bytes();
    for &byte in bytes {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => {
                url.push(char::from(byte));
            }
            _ => {
                let _ = write!(url, "%{byte:02X}");
            }
        }
    }
    url
}

/// Escapes a path for a quoted ffmpeg concat-demuxer `file` directive.
#[must_use]
pub fn concat_path(path: &Path) -> String {
    let Some(path) = checked_concat_path(path) else {
        return String::new();
    };
    path
}

pub(crate) fn checked_concat_path(path: &Path) -> Option<String> {
    let absolute = absolute_path(path);
    let path = absolute.to_str()?;
    if path.contains(['\r', '\n', '\0']) {
        return None;
    }
    #[cfg(windows)]
    let path = path.replace('\\', "/");
    Some(path.replace('\'', "'\\''"))
}

/// Formats a duration with the precision ffmpeg's concat demuxer accepts.
#[must_use]
pub fn concat_seconds(seconds: Rational) -> String {
    let (whole, micros) = seconds.rounded_decimal_parts(1_000_000);
    let sign = if seconds.is_negative() { "-" } else { "" };
    format!("{sign}{whole}.{micros:06}")
}

/// Prefix used by generated EDL titles and timeline names.
pub const PRODUCT_NAME: &str = "jumpcut";

/// Dispatches to the exporter for `format`.
///
/// # Errors
///
/// Propagates timecode conversion errors from the selected exporter.
pub fn export(context: &ExportContext<'_>, format: ExportFormat) -> Result<String, ExportError> {
    if context.drop_frame {
        Timecode::new(0, context.frame_rate, true)?;
    }
    match format {
        ExportFormat::Fcpxml => fcpxml::export(context),
        ExportFormat::Premiere => premiere::export(context),
        ExportFormat::Edl => edl::export(context),
        ExportFormat::Otio => otio::export(context),
        ExportFormat::Concat => concat::export(context),
        ExportFormat::Json => json::export(context),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::{
        AnalysisConfig, Dbfs, DetectionThresholds, FrameConfig, Margins, ThresholdSelection,
    };
    use crate::rational::FrameRate;

    #[test]
    fn concat_rounds_large_seconds_without_float_conversion() {
        // 10^33 cannot be scaled by one million inside i128. The exact
        // integer is still representable in ffconcat's text notation.
        let value = Rational::new(10_i128.pow(33) + 1, 1).unwrap();
        assert_eq!(
            concat_seconds(value),
            "1000000000000000000000000000000001.000000"
        );
        // 0.9999995 rounds to one second, including the carry for negatives.
        let half_micro = Rational::new(-1_999_999, 2_000_000).unwrap();
        assert_eq!(concat_seconds(half_micro), "-1.000000");
    }

    #[test]
    fn every_export_rejects_drop_frame_on_pal() {
        // Drop-frame depends on the exact NTSC rate, so 25 fps cannot
        // use it even for formats that never format a SMPTE label.
        // https://ffmpeg.org/doxygen/trunk/timecode_8c_source.html
        let analysis = fixture();
        let context = ExportContext::with_timecode(
            Path::new("/media/fixture.mov"),
            &analysis,
            FrameRate::FPS_25,
            true,
        );
        for format in ExportFormat::ALL {
            assert!(matches!(
                export(&context, format),
                Err(ExportError::Timecode(TimecodeError::InvalidDropFrameRate(
                    _
                )))
            ));
        }
    }

    #[test]
    fn xml_escapes_control_characters_and_preserves_attribute_whitespace() {
        // XML 1.0 §§2.2 and 3.3.3 restrict controls and normalize literal
        // attribute whitespace. Character references preserve tab and LF.
        // https://www.w3.org/TR/xml/
        assert_eq!(xml_escape("é\t\n\u{1}&"), "é&#x9;&#xA;�&amp;");
    }

    #[cfg(unix)]
    #[test]
    fn posix_file_urls_preserve_literal_backslashes_and_path_bytes() {
        use std::os::unix::ffi::OsStrExt;
        // RFC 8089 Appendix E distinguishes Unix paths from DOS separators.
        // URI percent encoding encodes each literal path byte.
        // https://www.rfc-editor.org/rfc/rfc8089.html
        let path = Path::new(std::ffi::OsStr::from_bytes(b"/media/a\\b-\xFF.mov"));
        assert_eq!(file_url(path), "file:///media/a%5Cb-%FF.mov");
        assert_eq!(concat_path(Path::new("/media/a\\b.mov")), "/media/a\\b.mov");
    }

    #[cfg(windows)]
    #[test]
    fn windows_file_urls_preserve_unc_authority_and_drive() {
        // RFC 8089 Appendix E.2 and E.3 map drives and UNC paths to separate
        // file URI components. https://www.rfc-editor.org/rfc/rfc8089.html
        assert_eq!(
            file_url(Path::new(r"\\server\share\été.mov")),
            "file://server/share/%C3%A9t%C3%A9.mov"
        );
        assert_eq!(
            file_url(Path::new(r"\\?\C:\media\a # b.mov")),
            "file:///C:/media/a%20%23%20b.mov"
        );
    }

    /// Deterministic 7-second plan: keep 0..2, 3..5 and 6..7 at 30 fps.
    pub(crate) fn fixture() -> Analysis {
        let hop = Rational::new(1, 10).unwrap();
        let levels = [
            (-6.0_f64, 20_usize),
            (-100.0, 10),
            (-6.0, 20),
            (-100.0, 10),
            (-6.0, 10),
        ];
        let mut frames = Vec::new();
        let mut index = 0_u64;
        for (level, count) in levels {
            for _ in 0..count {
                let start = Rational::new(i128::from(index) * hop.num(), hop.den()).unwrap();
                frames.push(crate::analysis::AudioFrame {
                    index,
                    start,
                    duration: hop,
                    window_duration: hop,
                    rms_dbfs: level,
                    peak_dbfs: level,
                });
                index += 1;
            }
        }
        let config = AnalysisConfig {
            frame: FrameConfig::default(),
            threshold: ThresholdSelection::Absolute(Dbfs(-35.0).0),
            hysteresis_db: 0.0,
            min_silence: Rational::new(1, 2).unwrap(),
            min_clip: Rational::new(1, 10).unwrap(),
            margins: Margins {
                before: Rational::ZERO,
                after: Rational::ZERO,
            },
            merge_gap: Rational::ZERO,
            silent_speed: None,
            frame_rate: Some(FrameRate::FPS_30),
            overrides: crate::analysis::EditOverrides::default(),
        };
        crate::analysis::analyze_frames(&frames, &config, Rational::new(7, 1).unwrap(), 48_000)
            .unwrap()
    }

    fn context<'a>(source: &'a Path, analysis: &'a Analysis) -> ExportContext<'a> {
        ExportContext::with_timecode(source, analysis, FrameRate::FPS_30, false)
    }

    #[test]
    fn fixture_has_expected_clips() {
        let analysis = fixture();
        let context = context(Path::new("/media/input.mp4"), &analysis);
        let clips = context.clips();
        assert_eq!(clips.len(), 3);
        assert_eq!(clips[0].source_start, Rational::ZERO);
        assert_eq!(clips[0].source_end, Rational::new(2, 1).unwrap());
        assert_eq!(clips[1].record_start, Rational::new(2, 1).unwrap());
        assert_eq!(clips[2].record_end, Rational::new(5, 1).unwrap());
        assert_eq!(context.output_duration(), Rational::new(5, 1).unwrap());
    }

    #[test]
    fn formats_exact_seconds_and_urls() {
        assert_eq!(
            rational_seconds(Rational::new(1001, 30_000).unwrap()),
            "1001/30000s"
        );
        assert_eq!(rational_seconds(Rational::new(5, 1).unwrap()), "5/1s");
        assert_eq!(
            file_url(Path::new("/media/my clip.mp4")),
            "file:///media/my%20clip.mp4"
        );
        assert_eq!(
            concat_path(Path::new("/media/a'b.mp4")),
            "/media/a'\\''b.mp4"
        );
    }

    #[test]
    fn parses_export_formats() {
        for format in ExportFormat::ALL {
            assert_eq!(format.as_str().parse::<ExportFormat>().unwrap(), format);
        }
        assert_eq!("FCP".parse::<ExportFormat>().unwrap(), ExportFormat::Fcpxml);
        assert!("nle".parse::<ExportFormat>().is_err());
    }

    #[test]
    fn exports_every_format_without_error() {
        let analysis = fixture();
        let context = context(Path::new("/media/input.mp4"), &analysis);
        for format in ExportFormat::ALL {
            let text = export(&context, format).unwrap();
            assert!(!text.is_empty(), "empty output for {format}");
        }
    }

    #[test]
    fn fixture_thresholds_are_known() {
        assert_eq!(
            fixture().thresholds,
            DetectionThresholds {
                silence_dbfs: -35.0,
                speech_dbfs: -35.0,
                base_dbfs: -35.0,
                adaptive: false,
            }
        );
    }

    #[test]
    fn xml_escaping_covers_all_markup_characters() {
        assert_eq!(
            xml_escape("a&b<c>\"d\"'e'"),
            "a&amp;b&lt;c&gt;&quot;d&quot;&apos;e&apos;"
        );
    }

    fn snapshot(format: ExportFormat) -> String {
        let analysis = fixture();
        let context = context(Path::new("/media/input.mp4"), &analysis);
        export(&context, format).unwrap()
    }

    #[test]
    fn snapshot_fcpxml() {
        insta::assert_snapshot!("fcpxml", snapshot(ExportFormat::Fcpxml));
    }

    #[test]
    fn snapshot_premiere() {
        insta::assert_snapshot!("premiere", snapshot(ExportFormat::Premiere));
    }

    #[test]
    fn snapshot_edl() {
        insta::assert_snapshot!("edl", snapshot(ExportFormat::Edl));
    }

    #[test]
    fn snapshot_otio() {
        insta::assert_snapshot!("otio", snapshot(ExportFormat::Otio));
    }

    #[test]
    fn snapshot_concat() {
        insta::assert_snapshot!("concat", snapshot(ExportFormat::Concat));
    }

    #[test]
    fn snapshot_json() {
        insta::assert_snapshot!("json", snapshot(ExportFormat::Json));
    }

    #[test]
    fn snapshot_preview() {
        let analysis = fixture();
        insta::assert_snapshot!("preview", crate::preview::render_preview(&analysis, 32));
    }
}
