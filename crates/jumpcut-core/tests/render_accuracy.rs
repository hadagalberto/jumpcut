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
    let video_seconds = expected as f64 * 1001.0 / 30000.0;
    let duration = common::duration(&output);
    assert!(
        (duration - video_seconds).abs() < 1001.0 / 30000.0 + 0.025,
        "duration {duration} vs video {video_seconds}"
    );
}
