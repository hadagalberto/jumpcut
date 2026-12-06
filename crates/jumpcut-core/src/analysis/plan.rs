//! Turning silence regions into a frame-accurate edit plan.
//!
//! The planner applies, in order: minimum-silence filtering, per-side margins,
//! short-gap merging, frame snapping, and minimum-clip enforcement. The result
//! is a contiguous list of [`Edit`]s spanning the whole source, so consumers
//! (preview, JSON and later renderers/exporters) share one representation.

use serde::Serialize;

use super::AnalysisConfig;
use super::detect::SilenceRegion;
use super::frame::AudioFrame;
use super::threshold::DetectionThresholds;
use crate::rational::{FrameRate, Rational};

/// Silence kept around each side of speech, in seconds.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct Margins {
    /// Silence retained immediately before following speech.
    pub before: Rational,
    /// Silence retained immediately after preceding speech.
    pub after: Rational,
}

impl Default for Margins {
    fn default() -> Self {
        Self {
            before: Rational::new(1, 10).expect("constant fraction"),
            after: Rational::new(1, 10).expect("constant fraction"),
        }
    }
}

/// Parses `0.1s` (both sides) or `0.08s,0.15s` (before, after) into margins.
///
/// # Errors
///
/// Returns [`AnalysisError::InvalidMargin`](super::AnalysisError::InvalidMargin)
/// when either side is not a non-negative duration.
pub fn parse_margins(text: &str) -> Result<Margins, super::AnalysisError> {
    use super::Seconds;
    use std::str::FromStr;
    let trimmed = text.trim();
    if let Some((left, right)) = trimmed.split_once(',') {
        let before = Seconds::from_str(left)
            .map_err(|_| super::AnalysisError::InvalidMargin(text.to_owned()))?;
        let after = Seconds::from_str(right)
            .map_err(|_| super::AnalysisError::InvalidMargin(text.to_owned()))?;
        Ok(Margins {
            before: before.0,
            after: after.0,
        })
    } else {
        let value = Seconds::from_str(trimmed)
            .map_err(|_| super::AnalysisError::InvalidMargin(text.to_owned()))?;
        Ok(Margins {
            before: value.0,
            after: value.0,
        })
    }
}

/// An exact time interval `[start, end)` in seconds.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct TimeSpan {
    /// Inclusive start time.
    pub start: Rational,
    /// Exclusive end time.
    pub end: Rational,
}

impl TimeSpan {
    /// Length of the span.
    #[must_use]
    pub fn duration(&self) -> Rational {
        self.end - self.start
    }
}

/// One contiguous edit covering part of the source timeline.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Edit {
    /// Play this span at normal speed.
    Keep {
        /// Source time interval retained in the output.
        span: TimeSpan,
    },
    /// Retain this span but play it back faster instead of cutting it.
    SpeedUp {
        /// Source time interval retained in the output.
        span: TimeSpan,
        /// Playback speed multiplier (strictly greater than 1).
        speed: f64,
    },
    /// Remove this span from the output.
    Cut {
        /// Source time interval removed from the output.
        span: TimeSpan,
    },
}

impl Edit {
    /// The source time span covered by this edit.
    #[must_use]
    pub fn span(&self) -> TimeSpan {
        match self {
            Self::Keep { span } | Self::SpeedUp { span, .. } | Self::Cut { span } => *span,
        }
    }

    /// Whether this edit retains source audio in the output.
    #[must_use]
    pub const fn is_kept(&self) -> bool {
        !matches!(self, Self::Cut { .. })
    }
}

/// A complete silence-removal plan over the whole source.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SegmentPlan {
    /// Total source duration in seconds.
    pub source_duration: Rational,
    /// End of the edit list: `source_duration` floored to the frame grid when
    /// a frame rate is known (otherwise equal to it). Any sub-frame remainder
    /// cannot be placed on an NLE timeline and is neither kept nor cut.
    pub timeline_end: Rational,
    /// Frame rate boundaries were snapped to, when one was available.
    pub frame_rate: Option<FrameRate>,
    /// Resolved detection thresholds.
    pub thresholds: DetectionThresholds,
    /// Raw detected silence regions, before margins and cleanup.
    pub silence_regions: Vec<SilenceRegion>,
    /// Contiguous edits covering `[0, timeline_end)`.
    pub edits: Vec<Edit>,
}

impl SegmentPlan {
    /// Spans retained in the output (normal speed or sped up).
    #[must_use]
    pub fn kept_segments(&self) -> Vec<TimeSpan> {
        self.edits
            .iter()
            .filter(|edit| edit.is_kept())
            .map(Edit::span)
            .collect()
    }

    /// Spans cut out of the output.
    #[must_use]
    pub fn cut_segments(&self) -> Vec<TimeSpan> {
        self.edits
            .iter()
            .filter_map(|edit| match edit {
                Edit::Cut { span } => Some(*span),
                _ => None,
            })
            .collect()
    }

