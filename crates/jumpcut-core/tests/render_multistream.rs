//! Improvement item 1: rendering must keep every audio stream.
//!
//! The fixture is the README "Podcasts and multi-microphone audio" recipe: a
//! host track with a 300 Hz tone at 0-3 s and a guest track with a 500 Hz tone
//! at 5-8 s, muxed into one two-stream `.m4a`. With the default 0.1 s margins
//! the combined analysis keeps source 0-3.1 s and 4.9-8.1 s, so the guest's
//! speech (source 5-8 s) plays at output 3.2-6.2 s. A sine at amplitude 0.5
//! has an RMS of 0.5/sqrt(2), i.e. about -9 dBFS, while digital silence is far
//! below -60 dBFS, so "above -20 dBFS between output 3.5 s and 6.0 s" can only
//! hold if the guest's stream survived. Levels are measured with ffmpeg's
//! `volumedetect`, not with jumpcut's decoder.

mod common;

use std::path::Path;

use jumpcut_core::{
    AnalysisConfig, DecodeOptions, Rational, RenderOptions, RenderStrategy, StreamSelection,
    ThresholdSelection, analyze_file, render,
};

#[test]
fn combines_tracks_with_different_start_and_end_times() {
    check_uneven_tracks(jumpcut_core::DEFAULT_MAX_FILTER_SEGMENTS);
}

#[test]
fn concat_render_keeps_delayed_and_ended_tracks_aligned() {
    check_uneven_tracks(0);
}

fn check_uneven_tracks(max_filter_segments: usize) {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("offsets.mka");
    common::ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=400:sample_rate=16000:duration=1",
        "-itsoffset",
        "2",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=500:sample_rate=16000:duration=2",
        "-map",
        "0:a",
        "-map",
        "1:a",
        "-c:a",
        "pcm_s16le",
        input.to_str().unwrap(),
    ]);
    let config = AnalysisConfig::default();
    let combined = analyze_file(
        &input,
        StreamSelection::CombineMax,
        DecodeOptions::default(),
        config.clone(),
    )
    .unwrap();
    let late = analyze_file(
        &input,
        StreamSelection::Single(1),
        DecodeOptions::default(),
        config,
    )
    .unwrap();
    // The host occupies [0,1), the guest [2,4), with a one-second gap.
    // A full 1/8 amplitude sine is near -21 dBFS. Silence is below -100 dBFS.
    assert!(combined.frames[50].rms_dbfs > -25.0);
    assert!(late.frames[50].rms_dbfs < -100.0);
    assert!(combined.frames[150].rms_dbfs < -100.0);
    assert!(combined.frames[250].rms_dbfs > -25.0);
    assert!(late.frames[250].rms_dbfs > -25.0);
    assert_eq!(combined.frames.len(), 400);

    // The first track's one-second audio stream must be padded through the
    // guest's two-second retained span. The guest must stay silent during
    // the first retained span, rather than being pulled forward to t=0.
    let output = directory.path().join("offsets-cut.mka");
    let options = RenderOptions {
        max_filter_segments,
        ..RenderOptions::default()
    };
    let result = render(&input, &output, &combined, &options).unwrap();
    assert_eq!(
        result.strategy,
        if max_filter_segments == 0 {
            RenderStrategy::ConcatDemuxer
        } else {
            RenderStrategy::FilterScript
        }
    );
    assert!(common::mean_volume(&output, 1, 0.1, 0.5) < -60.0);
    assert!(common::mean_volume(&output, 1, 1.4, 0.5) > -30.0);
    assert!(common::mean_volume(&output, 0, 1.4, 0.5) < -60.0);
}

fn podcast(directory: &Path) -> std::path::PathBuf {
    let host = directory.join("host.wav");
    let guest = directory.join("guest.wav");
    let podcast = directory.join("podcast.m4a");
    common::ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "aevalsrc='0.5*sin(2*PI*300*t)*between(t,0,3)':s=48000:d=10",
        host.to_str().unwrap(),
    ]);
    common::ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "aevalsrc='0.5*sin(2*PI*500*t)*between(t,5,8)':s=48000:d=10",
        guest.to_str().unwrap(),
    ]);
    common::ffmpeg(&[
        "-i",
        host.to_str().unwrap(),
        "-i",
        guest.to_str().unwrap(),
        "-map",
        "0:a",
        "-map",
        "1:a",
        "-metadata:s:a:0",
        "language=eng",
        "-metadata:s:a:1",
        "language=por",
        "-c",
        "aac",
        podcast.to_str().unwrap(),
    ]);
    podcast
}

