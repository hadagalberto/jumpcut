//! ffmpeg helpers shared by the media integration tests.
//!
//! Every measurement here goes through ffmpeg/ffprobe directly (for example
//! `volumedetect` and `-count_frames`), never through jumpcut's own decoder,
//! so the tests have an oracle that is independent of the code under test.

#![allow(dead_code, reason = "each test binary uses a different subset")]

use std::path::Path;
use std::process::Command;

mod subprocess;

/// Whether ffmpeg and ffprobe are installed; prints a skip notice otherwise.
pub fn tools_available(test: &str) -> bool {
    let available = ["ffmpeg", "ffprobe"].iter().all(|tool| {
        subprocess::output(Command::new(tool).arg("-version"))
            .is_ok_and(|output| output.status.success())
    });
    if !available {
        eprintln!("skipping {test}: ffmpeg/ffprobe not installed");
    }
    available
}

/// Runs ffmpeg with quiet logging and panics with its stderr on failure.
pub fn ffmpeg(args: &[&str]) {
    let output = subprocess::output(
        Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"])
            .args(args),
    )
    .expect("ffmpeg could not be started");
    assert!(
        output.status.success(),
        "ffmpeg {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Runs ffprobe and returns its standard output.
pub fn ffprobe(args: &[&str], path: &Path) -> String {
    let output = subprocess::output(
        Command::new("ffprobe")
            .args(["-v", "error"])
            .args(args)
            .arg(path),
    )
    .expect("ffprobe could not be started");
    assert!(
        output.status.success(),
        "ffprobe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Codec types of every stream, in order (`video`, `audio`, ...).
pub fn stream_types(path: &Path) -> Vec<String> {
    ffprobe(
        &["-show_entries", "stream=codec_type", "-of", "csv=p=0"],
        path,
    )
    .lines()
    .map(|line| line.trim().to_owned())
    .filter(|line| !line.is_empty())
    .collect()
}

/// Mean volume in dBFS of one audio stream over `[start, start + duration)`,
/// measured with ffmpeg's `volumedetect` filter.
pub fn mean_volume(path: &Path, stream: usize, start: f64, duration: f64) -> f64 {
    let output = subprocess::output(
        Command::new("ffmpeg")
            .args(["-hide_banner", "-nostdin", "-ss"])
            .arg(format!("{start}"))
            .arg("-t")
            .arg(format!("{duration}"))
            .arg("-i")
            .arg(path)
            .args(["-map", &format!("0:a:{stream}"), "-af", "volumedetect"])
            .args(["-f", "null", "-"]),
    )
    .expect("ffmpeg could not be started");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let line = stderr
        .lines()
        .find(|line| line.contains("mean_volume:"))
        .unwrap_or_else(|| panic!("volumedetect printed no mean_volume:\n{stderr}"));
    line.split("mean_volume:")
        .nth(1)
        .and_then(|rest| rest.trim().strip_suffix("dB"))
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or_else(|| panic!("unparsable volumedetect line: {line}"))
}

/// Number of decoded video frames, counted by ffprobe.
pub fn video_frame_count(path: &Path) -> u64 {
    ffprobe(
        &[
            "-count_frames",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=nb_read_frames",
            "-of",
            "csv=p=0",
        ],
        path,
    )
    .trim()
    .parse()
    .expect("ffprobe reported no frame count")
}

/// Container duration in seconds, as reported by ffprobe.
pub fn duration(path: &Path) -> f64 {
    ffprobe(
        &["-show_entries", "format=duration", "-of", "csv=p=0"],
        path,
    )
    .trim()
    .parse()
    .expect("ffprobe reported no duration")
}