    /// Duration of the rendered output after speed-ups are applied.
    #[must_use]
    pub fn output_duration(&self) -> Rational {
        self.edits.iter().fold(Rational::ZERO, |total, edit| {
            let span = edit.span().duration();
            match edit {
                Edit::Cut { .. } => total,
                Edit::Keep { .. } => total + span,
                Edit::SpeedUp { speed, .. } => total + span / speed_ratio(*speed),
            }
        })
    }

    /// Total duration removed by hard cuts.
    #[must_use]
    pub fn removed_duration(&self) -> Rational {
        self.edits
            .iter()
            .filter(|edit| !edit.is_kept())
            .fold(Rational::ZERO, |total, edit| total + edit.span().duration())
    }

    /// Number of edits in the plan.
    #[must_use]
    pub fn edit_count(&self) -> usize {
        self.edits.len()
    }

    /// Maps a source time onto the rendered (record) timeline.
    ///
    /// A time inside a kept or sped-up edit maps to its exact record position.
    /// A time inside a cut maps to the record position where the next retained
    /// edit starts, with `exact == false`. Times at or after the end of the
    /// last retained media return `None`.
    #[must_use]
    pub fn source_to_record(&self, time: Rational) -> Option<RecordPosition> {
        self.record_positions(std::iter::once(time))
            .next()
            .flatten()
    }

    /// Maps source times given in ascending order in one pass over the plan.
    pub(crate) fn record_positions(
        &self,
        times: impl Iterator<Item = Rational>,
    ) -> impl Iterator<Item = Option<RecordPosition>> {
        let mut kept = self.edits.iter().filter(|edit| edit.is_kept()).peekable();
        let mut cursor = Rational::ZERO;
        times.map(move |time| {
            if time.is_negative() {
                return None;
            }
            while let Some(edit) = kept.peek() {
                let span = edit.span();
                let rate = match edit {
                    Edit::SpeedUp { speed, .. } => speed_ratio(*speed),
                    _ => Rational::ONE,
                };
                if time < span.end {
                    let exact = time >= span.start;
                    let record = if exact {
                        cursor.checked_add(time.checked_sub(span.start)?.checked_div(rate)?)?
                    } else {
                        cursor
                    };
                    return Some(RecordPosition { record, exact });
                }
                cursor += span.duration() / rate;
                kept.next();
            }
            None
        })
    }
}

/// Result of [`SegmentPlan::source_to_record`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RecordPosition {
    /// Position in the rendered timeline, in exact seconds.
    pub record: Rational,
    /// `false` when the source time was cut and `record` is the next kept point.
    pub exact: bool,
}

fn speed_ratio(speed: f64) -> Rational {
    Rational::parse(&format!("{speed}")).unwrap_or(Rational::ONE)
}

type Span = (Rational, Rational);

