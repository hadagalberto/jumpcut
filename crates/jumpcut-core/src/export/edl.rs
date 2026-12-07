//! CMX3600 EDL exporter.
//!
//! Each retained span becomes one event with source and record in/out points.
//! Event timecodes use `;` separators and `FCM: DROP FRAME` for 29.97/59.94
//! material, so the `00:00:59;29 -> 00:01:00;02` boundary is represented
//! correctly. Sped-up spans carry a motion effect and a speed comment.

use crate::export::{ExportContext, ExportError, PRODUCT_NAME, invalid_timeline};
use std::fmt::Write;

/// Renders a CMX3600 edit decision list for `context`.
///
/// # Errors
///
/// Returns [`ExportError::Timecode`] for an unrepresentable timeline boundary.
pub fn export(context: &ExportContext<'_>) -> Result<String, ExportError> {
    let frame_code = if context.drop_frame {
        "FCM: DROP FRAME"
    } else {
        "FCM: NON-DROP FRAME"
    };
    // CMX3600 channel codes: AA/V means video plus two audio channels, while
    // A means audio only on channel 1. Never label an audio-only source A/V.
    let channel_code = if context.has_video { "AA/V" } else { "A" };
    let source_name = context.source_name().replace(['\n', '\r'], " ");
    let mut out = format!("TITLE: {PRODUCT_NAME} - {source_name}\n{frame_code}\n\n");
    // Source columns are media timecode: a camera file that starts at
    // 01:00:00:00 must be referenced from there, or NLEs cannot conform it.
    // Record columns describe the new timeline and start at zero.
    let offset = context.nle_source_offset()?;
    for clip in context.nle_clips()? {
        let label = |time| -> Result<String, ExportError> {
            let time = offset.checked_add(time).ok_or_else(invalid_timeline)?;
            Ok(context.timecode(time)?.format())
        };
        let source_in = label(clip.source_start)?;
        let source_out = label(clip.source_end)?;
        let record_in = context.timecode(clip.record_start)?.format();
        let record_out = context.timecode(clip.record_end)?.format();
        let _ = writeln!(
            out,
            "{:03}  AX  {channel_code:<6}C       {source_in} {source_out} {record_in} {record_out}",
            clip.index + 1
        );
        if clip.speed.is_some() {
            let media_fps = (clip.source_duration() / clip.record_duration()).to_f64()
                * context.frame_rate.as_rational().to_f64();
            let _ = writeln!(
                out,
                "M2   AX        {media_fps:.1}                 {source_in}"
            );
        }
        let _ = writeln!(out, "* FROM CLIP NAME: {source_name}");
        if let Some(speed) = clip.speed {
            let _ = writeln!(out, "* JUMPCUT SPEED: {speed:.6}x");
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rational::{FrameRate, Rational};
    use crate::timecode::Timecode;
    use std::path::Path;

    #[test]
    fn emits_non_drop_events_with_source_and_record_times() {
        let analysis = crate::export::tests::fixture();
        let context = ExportContext::with_timecode(
            Path::new("/media/input.mp4"),
            &analysis,
            FrameRate::FPS_30,
            false,
        );
        let edl = export(&context).unwrap();
        assert!(edl.contains("FCM: NON-DROP FRAME"));
        assert!(
            edl.contains("001  AX  AA/V  C       00:00:00:00 00:00:02:00 00:00:00:00 00:00:02:00")
        );
        assert!(
            edl.contains("002  AX  AA/V  C       00:00:03:00 00:00:05:00 00:00:02:00 00:00:04:00")
        );
        assert!(!edl.contains(';'));
    }

    #[test]
    fn audio_only_source_uses_the_audio_only_channel_code() {
        // CMX3600 channel codes: "A" = audio only (channel 1), "AA/V" = video
        // plus audio on channels 1 and 2. Source: "How to read an EDL",
        // https://www.niwa.nu/2013/05/how-to-read-an-edl/ (Audio section).
        let analysis = crate::export::tests::fixture();
        let context = ExportContext::with_timecode(
            Path::new("/media/podcast.wav"),
            &analysis,
            FrameRate::FPS_30,
            false,
        )
        .with_has_video(false);
        let edl = export(&context).unwrap();
        assert!(
            edl.contains("001  AX  A     C       00:00:00:00 00:00:02:00 00:00:00:00 00:00:02:00"),
            "audio-only event should use `A`, not `AA/V`:\n{edl}"
        );
        assert!(!edl.contains("AA/V"), "no video stream exists:\n{edl}");
    }

    #[test]
    fn drop_frame_events_cross_the_one_minute_boundary() {
        let rate = FrameRate::NTSC_2997;
        let last = Timecode::new(1_799, rate, true).unwrap();
        let next = Timecode::new(1_800, rate, true).unwrap();
        assert_eq!(last.format(), "00:00:59;29");
        assert_eq!(next.format(), "00:01:00;02");

        let analysis = crate::export::tests::fixture();
        let context =
            ExportContext::with_timecode(Path::new("/media/input.mp4"), &analysis, rate, true);
        let edl = export(&context).unwrap();
        assert!(edl.contains("FCM: DROP FRAME"));
        assert!(edl.contains(';'));
        assert_eq!(context.frames(Rational::new(60, 1).unwrap()), 1_798);
    }
}
