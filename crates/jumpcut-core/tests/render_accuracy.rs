//! Improvement item 4: seeked, parallel segment encodes must stay frame exact.
//!
//! The fixture is 60 s of 29.97 fps H.264 (libx264 defaults, so the GOPs use
//! B-frames) with a tone that is on for 1.3 s and off for 0.7 s in every 2 s
//! cycle. That yields 30 kept spans, above the 12-segment filter-graph limit,
//! so the concat strategy (one seeked ffmpeg run per span) is used.
//!
//! Oracle: every kept span starts and ends on the 30000/1001 frame grid (the
//! planner snaps cut boundaries), so span `[s, e)` holds exactly
//! `e * rate - s * rate` frames. The expected total is summed from the plan in
//! this test, and the rendered file's frames are counted by ffprobe's
//! `-count_frames` decoder, not by jumpcut.

mod common;

use jumpcut_core::{
    AnalysisConfig, DecodeOptions, FrameRate, RenderOptions, RenderStrategy, StreamSelection,
    analyze_file, render,
};

#[test]
fn default_webm_render_uses_compatible_video_and_audio_codecs() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("source.mp4");
    let output = directory.path().join("cut.webm");
    common::ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=64x64:rate=10:duration=1",
        "-f",
        "lavfi",
        "-i",
        "sine=sample_rate=48000:duration=1",
        "-c:v",
        "libx264",
        "-c:a",
        "aac",
        input.to_str().unwrap(),
    ]);
    let analysis = analyze_file(
        &input,
        StreamSelection::Single(0),
        DecodeOptions::default(),
        AnalysisConfig::default(),
    )
    .unwrap();
    render(&input, &output, &analysis, &RenderOptions::default()).unwrap();
    // WebM supports VP9 video and Opus audio, whereas H.264 is not
    // a WebM video codec. https://www.webmproject.org/docs/container/
    let info = jumpcut_core::probe_file(&output).unwrap();
    assert_eq!(info.video.unwrap().codec, "vp9");
    assert_eq!(info.audio[0].codec, "opus");
    assert_eq!(common::video_frame_count(&output), 10);
}

#[test]
fn renderer_opens_the_exact_native_source_path() {
    use std::ffi::OsStr;
    #[cfg(target_os = "linux")]
    use std::os::unix::ffi::OsStrExt;

    let directory = tempfile::tempdir().unwrap();
    let wav = directory.path().join("tone.wav");
    common::ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "aevalsrc=0.25*sin(2*PI*500*t):d=1",
        wav.to_str().unwrap(),
    ]);
    let assert_tone_renders = |name: &OsStr| {
        let input = directory.path().join(name);
        std::fs::copy(&wav, &input).unwrap();
        let output = input.with_extension("cut.wav");
        let analysis = analyze_file(
            &input,
            StreamSelection::Single(0),
            DecodeOptions::default(),
            AnalysisConfig::default(),
        )
        .unwrap();
        render(&input, &output, &analysis, &RenderOptions::default()).unwrap();
        // A quarter-amplitude sine has RMS 0.25/sqrt(2), or -15.05 dBFS.
        let volume = common::mean_volume(&output, 0, 0.2, 0.5);
        assert!(
            (-16.0..=-14.0).contains(&volume),
            "{input:?}: {volume} dBFS"
        );
    };
    assert_tone_renders(OsStr::new("-tone cafe\u{301} '音'.wav"));

    // APFS requires valid UTF-8 when creating a file. The Linux CI
    // filesystem can also exercise a filename with arbitrary bytes.
    // https://developer.apple.com/library/archive/documentation/FileManagement/Conceptual/APFS_Guide/FAQ/FAQ.html
    #[cfg(target_os = "linux")]
    assert_tone_renders(OsStr::from_bytes(b"tone-\xff.wav"));
}

#[test]
fn seeked_segments_keep_exact_frame_count() {
    if !common::tools_available("seeked_segments_keep_exact_frame_count") {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("long.mp4");
    let output = directory.path().join("long-cut.mp4");
    common::ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=320x180:rate=30000/1001:duration=60",
        "-f",
        "lavfi",
        "-i",
        "aevalsrc='0.5*sin(2*PI*300*t)*lt(mod(t,2),1.3)':s=48000:d=60",
        "-c:v",
        "libx264",
        "-preset",
        "veryfast",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        "-shortest",
        input.to_str().unwrap(),
    ]);

    let analysis = analyze_file(
        &input,
        StreamSelection::Single(0),
        DecodeOptions::default(),
        AnalysisConfig::default(),
    )
    .unwrap();
    let rate = FrameRate::NTSC_2997;
    assert_eq!(analysis.plan.frame_rate, Some(rate));
    let kept = analysis.plan.kept_segments();
    assert_eq!(kept.len(), 30, "one kept span per tone burst");
    let expected: i128 = kept
        .iter()
        .map(|span| {
            let start = span.start * rate.as_rational();
            let end = span.end * rate.as_rational();
            assert_eq!(start.den(), 1, "span start {span:?} is not on a frame");
            assert_eq!(end.den(), 1, "span end {span:?} is not on a frame");
            end.num() - start.num()
        })
        .sum();

    let outcome = render(&input, &output, &analysis, &RenderOptions::default()).unwrap();
    assert_eq!(outcome.strategy, RenderStrategy::ConcatDemuxer);
    let frames = i128::from(common::video_frame_count(&output));
    assert_eq!(
        frames, expected,
        "rendered frame count differs from the plan"
    );

    // The spans keep B-frames, so check the join for duplicated or missing
    // timestamps too: every presentation step is exactly one frame
    // (1001/30000 s, compared at the 1 ms precision ffprobe prints).
    let mut pts: Vec<f64> = common::ffprobe(
        &[
            "-select_streams",
            "v:0",
            "-show_entries",
            "packet=pts_time",
            "-of",
            "csv=p=0",
        ],
        &output,
    )
    .lines()
    .filter_map(|line| line.trim().trim_end_matches(',').parse().ok())
    .collect();
    pts.sort_by(f64::total_cmp);
    assert_eq!(pts.len() as i128, expected);
    for pair in pts.windows(2) {
        let step = pair[1] - pair[0];
        assert!(
            (step - 1001.0 / 30000.0).abs() < 0.0015,
            "uneven frame step {step} at {}",
            pair[0]
        );
    }

    // Audio must not drift against video: the container duration stays
    // within one frame of the video length.
    #[allow(clippy::cast_precision_loss, reason = "a few thousand frames")]
    let video_seconds = expected as f64 * 1001.0 / 30000.0;
    let duration = common::duration(&output);
    assert!(
        (duration - video_seconds).abs() < 1001.0 / 30000.0 + 0.025,
        "duration {duration} vs video {video_seconds}"
    );
}

