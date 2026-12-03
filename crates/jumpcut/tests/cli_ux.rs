//! Improvement item 7: command-line robustness.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

use clap::Parser;
use jumpcut::Cli;

const BINARY: &str = env!("CARGO_BIN_EXE_jumpcut");

/// Whether ffmpeg and ffprobe run; prints a skip note otherwise.
fn tools_available(test: &str) -> bool {
    let runs = |tool: &str| {
        Command::new(tool)
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    };
    let available = runs("ffmpeg") && runs("ffprobe");
    if !available {
        eprintln!("skipping {test}: ffmpeg/ffprobe not on PATH");
    }
    available
}

fn ffmpeg(args: &[&str], output: &Path) {
    let status = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(args)
        .arg(output)
        .status()
        .expect("ffmpeg runs");
    assert!(status.success(), "ffmpeg {args:?} failed");
}

#[test]
fn broken_stdout_pipe_exits_cleanly() {
    if !tools_available("broken_stdout_pipe_exits_cleanly") {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("tone.wav");
    // 60 s at the default 10 ms hop is 6000 frames of JSON, about 1 MB:
    // far more than any OS pipe buffer, so the writer is still busy when the
    // reader goes away.
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "aevalsrc='0.5*sin(2*PI*440*t)*lt(mod(t,2),1.3)':s=16000:d=60",
        ],
        &input,
    );
    let mut child = Command::new(BINARY)
        .args(["analyze", input.to_str().unwrap(), "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut first = [0_u8; 1];
    stdout.read_exact(&mut first).unwrap();
    assert_eq!(&first, b"{");
    drop(stdout);
    let output = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("panicked"), "{stderr}");
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
}

#[test]
fn negative_threshold_without_equals_parses() {
    assert!(Cli::try_parse_from(["jumpcut", "a.mp4", "--threshold", "-30dB", "--preview"]).is_ok());
    assert!(
        Cli::try_parse_from([
            "jumpcut",
            "analyze",
            "a.mp4",
            "--threshold",
            "-30",
            "--json"
        ])
        .is_ok()
    );
    // The `=` form keeps working.
    assert!(Cli::try_parse_from(["jumpcut", "a.mp4", "--threshold=-30dB", "--preview"]).is_ok());
}

#[test]
fn video_without_audio_has_a_clear_error() {
    if !tools_available("video_without_audio_has_a_clear_error") {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("silent-film.mp4");
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x90:rate=25:duration=2",
            "-pix_fmt",
            "yuv420p",
        ],
        &input,
    );
    let output = Command::new(BINARY)
        .args(["analyze", input.to_str().unwrap()])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(stderr.contains("no audio stream"), "{stderr}");
    assert!(!stderr.contains("Stream map"), "{stderr}");
}

/// The progress line is only drawn when stderr is a terminal, so run the
/// binary under `script(1)`, which gives it a pseudo-terminal. 30 s with the
/// tone on for 1.3 s of every 2 s gives 15 kept spans, above the 12-span
/// filter-graph limit, so the per-segment counter is exercised.
#[cfg(target_os = "linux")]
#[test]
fn render_progress_is_drawn_on_a_terminal() {
    if !tools_available("render_progress_is_drawn_on_a_terminal") {
        return;
    }
    let has_script = Command::new("script")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !has_script {
        eprintln!("skipping render_progress_is_drawn_on_a_terminal: script(1) not installed");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("bursts.mp4");
    let output = directory.path().join("bursts-cut.mp4");
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x90:rate=25:duration=30",
            "-f",
            "lavfi",
            "-i",
            "aevalsrc='0.5*sin(2*PI*300*t)*lt(mod(t,2),1.3)':s=48000:d=30",
            "-pix_fmt",
            "yuv420p",
            "-shortest",
        ],
        &input,
    );
    let command = format!(
        "{BINARY} {} -o {}",
        input.to_str().unwrap(),
        output.to_str().unwrap()
    );
    let result = Command::new("script")
        .args(["-qec", &command, "/dev/null"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let screen = String::from_utf8_lossy(&result.stdout);
    assert!(result.status.success(), "{screen}");
    assert!(screen.contains("rendering: segment"), "{screen}");
    assert!(screen.contains("/15 (100%)"), "{screen}");
    assert!(output.is_file());

    // Without a terminal (stderr piped) nothing is drawn.
    let piped = Command::new(BINARY)
        .args([input.to_str().unwrap(), "-o", output.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(piped.status.success());
    assert!(!String::from_utf8_lossy(&piped.stderr).contains("rendering:"));
}