fn normalize_cuts(cuts: Vec<Span>, duration: Rational) -> Vec<Span> {
    let mut sorted = cuts;
    sorted.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut result: Vec<Span> = Vec::with_capacity(sorted.len());
    for (start, end) in sorted {
        let start = start.max(Rational::ZERO).min(duration);
        let end = end.max(Rational::ZERO).min(duration);
        if start >= end {
            continue;
        }
        if let Some(last) = result.last_mut() {
            if start <= last.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        result.push((start, end));
    }
    result
}

/// Removes kept spans shorter than `min_clip` by absorbing them into the
/// neighbouring cut. A single kept span covering the whole source is exempt:
/// an entirely speech file must never be reduced to an empty plan.
fn enforce_min_clip(cuts: Vec<Span>, duration: Rational, min_clip: Rational) -> Option<Vec<Span>> {
    let mut cuts = cuts.into_iter();
    let Some((start, end)) = cuts.next() else {
        return Some(Vec::new());
    };
    let mut current = (
        if start < min_clip {
            Rational::ZERO
        } else {
            start
        },
        end,
    );
    let mut result = Vec::new();
    for (start, end) in cuts {
        if start.checked_sub(current.1)? < min_clip {
            current.1 = end;
        } else {
            result.push(current);
            current = (start, end);
        }
    }
    if duration.checked_sub(current.1)? < min_clip {
        current.1 = duration;
    }
    result.push(current);
    Some(result)
}

fn build_edits(cuts: Vec<(Span, Option<f64>)>, duration: Rational) -> Vec<Edit> {
    let mut edits = Vec::with_capacity(cuts.len() * 2 + 1);
    let mut cursor = Rational::ZERO;
    for ((start, end), silent_speed) in cuts {
        if start > cursor {
            edits.push(Edit::Keep {
                span: TimeSpan {
                    start: cursor,
                    end: start,
                },
            });
        }
        let span = TimeSpan { start, end };
        match silent_speed {
            Some(speed) => edits.push(Edit::SpeedUp { span, speed }),
            None => edits.push(Edit::Cut { span }),
        }
        cursor = end;
    }
    if cursor < duration {
        edits.push(Edit::Keep {
            span: TimeSpan {
                start: cursor,
                end: duration,
            },
        });
    }
    edits
}

/// Builds the complete plan from raw silence regions.
///
/// When a frame rate is known, the edit list ends at the last whole frame of
/// the source ([`SegmentPlan::timeline_end`]): container durations are rarely
/// frame aligned, and an NLE rejects a final clip that ends between frames.
///
/// Manual [`EditOverrides`] are applied after margins: a forced cut removes
/// exactly its range, and a forced keep survives silence detection, gap
/// merging and minimum-clip absorption.
///
/// # Panics
///
/// Panics when an intermediate timing value cannot be represented by a
/// [`Rational`]. Use the fallible analysis entry points for external input.
#[must_use]
pub fn build_plan(
    silences: &[SilenceRegion],
    config: &AnalysisConfig,
    source_duration: Rational,
    thresholds: DetectionThresholds,
) -> SegmentPlan {
    try_build_plan(silences, config, source_duration, thresholds)
        .expect("edit plan timing overflow")
}

pub(super) fn try_build_plan(
    silences: &[SilenceRegion],
    config: &AnalysisConfig,
    source_duration: Rational,
    thresholds: DetectionThresholds,
) -> Option<SegmentPlan> {
    let boundary = |time, rounding| match config.frame_rate {
        Some(rate) => snap_boundary(time, rate, rounding),
        None => Some(time),
    };
    let timeline_end = boundary(source_duration, Rational::floor)?.max(Rational::ZERO);
    let mut cuts: Vec<Span> = Vec::new();
    for region in silences {
        let duration = region.end.checked_sub(region.start)?;
        if duration < config.min_silence {
            continue;
        }
        if config.margins.after >= duration || config.margins.before >= duration {
            continue;
        }
        let start = region.start.checked_add(config.margins.after)?;
        let end = region.end.checked_sub(config.margins.before)?;
        if start < end {
            cuts.push((start, end));
        }
    }

    let manual_ranges = |ranges: &[TimeSpan]| {
        let ranges = ranges
            .iter()
            .map(|span| {
                let start = boundary(span.start.min(timeline_end), Rational::floor)?;
                let end = boundary(span.end.min(timeline_end), Rational::ceil)?;
                Some((start, end))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(normalize_cuts(ranges, timeline_end))
    };
    // Widen forced ranges to whole frames so snapping never trims them.
    let keeps = manual_ranges(&config.overrides.keep)?;
    let mut cuts = subtract_spans(normalize_cuts(cuts, timeline_end), &keeps);
    if let Some(rate) = config.frame_rate {
        for (start, end) in &mut cuts {
            *start = snap_boundary(*start, rate, Rational::round)?;
            *end = snap_boundary(*end, rate, Rational::round)?;
        }
    }
    // The gap between two kept spans is an interior cut. Restore short gaps
    // to join the spans, leaving leading or trailing silence eligible to cut.
    let mut merged = Vec::new();
    for (start, end) in normalize_cuts(cuts, timeline_end) {
        if start.is_zero() || end == timeline_end || end.checked_sub(start)? >= config.merge_gap {
            merged.push((start, end));
        }
    }
    let mut cuts = merged;
    let forced = manual_ranges(&config.overrides.cut)?;
    cuts.extend(forced.iter().copied());
    let cuts = enforce_min_clip(
        normalize_cuts(cuts, timeline_end),
        timeline_end,
        config.min_clip,
    )?;
    // Minimum-clip cleanup may grow cuts across forced keeps.
    let mut cuts = subtract_spans(cuts, &keeps);
    let decisions = if let Some(speed) = config.silent_speed {
        let mut decisions: Vec<_> = subtract_spans(cuts, &forced)
            .into_iter()
            .map(|span| (span, Some(speed)))
            .collect();
        decisions.extend(forced.into_iter().map(|span| (span, None)));
        decisions.sort_unstable_by_key(|(span, _)| span.0);
        decisions
    } else {
        cuts.extend(forced);
        normalize_cuts(cuts, timeline_end)
            .into_iter()
            .map(|span| (span, None))
            .collect()
    };
    let mut edits = build_edits(decisions, timeline_end);
    if config.overrides.invert {
        edits = invert_edits(edits);
    }

    let plan = SegmentPlan {
        source_duration,
        timeline_end,
        frame_rate: config.frame_rate,
        thresholds,
        silence_regions: silences.to_vec(),
        edits,
    };
    validate_durations(&plan)?;
    Some(plan)
}

fn snap_boundary(
    time: Rational,
    rate: FrameRate,
    rounding: fn(Rational) -> i128,
) -> Option<Rational> {
    let rate = rate.as_rational();
    let frames = rounding(time.checked_mul(rate)?);
    Rational::new(frames, 1).ok()?.checked_div(rate)
}

fn validate_durations(plan: &SegmentPlan) -> Option<()> {
    let mut output = Rational::ZERO;
    let mut removed = Rational::ZERO;
    for edit in &plan.edits {
        let span = edit.span();
        let duration = span.end.checked_sub(span.start)?;
        match edit {
            Edit::Cut { .. } => removed = removed.checked_add(duration)?,
            Edit::Keep { .. } => output = output.checked_add(duration)?,
            Edit::SpeedUp { speed, .. } => {
                output = output.checked_add(duration.checked_div(speed_ratio(*speed))?)?;
            }
        }
    }
    Some(())
}

/// Subtracts sorted, disjoint holes from sorted, disjoint spans.
fn subtract_spans(spans: Vec<Span>, holes: &[Span]) -> Vec<Span> {
    let mut result = Vec::with_capacity(spans.len());
    let mut holes = holes.iter().copied().peekable();
    for (mut start, end) in spans {
        while let Some((hole_start, hole_end)) = holes.peek().copied() {
            if hole_start >= end {
                break;
            }
            if start < hole_start {
                result.push((start, hole_start));
            }
            start = start.max(hole_end);
            if hole_end >= end {
                break;
            }
            holes.next();
        }
        if start < end {
            result.push((start, end));
        }
    }
    result
}

/// Swaps kept and cut edits, for reviewing what a plan removes.
fn invert_edits(edits: Vec<Edit>) -> Vec<Edit> {
    edits
        .into_iter()
        .map(|edit| match edit {
            Edit::Keep { span } => Edit::Cut { span },
            Edit::Cut { span } => Edit::Keep { span },
            // Validation rejects `invert` together with silent speed.
            speed @ Edit::SpeedUp { .. } => speed,
        })
        .collect()
}

/// Manual edit ranges and the review inversion (`--keep`, `--cut`, `--invert`).
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct EditOverrides {
    /// Source ranges that are always kept, even when silent.
    pub keep: Vec<TimeSpan>,
    /// Source ranges that are always removed, even when speech is detected.
    pub cut: Vec<TimeSpan>,
    /// Keep only what the plan would otherwise remove.
    pub invert: bool,
}

/// Parses a `START-END` range in seconds (`12.5`, `12.5s`, `500ms`) or clock
/// time (`MM:SS`, `HH:MM:SS`, optionally with `.fff`). `START..END` is also
/// accepted.
///
/// # Errors
///
/// Returns [`AnalysisError::InvalidRange`](super::AnalysisError::InvalidRange)
/// when either bound is malformed or `END` is not after `START`.
pub fn parse_range(text: &str) -> Result<TimeSpan, super::AnalysisError> {
    let invalid = || super::AnalysisError::InvalidRange(text.to_owned());
    let trimmed = text.trim();
    let (left, right) = trimmed
        .split_once("..")
        .or_else(|| trimmed.split_once('-'))
        .ok_or_else(invalid)?;
    let start = parse_bound(left).ok_or_else(invalid)?;
    let end = parse_bound(right).ok_or_else(invalid)?;
    if end <= start {
        return Err(invalid());
    }
    Ok(TimeSpan { start, end })
}

fn parse_bound(text: &str) -> Option<Rational> {
    use std::str::FromStr;
    let text = text.trim();
    if !text.contains(':') {
        return super::Seconds::from_str(text).ok().map(|seconds| seconds.0);
    }
    let parts: Vec<&str> = text.splitn(4, ':').collect();
    if parts.len() > 3 {
        return None;
    }
    let (last, whole) = parts.split_last()?;
    let mut total = Rational::ZERO;
    let sixty = Rational::from(60_i64);
    for (i, part) in whole.iter().enumerate() {
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let value = Rational::parse(part).ok()?;
        if i == 1 && value >= sixty {
            return None;
        }
        total = total.checked_mul(sixty)?.checked_add(value)?;
    }
    if last.is_empty()
        || !last
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.')
    {
        return None;
    }
    let seconds = Rational::parse(last).ok()?;
    if seconds >= sixty {
        return None;
    }
    total.checked_mul(sixty)?.checked_add(seconds)
}

/// Splits a speed-up factor into chained `atempo` factors ffmpeg accepts.
///
/// Jumpcut uses `atempo` factors up to 4. Larger speeds are split
/// into several chained filters whose product is the requested speed, e.g.
/// `16 -> [4.0, 4.0]` and `6 -> [4.0, 1.5]`.
#[must_use]
pub fn atempo_chain(speed: f64) -> Vec<f64> {
    if !speed.is_finite() || speed <= 1.0 {
        return vec![1.0];
    }
    let mut factors = Vec::new();
    let mut remaining = speed;
    while remaining > 4.0 + f64::EPSILON {
        factors.push(4.0);
        remaining /= 4.0;
    }
    if remaining > 1.0 {
        factors.push(remaining);
    }
    if factors.is_empty() {
        factors.push(speed);
    }
    factors
}

const SPARKLINE_RAMP: &[u8] = b" .:-=+*#%@";

/// Renders frame loudness as an ASCII sparkline of the requested width.
///
/// Each character summarises a bucket of frames by its mean *power*,
/// `10 * log10(mean(10^(dB / 10)))`, the level an RMS meter would show over
/// the bucket. Averaging the dB values instead lets near-silent frames
/// dominate: a bucket that is 65% speech at -9 dBFS and 35% digital silence
/// would average to about -48 dBFS and look almost silent.
///
/// Levels from -60 dBFS to -3 dBFS map across the ramp; quieter buckets
/// render as a space and louder ones as `@`.
#[must_use]
pub fn sparkline(frames: &[AudioFrame], width: usize) -> String {
    if width == 0 || frames.is_empty() {
        return String::new();
    }
    let mut output = String::with_capacity(width);
    for bucket in 0..width {
        let from = bucket * frames.len() / width;
        let to = ((bucket + 1) * frames.len() / width)
            .max(from + 1)
            .min(frames.len());
        #[allow(clippy::cast_precision_loss, reason = "bucket lengths are small")]
        let count = (to - from) as f64;
        let mean_power = frames[from..to]
            .iter()
            .map(|frame| 10_f64.powf(frame.rms_dbfs / 10.0))
            .sum::<f64>()
            / count;
        let average = if mean_power > 0.0 {
            10.0 * mean_power.log10()
        } else {
            super::DBFS_FLOOR
        };
        let normalized = ((average + 60.0) / 57.0).clamp(0.0, 1.0);
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "ramp index is bounded by the ramp length"
        )]
        let index = (normalized * (SPARKLINE_RAMP.len() - 1) as f64).round() as usize;
        output.push(char::from(SPARKLINE_RAMP[index]));
    }
    output
}

#[cfg(test)]
#[allow(
    clippy::assert_is_empty,
    clippy::clone_on_copy,
    reason = "test fixtures are intentionally explicit"
)]
mod tests {
    use super::*;
    use crate::analysis::Seconds;
    use crate::analysis::threshold::ThresholdSelection;