/// Improvement item 7: the CLI's progress line is fed by this callback, so it
/// must report every segment and end at 100 % for both strategies.
#[test]
fn progress_reports_every_segment_and_completes() {
    use std::sync::Mutex;

    if !common::tools_available("progress_reports_every_segment_and_completes") {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("short.mp4");
    // 8 s with the tone on for 1.3 s of every 2 s: four kept spans.
    common::ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=160x90:rate=25:duration=8",
        "-f",
        "lavfi",
        "-i",
        "aevalsrc='0.5*sin(2*PI*300*t)*lt(mod(t,2),1.3)':s=48000:d=8",
        "-c:v",
        "libx264",
        "-preset",
        "veryfast",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        "-shortest",
        input.to_str().unwrap(),
    ]);
    let analysis = analyze_file(
        &input,
        StreamSelection::Single(0),
        DecodeOptions::default(),
        AnalysisConfig::default(),
    )
    .unwrap();
    assert_eq!(analysis.plan.kept_segments().len(), 4);

    for (max_filter_segments, strategy, total) in [
        (0, RenderStrategy::ConcatDemuxer, 4),
        (12, RenderStrategy::FilterScript, 1),
    ] {
        let output = directory.path().join(format!("cut-{total}.mp4"));
        let seen: Mutex<Vec<jumpcut_core::RenderProgress>> = Mutex::new(Vec::new());
        let record = |progress| seen.lock().unwrap().push(progress);
        let options = RenderOptions {
            max_filter_segments,
            ..RenderOptions::default()
        };
        let outcome =
            jumpcut_core::render_with_progress(&input, &output, &analysis, &options, Some(&record))
                .unwrap();
        assert_eq!(outcome.strategy, strategy);
        let seen = seen.into_inner().unwrap();
        assert!(!seen.is_empty(), "{strategy}: no progress reported");
        assert!(
            seen.iter().all(|progress| progress.segments_total == total
                && (0.0..=1.0).contains(&progress.fraction)),
            "{strategy}: {seen:?}"
        );
        let last = seen
            .iter()
            .max_by_key(|progress| progress.segments_done)
            .unwrap();
        assert_eq!(last.segments_done, total, "{strategy}: {seen:?}");
        assert!(
            seen.iter()
                .any(|progress| (progress.fraction - 1.0).abs() < 1e-9),
            "{strategy} never reached 100 %: {seen:?}"
        );
    }
}

#[test]
fn failed_render_preserves_existing_content_and_copy_cannot_replace_its_source() {
    if !common::tools_available(
        "failed_render_preserves_existing_content_and_copy_cannot_replace_its_source",
    ) {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("source.mp4");
    let output = directory.path().join("existing.mp4");
    common::ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "color=size=32x32:rate=25:duration=1",
        "-f",
        "lavfi",
        "-i",
        "sine=duration=1",
        "-c:v",
        "libx264",
        "-c:a",
        "aac",
        input.to_str().unwrap(),
    ]);
    let analysis = analyze_file(
        &input,
        StreamSelection::Single(0),
        DecodeOptions::default(),
        AnalysisConfig::default(),
    )
    .unwrap();
    let old_content = b"an existing synthetic file";
    std::fs::write(&output, old_content).unwrap();
    let invalid = RenderOptions {
        encoder: Some("jumpcut-nonexistent-encoder".to_owned()),
        ..RenderOptions::default()
    };
    assert!(render(&input, &output, &analysis, &invalid).is_err());
    assert_eq!(std::fs::read(&output).unwrap(), old_content);
    let original = std::fs::read(&input).unwrap();
    let copy = RenderOptions {
        copy: true,
        ..RenderOptions::default()
    };
    // FFmpeg receives a concat file, so without Jumpcut's check the input
    // appears to be different from the output.
    let error = render(&input, &input, &analysis, &copy).unwrap_err();
    assert!(error.to_string().contains("same file"));
    assert_eq!(std::fs::read(&input).unwrap(), original);
}
