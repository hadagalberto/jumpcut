//! Improvement item 6: chapters follow the edit; subtitles are reported.
//!
//! The fixture has a constant tone, so silence detection keeps everything and
//! the only edit is a forced cut of [2 s, 5 s). The expected output times are
//! therefore worked out by hand below, not taken from jumpcut, and read back
//! with `ffprobe -show_chapters`.

mod common;

use std::path::Path;

use jumpcut_core::{
    AnalysisConfig, DecodeOptions, EditOverrides, Rational, RenderOptions, StreamSelection,
    TimeSpan, analyze_file, render,
};

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

/// `(start, end, title)` of every chapter, as ffprobe reports them.
fn chapters(path: &Path) -> Vec<(f64, f64, String)> {
    common::ffprobe(
        &[
            "-show_entries",
            "chapter=start_time,end_time:chapter_tags=title",
            "-of",
            "csv=p=0",
        ],
        path,
    )
    .lines()
    .filter(|line| !line.trim().is_empty())
    .map(|line| {
        let fields: Vec<&str> = line.trim().splitn(3, ',').collect();
        (
            fields[0].parse().unwrap(),
            fields[1].parse().unwrap(),
            fields.get(2).copied().unwrap_or_default().to_owned(),
        )
    })
    .collect()
}

/// Builds the chaptered, subtitled fixture in `directory` and renders it with
/// a forced cut of [2 s, 5 s). Returns the output path and the outcome.
fn render_fixture(directory: &Path) -> (std::path::PathBuf, jumpcut_core::RenderOutcome) {
    let metadata = directory.join("chapters.txt");
    let subtitles = directory.join("subs.srt");
    let input = directory.join("chaptered.mkv");
    let output = directory.join("chaptered-cut.mkv");
    // Chapters at 0 s, 3 s (inside the cut) and 6 s, in milliseconds.
    write(
        &metadata,
        ";FFMETADATA1\n\
         [CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=3000\ntitle=Intro\n\
         [CHAPTER]\nTIMEBASE=1/1000\nSTART=3000\nEND=6000\ntitle=Aside\n\
         [CHAPTER]\nTIMEBASE=1/1000\nSTART=6000\nEND=10000\ntitle=Main\n",
    );
    write(
        &subtitles,
        "1\n00:00:01,000 --> 00:00:02,000\nhello\n\n2\n00:00:06,000 --> 00:00:07,000\nworld\n",
    );
    common::ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=160x90:rate=25:duration=10",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=300:sample_rate=48000:duration=10",
        "-i",
        metadata.to_str().unwrap(),
        "-i",
        subtitles.to_str().unwrap(),
        "-map",
        "0:v",
        "-map",
        "1:a",
        "-map",
        "3:s",
        "-map_chapters",
        "2",
        "-c:v",
        "libx264",
        "-preset",
        "veryfast",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        "-c:s",
        "srt",
        input.to_str().unwrap(),
    ]);
    assert_eq!(chapters(&input).len(), 3, "fixture has three chapters");

    let config = AnalysisConfig {
        overrides: EditOverrides {
            cut: vec![TimeSpan {
                start: Rational::new(2, 1).unwrap(),
                end: Rational::new(5, 1).unwrap(),
            }],
            ..EditOverrides::default()
        },
        ..AnalysisConfig::default()
    };
    let analysis = analyze_file(
        &input,
        StreamSelection::Single(0),
        DecodeOptions::default(),
        config,
    )
    .unwrap();
    let outcome = render(&input, &output, &analysis, &RenderOptions::default()).unwrap();
    (output, outcome)
}

#[test]
fn chapters_are_remapped_through_the_plan() {
    if !common::tools_available("chapters_are_remapped_through_the_plan") {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let (output, _) = render_fixture(directory.path());

    // Kept: [0, 2) and [5, 10), so source t >= 5 maps to t - 3 and the
    // output lasts 7 s. "Aside" starts inside the cut and moves to the next
    // kept frame, source 5 s = output 2 s. Each chapter ends where the next
    // starts; the last ends with the output.
    let expected = [(0.0, 2.0, "Intro"), (2.0, 3.0, "Aside"), (3.0, 7.0, "Main")];
    let found = chapters(&output);
    assert_eq!(found.len(), expected.len(), "{found:?}");
    for ((start, end, title), (want_start, want_end, want_title)) in found.iter().zip(expected) {
        assert_eq!(title, want_title, "{found:?}");
        assert!(
            (start - want_start).abs() < 0.001,
            "{title} starts at {start}: {found:?}"
        );
        assert!(
            (end - want_end).abs() < 0.05,
            "{title} ends at {end}: {found:?}"
        );
    }
}

#[test]
fn subtitle_cues_are_retimed_or_warned() {
    if !common::tools_available("subtitle_cues_are_retimed_or_warned") {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let (output, outcome) = render_fixture(directory.path());
    // Subtitle cues are not retimed yet: the stream is dropped, the render
    // says so, and no chapter is left at its stale source time.
    assert!(
        !common::stream_types(&output)
            .iter()
            .any(|kind| kind == "subtitle"),
        "subtitles were copied with stale times"
    );
    assert!(
        outcome
            .warnings
            .iter()
            .any(|warning| warning.contains("subtitle")),
        "{:?}",
        outcome.warnings
    );
    // Stale chapters would keep their source times: "Aside" at 3 s, "Main"
    // at 6 s and the last end at 10 s, past the 7 s output.
    let length = common::duration(&output);
    for (start, end, title) in chapters(&output) {
        let source = match title.as_str() {
            "Aside" => 3.0,
            "Main" => 6.0,
            _ => continue,
        };
        assert!(
            (start - source).abs() > 0.5,
            "{title} kept its source time {start}"
        );
        assert!(
            end <= length + 0.05,
            "{title} ends at {end}, after the output ({length})"
        );
    }
}