    fn config() -> AnalysisConfig {
        AnalysisConfig {
            frame: crate::analysis::frame::FrameConfig {
                window: Seconds(Rational::new(3, 100).unwrap()),
                hop: Seconds(Rational::new(1, 100).unwrap()),
            },
            threshold: ThresholdSelection::Absolute(-35.0),
            hysteresis_db: 0.0,
            min_silence: Rational::ZERO,
            min_clip: Rational::ZERO,
            margins: Margins {
                before: Rational::ZERO,
                after: Rational::ZERO,
            },
            merge_gap: Rational::ZERO,
            silent_speed: None,
            frame_rate: None,
            overrides: crate::analysis::EditOverrides::default(),
        }
    }

    fn region(start: i128, end: i128) -> SilenceRegion {
        SilenceRegion {
            first_frame: 0,
            end_frame: 1,
            start: Rational::new(start, 1).unwrap(),
            end: Rational::new(end, 1).unwrap(),
        }
    }

    fn thresholds() -> DetectionThresholds {
        DetectionThresholds {
            silence_dbfs: -35.0,
            speech_dbfs: -35.0,
            base_dbfs: -35.0,
            adaptive: false,
        }
    }

    #[test]
    fn margins_shrink_cuts_on_each_side() {
        let mut cfg = config();
        cfg.margins = Margins {
            before: Rational::new(1, 10).unwrap(),
            after: Rational::new(2, 10).unwrap(),
        };
        let plan = build_plan(
            &[region(2, 5)],
            &cfg,
            Rational::new(10, 1).unwrap(),
            thresholds(),
        );
        let cuts = plan.cut_segments();
        assert_eq!(cuts.len(), 1);
        // Silence [2, 5) leaves 0.2 s after speech and 0.1 s before speech.
        assert_eq!(cuts[0].start, Rational::new(22, 10).unwrap());
        assert_eq!(cuts[0].end, Rational::new(49, 10).unwrap());
    }

