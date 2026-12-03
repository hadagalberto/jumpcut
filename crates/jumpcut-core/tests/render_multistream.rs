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