/// `--combine-streams --auto --min-silence 0.6s` with the CLI defaults.
fn config() -> AnalysisConfig {
    AnalysisConfig {
        threshold: ThresholdSelection::Auto,
        min_silence: Rational::new(3, 5).unwrap(),
        ..AnalysisConfig::default()
    }
}

fn render_and_check(max_filter_segments: usize, expected: RenderStrategy) {
    let directory = tempfile::tempdir().unwrap();
    let input = podcast(directory.path());
    let output = directory.path().join("podcast-cut.m4a");
    let analysis = analyze_file(
        &input,
        StreamSelection::CombineMax,
        DecodeOptions::default(),
        config(),
    )
    .unwrap();
    assert_eq!(
        analysis.plan.kept_segments().len(),
        2,
        "host and guest spans: {:?}",
        analysis.plan.edits
    );
    let options = RenderOptions {
        max_filter_segments,
        ..RenderOptions::default()
    };
    let outcome = render(&input, &output, &analysis, &options).unwrap();
    assert_eq!(outcome.strategy, expected);

    assert_eq!(
        common::stream_types(&output),
        ["audio", "audio"],
        "both microphone tracks must be rendered"
    );
    let guest = common::mean_volume(&output, 1, 3.5, 2.5);
    assert!(guest > -20.0, "guest stream is silent: {guest} dBFS");
    let host = common::mean_volume(&output, 0, 0.5, 2.0);
    assert!(host > -20.0, "host stream is silent: {host} dBFS");
    // Stream tags do not survive filter graphs on their own.
    let languages = common::ffprobe(
        &["-show_entries", "stream_tags=language", "-of", "csv=p=0"],
        &output,
    );
    assert_eq!(
        languages.split_whitespace().collect::<Vec<_>>(),
        ["eng", "por"]
    );
}

#[test]
fn every_audio_stream_survives_render() {
    if !common::tools_available("every_audio_stream_survives_render") {
        return;
    }
    // Two kept spans are below the default 12-segment limit.
    render_and_check(
        jumpcut_core::DEFAULT_MAX_FILTER_SEGMENTS,
        RenderStrategy::FilterScript,
    );
}

#[test]
fn every_audio_stream_survives_concat_render() {
    if !common::tools_available("every_audio_stream_survives_concat_render") {
        return;
    }
    render_and_check(0, RenderStrategy::ConcatDemuxer);
}

#[test]
fn single_stream_container_receives_a_mix_of_all_streams() {
    if !common::tools_available("single_stream_container_receives_a_mix_of_all_streams") {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let input = podcast(directory.path());
    let output = directory.path().join("podcast-cut.wav");
    let analysis = analyze_file(
        &input,
        StreamSelection::CombineMax,
        DecodeOptions::default(),
        config(),
    )
    .unwrap();
    let outcome = render(&input, &output, &analysis, &RenderOptions::default()).unwrap();
    assert!(
        outcome
            .warnings
            .iter()
            .any(|warning| warning.contains("mixed 2 audio streams")),
        "{:?}",
        outcome.warnings
    );
    assert_eq!(common::stream_types(&output), ["audio"]);
    // The guest is audible in the single mixed stream.
    assert!(common::mean_volume(&output, 0, 3.5, 2.5) > -20.0);
}

#[test]
fn copy_to_adts_keeps_the_first_compatible_audio_track() {
    let directory = tempfile::tempdir().unwrap();
    let input = podcast(directory.path());
    let output = directory.path().join("host-only.aac");
    let analysis = analyze_file(
        &input,
        StreamSelection::CombineMax,
        DecodeOptions::default(),
        AnalysisConfig {
            // Keep the entire 10 s fixture so volume can be measured at
            // the source times without depending on keyframe accuracy.
            min_silence: Rational::from(20_i64),
            ..AnalysisConfig::default()
        },
    )
    .unwrap();
    let options = RenderOptions {
        copy: true,
        ..RenderOptions::default()
    };
    let outcome = render(&input, &output, &analysis, &options).unwrap();
    assert_eq!(outcome.strategy, RenderStrategy::ConcatDemuxer);
    assert!(
        outcome
            .warnings
            .iter()
            .any(|warning| warning.contains("kept only the first of 2"))
    );
    assert_eq!(common::stream_types(&output), ["audio"]);
    // Only the first track has an amplitude-0.5 sine at 1 s (about -9 dBFS).
    // The second track would be above -20 dBFS at 6 s if it were present.
    assert!(common::mean_volume(&output, 0, 1.0, 1.0) > -20.0);
    assert!(common::mean_volume(&output, 0, 6.0, 1.0) < -60.0);
}