    #[test]
    fn explicit_cut_removes_media_during_retime_and_overlapping_keeps() {
        let mut cfg = config();
        cfg.silent_speed = Some(2.0);
        cfg.overrides.keep = spans(&[(3, 5)]);
        cfg.overrides.cut = spans(&[(4, 6)]);
        // Silence [2, 8) becomes 2x except for the explicit keep [3, 4)
        // and the hard cut [4, 6), which takes precedence in the overlap.
        let plan = build_plan(&[region(2, 8)], &cfg, Rational::from(10), thresholds());
        assert_eq!(plan.cut_segments(), spans(&[(4, 6)]));
        let retimed: Vec<_> = plan
            .edits
            .iter()
            .filter(|edit| matches!(edit, Edit::SpeedUp { .. }))
            .map(Edit::span)
            .collect();
        assert_eq!(retimed, spans(&[(2, 3), (6, 8)]));
        assert_eq!(plan.output_duration(), Rational::new(13, 2).unwrap());
    }

    #[test]
    fn clock_ranges_reject_unrepresentable_and_invalid_fields() {
        // The middle field is within an hour; converting the first field
        // from hours to seconds must fit in the exact representation.
        assert_eq!(
            parse_range("1:59:59-2:00:00").unwrap().duration(),
            Rational::ONE
        );
        for range in [
            "1:60:00-2:01:00".to_owned(),
            "0:1/2-1".to_owned(),
            format!("{}:00:00-1", i128::MAX),
        ] {
            assert!(parse_range(&range).is_err(), "{range}");
        }
    }

    #[test]
    fn min_silence_discards_short_regions() {
        let mut cfg = config();
        cfg.min_silence = Rational::new(3, 2).unwrap();
        let plan = build_plan(
            &[region(1, 2), region(4, 8)],
            &cfg,
            Rational::new(10, 1).unwrap(),
            thresholds(),
        );
        let cuts = plan.cut_segments();
        assert_eq!(cuts.len(), 1);
        assert_eq!(cuts[0].start, Rational::new(4, 1).unwrap());
    }

    #[test]
    fn merge_gap_joins_kept_spans_across_short_interior_cuts() {
        let mut cfg = config();
        let cuts = |cfg: &AnalysisConfig| {
            build_plan(
                &[region(0, 1), region(2, 3), region(4, 5), region(9, 10)],
                cfg,
                Rational::from(10),
                thresholds(),
            )
            .cut_segments()
        };
        // The interior gaps are exactly one second. Endpoint silence does
        // not split kept spans, so it remains cut at either setting.
        cfg.merge_gap = Rational::ONE;
        assert_eq!(cuts(&cfg), spans(&[(0, 1), (2, 3), (4, 5), (9, 10)]));
        cfg.merge_gap = Rational::new(11, 10).unwrap();
        assert_eq!(cuts(&cfg), spans(&[(0, 1), (9, 10)]));
    }

    #[test]
    fn min_clip_absorbs_short_kept_span() {
        let mut cfg = config();
        cfg.min_clip = Rational::new(2, 1).unwrap();
        let plan = build_plan(
            &[region(1, 2), region(3, 4)],
            &cfg,
            Rational::new(10, 1).unwrap(),
            thresholds(),
        );
        let cuts = plan.cut_segments();
        assert_eq!(cuts.len(), 1);
        // The short leading kept span (0..1) is absorbed too.
        assert_eq!(cuts[0].start, Rational::ZERO);
        assert_eq!(cuts[0].end, Rational::new(4, 1).unwrap());
    }

    #[test]
    fn frame_snapping_lands_on_exact_frame_boundaries() {
        let mut cfg = config();
        cfg.frame_rate = Some(FrameRate::NTSC_2997);
        let plan = build_plan(
            &[region(1, 3)],
            &cfg,
            Rational::new(10, 1).unwrap(),
            thresholds(),
        );
        let rate = FrameRate::NTSC_2997;
        for cut in plan.cut_segments() {
            for boundary in [cut.start, cut.end] {
                let frames = boundary.frame_count(rate);
                assert_eq!(boundary, rate.duration_of_frames(frames));
            }
        }
    }

    #[test]
    fn silent_speed_replaces_cuts_and_shortens_output() {
        let mut cfg = config();
        cfg.silent_speed = Some(4.0);
        let plan = build_plan(
            &[region(2, 6)],
            &cfg,
            Rational::new(10, 1).unwrap(),
            thresholds(),
        );
        assert!(plan.cut_segments().is_empty());
        // 10 s source, 4 s silence sped up 4x -> 6 s + 1 s = 7 s.
        assert_eq!(plan.output_duration(), Rational::new(7, 1).unwrap());
        match &plan.edits[1] {
            Edit::SpeedUp { speed, .. } => assert_eq!(*speed, 4.0),
            other => panic!("expected speed-up, got {other:?}"),
        }
    }

    #[test]
    fn atempo_chaining_covers_large_factors() {
        assert_eq!(atempo_chain(4.0), vec![4.0]);
        assert_eq!(atempo_chain(16.0), vec![4.0, 4.0]);
        let chain = atempo_chain(6.0);
        assert_eq!(chain.len(), 2);
        let product: f64 = chain.iter().product();
        assert!((product - 6.0).abs() < 1e-9);
    }

    #[test]
    fn sparkline_maps_quiet_and_loud_frames() {
        let loud = AudioFrame {
            index: 0,
            start: Rational::ZERO,
            duration: Rational::new(1, 100).unwrap(),
            window_duration: Rational::new(3, 100).unwrap(),
            rms_dbfs: -3.0,
            peak_dbfs: -3.0,
        };
        let quiet = AudioFrame {
            rms_dbfs: -100.0,
            peak_dbfs: -100.0,
            ..loud.clone()
        };
        assert_eq!(sparkline(&[quiet; 4], 4), "    ");
        assert_eq!(sparkline(&[loud; 4], 4), "@@@@");
        assert!(sparkline(&[], 4).is_empty());
    }

    #[test]
    fn sparkline_reflects_speech_share() {
        // Improvement item 10: 65% of frames at -9 dBFS and 35% at -120 dBFS.
        // Mean power = 0.65 * 10^(-0.9) + 0.35 * 10^(-12) = 0.08185, i.e.
        // -10.87 dBFS, which maps to (60 - 10.87) / 57 * 9 = 7.76 -> ramp
        // index 8 ('%'). The old arithmetic dB mean (-47.85 dBFS) gave ':'.
        let frame = |rms: f64| AudioFrame {
            index: 0,
            start: Rational::ZERO,
            duration: Rational::new(1, 100).unwrap(),
            window_duration: Rational::new(3, 100).unwrap(),
            rms_dbfs: rms,
            peak_dbfs: rms,
        };
        let mut frames = Vec::new();
        for _ in 0..640 {
            frames.extend(std::iter::repeat_n(frame(-9.0), 13));
            frames.extend(std::iter::repeat_n(frame(-120.0), 7));
        }
        let line = sparkline(&frames, 64);
        assert_eq!(line.len(), 64);
        assert!(!line.contains('.'), "{line}");
        assert!(line.chars().all(|character| character == '%'), "{line}");
    }

    #[test]
    fn parses_both_margin_forms() {
        assert_eq!(
            parse_margins("0.1s").unwrap(),
            Margins {
                before: Rational::new(1, 10).unwrap(),
                after: Rational::new(1, 10).unwrap()
            }
        );
        assert_eq!(
            parse_margins("80ms,150ms").unwrap(),
            Margins {
                before: Rational::new(8, 100).unwrap(),
                after: Rational::new(15, 100).unwrap()
            }
        );
        assert!(parse_margins("abc").is_err());
    }

    #[test]
    fn final_edit_ends_on_the_frame_grid() {
        // Improvement item 3: a 10 s container at 29.97 fps holds
        // 10 * 30000/1001 = 299.7 frames. The plan ends at the last whole
        // frame, 299 * 1001/30000 s, never past the media.
        let mut cfg = config();
        cfg.frame_rate = Some(FrameRate::NTSC_2997);
        let plan = build_plan(
            &[region(3, 5)],
            &cfg,
            Rational::new(10, 1).unwrap(),
            thresholds(),
        );
        let end = Rational::new(299 * 1001, 30_000).unwrap();
        assert_eq!(plan.timeline_end, end);
        assert_eq!(plan.source_duration, Rational::new(10, 1).unwrap());
        assert_eq!(plan.edits.last().unwrap().span().end, end);
        assert_eq!(plan.kept_segments().last().unwrap().end, end);

        // Without a frame rate nothing is floored.
        let plan = build_plan(
            &[region(3, 5)],
            &config(),
            Rational::new(10, 1).unwrap(),
            thresholds(),
        );
        assert_eq!(plan.timeline_end, Rational::new(10, 1).unwrap());
    }

    /// Hand-built 10 s loudness fixture at a 0.1 s hop: speech (-6 dBFS) at
    /// 0-2 s, 5-8 s and 9-10 s; digital silence (-100 dBFS) at 2-5 s and 8-9 s.
    fn overrides_fixture(overrides: EditOverrides, min_clip: Rational) -> SegmentPlan {
        let hop = Rational::new(1, 10).unwrap();
        let mut frames = Vec::new();
        for (level, count) in [
            (-6.0, 20),
            (-100.0, 30),
            (-6.0, 30),
            (-100.0, 10),
            (-6.0, 10),
        ] {
            for _ in 0..count {
                let index = frames.len() as u64;
                frames.push(AudioFrame {
                    index,
                    start: Rational::new(i128::from(index), 10).unwrap(),
                    duration: hop,
                    window_duration: hop,
                    rms_dbfs: level,
                    peak_dbfs: level,
                });
            }
        }
        let mut cfg = config();
        cfg.min_silence = Rational::new(1, 2).unwrap();
        cfg.min_clip = min_clip;
        cfg.overrides = overrides;
        crate::analysis::analyze_frames(&frames, &cfg, Rational::new(10, 1).unwrap(), 16_000)
            .unwrap()
            .plan
    }

    fn spans(list: &[(i128, i128)]) -> Vec<TimeSpan> {
        list.iter()
            .map(|&(start, end)| TimeSpan {
                start: Rational::new(start, 1).unwrap(),
                end: Rational::new(end, 1).unwrap(),
            })
            .collect()
    }

    #[test]
    fn forced_keep_overrides_detected_silence() {
        let baseline = overrides_fixture(EditOverrides::default(), Rational::ZERO);
        assert_eq!(baseline.cut_segments(), spans(&[(2, 5), (8, 9)]));

        let keep = EditOverrides {
            keep: spans(&[(3, 4)]),
            ..EditOverrides::default()
        };
        let plan = overrides_fixture(keep.clone(), Rational::ZERO);
        assert_eq!(
            plan.kept_segments(),
            spans(&[(0, 2), (3, 4), (5, 8), (9, 10)])
        );
        // A forced keep shorter than --min-clip is still kept.
        let plan = overrides_fixture(keep, Rational::new(2, 1).unwrap());
        assert!(plan.kept_segments().contains(&spans(&[(3, 4)])[0]));
    }

    #[test]
    fn forced_cut_removes_speech() {
        let plan = overrides_fixture(
            EditOverrides {
                cut: spans(&[(6, 7)]),
                ..EditOverrides::default()
            },
            Rational::ZERO,
        );
        assert_eq!(plan.cut_segments(), spans(&[(2, 5), (6, 7), (8, 9)]));
        assert_eq!(
            plan.kept_segments(),
            spans(&[(0, 2), (5, 6), (7, 8), (9, 10)])
        );
    }

    #[test]
    fn invert_yields_the_complement_of_kept_spans() {
        let plan = overrides_fixture(
            EditOverrides {
                invert: true,
                ..EditOverrides::default()
            },
            Rational::ZERO,
        );
        assert_eq!(plan.kept_segments(), spans(&[(2, 5), (8, 9)]));
        assert_eq!(plan.cut_segments(), spans(&[(0, 2), (5, 8), (9, 10)]));
        assert_eq!(plan.output_duration(), Rational::new(4, 1).unwrap());
    }

    #[test]
    fn parses_ranges_in_seconds_and_clock_time() {
        let range = |text: &str| parse_range(text).map(|span| (span.start, span.end));
        let sec = |n: i128, d: i128| Rational::new(n, d).unwrap();
        assert_eq!(range("10-20").unwrap(), (sec(10, 1), sec(20, 1)));
        assert_eq!(range("1.5s-3s").unwrap(), (sec(3, 2), sec(3, 1)));
        assert_eq!(range("500ms..2s").unwrap(), (sec(1, 2), sec(2, 1)));
        assert_eq!(range("1:00-1:30.5").unwrap(), (sec(60, 1), sec(181, 2)));
        assert_eq!(
            range("01:00:00-01:00:10").unwrap(),
            (sec(3600, 1), sec(3610, 1))
        );
        for bad in [
            "",
            "10",
            "20-10",
            "5-5",
            "a-b",
            "1:60-2:00",
            "1:2:3:4-5",
            "-1-2",
        ] {
            assert!(parse_range(bad).is_err(), "{bad} should be rejected");
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config {
            cases: 64,
            rng_seed: proptest::test_runner::RngSeed::Fixed(202_612),
            ..proptest::test_runner::Config::default()
        })]
        #[test]
        fn kept_and_inverted_spans_tile_the_timeline(
            levels in proptest::collection::vec(
                proptest::prop_oneof![proptest::strategy::Just(-100.0), proptest::strategy::Just(-6.0)],
                1..120
            ),
            keep in proptest::option::of((0_i128..100, 1_i128..40)),
            cut in proptest::option::of((0_i128..100, 1_i128..40)),
            snap in proptest::bool::ANY,
            margin in 0_i128..15,
            min_clip in 0_i128..30,
        ) {
            let frames: Vec<AudioFrame> = levels.iter().enumerate().map(|(index, &level)| AudioFrame {
                index: index as u64,
                start: Rational::new(index as i128, 100).unwrap(),
                duration: Rational::new(1, 100).unwrap(),
                window_duration: Rational::new(3, 100).unwrap(),
                rms_dbfs: level,
                peak_dbfs: level,
            }).collect();
            // Source durations are rarely frame aligned: 0.01 s steps at 30 fps.
            let duration = Rational::new(levels.len() as i128 + 2, 100).unwrap();
            let span = |(start, length): (i128, i128)| TimeSpan {
                start: Rational::new(start, 100).unwrap(),
                end: Rational::new(start + length, 100).unwrap(),
            };
            let mut cfg = config();
            cfg.min_silence = Rational::new(5, 100).unwrap();
            cfg.margins = Margins { before: Rational::new(margin, 100).unwrap(), after: Rational::new(margin, 100).unwrap() };
            cfg.min_clip = Rational::new(min_clip, 100).unwrap();
            cfg.frame_rate = snap.then_some(FrameRate::FPS_30);
            cfg.overrides.keep = keep.map(span).into_iter().collect();
            cfg.overrides.cut = cut.map(span).into_iter().collect();
            let normal = crate::analysis::analyze_frames(&frames, &cfg, duration, 16_000).unwrap().plan;
            cfg.overrides.invert = true;
            let inverted = crate::analysis::analyze_frames(&frames, &cfg, duration, 16_000).unwrap().plan;

            // The inverted plan keeps exactly what the normal plan cuts, so
            // together the kept spans tile [0, timeline_end] with no overlap.
            let mut all: Vec<TimeSpan> = normal.kept_segments();
            all.extend(inverted.kept_segments());
            all.sort_by_key(|span| span.start);
            let mut cursor = Rational::ZERO;
            for span in &all {
                proptest::prop_assert_eq!(span.start, cursor, "gap or overlap in {:?}", all);
                proptest::prop_assert!(span.end > span.start);
                cursor = span.end;
            }
            proptest::prop_assert_eq!(cursor, normal.timeline_end);
            proptest::prop_assert_eq!(normal.timeline_end, inverted.timeline_end);
            if !snap {
                proptest::prop_assert_eq!(normal.timeline_end, duration);
            }
            // The hard cut wins an overlap, otherwise the forced keep
            // survives automatic gap merging and minimum-clip cleanup.
            if let Some(range) = keep.map(span) {
                let end = range.end.min(normal.timeline_end);
                let hard_cut = cut.map(span).map(|span| cfg.frame_rate.map_or(
                    (span.start, span.end),
                    |rate| (span.start.floored_to_frame(rate), span.end.ceiled_to_frame(rate))
                ));
                let needed = hard_cut.map_or([(range.start, end), (end, end)], |(first, last)| {
                    [(range.start, end.min(first)), (range.start.max(last), end)]
                });
                for (start, end) in needed {
                    if start < end {
                        proptest::prop_assert!(
                            normal.kept_segments().iter().any(|kept| kept.start <= start && kept.end >= end),
                            "forced keep {:?} not retained in {:?}", (start, end), normal.edits
                        );
                    }
                }
            }
        }
    }
}
