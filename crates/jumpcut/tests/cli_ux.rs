//! Improvement item 7: command-line robustness.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

use clap::Parser;
use jumpcut::Cli;

#[path = "../../jumpcut-core/tests/common/subprocess.rs"]
mod subprocess;

const BINARY: &str = env!("CARGO_BIN_EXE_jumpcut");

/// Whether ffmpeg and ffprobe run; prints a skip note otherwise.
fn tools_available(test: &str) -> bool {
    let runs = |tool: &str| {
        subprocess::output(Command::new(tool).arg("-version"))
            .is_ok_and(|output| output.status.success())
    };
    let available = runs("ffmpeg") && runs("ffprobe");
    if !available {
        eprintln!("skipping {test}: ffmpeg/ffprobe not on PATH");
    }
    available
}

fn ffmpeg(args: &[&str], output: &Path) {
    let result = subprocess::output(
        Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(args)
            .arg(output),
    )
    .expect("ffmpeg runs");
    assert!(
        result.status.success(),
        "ffmpeg {args:?} failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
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
    let errors = child.stderr.take().unwrap();
    let mut deadline = subprocess::Deadline::watch(child, subprocess::TEST_TIMEOUT);
    let mut first = [0_u8; 1];
    stdout.read_exact(&mut first).unwrap();
    assert_eq!(&first, b"{");
    drop(stdout);
    let errors = subprocess::drain(errors, subprocess::DIAGNOSTIC_LIMIT).unwrap();
    let status = deadline.wait().unwrap();
    let stderr = String::from_utf8_lossy(&errors.bytes);
    assert!(!stderr.contains("panicked"), "{stderr}");
    assert_eq!(status.code(), Some(0), "stderr: {stderr}");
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
    let output =
        subprocess::output(Command::new(BINARY).args(["analyze", input.to_str().unwrap()]))
            .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(stderr.contains("no audio stream"), "{stderr}");
    assert!(!stderr.contains("Stream map"), "{stderr}");
}

#[test]
fn local_paths_with_option_prefixes_and_unicode_are_files() {
    if !tools_available("local_paths_with_option_prefixes_and_unicode_are_files") {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let input = "-été's & speech.wav";
    let path = directory.path().join(input);
    ffmpeg(
        &["-f", "lavfi", "-i", "sine=sample_rate=16000:duration=1"],
        &path,
    );
    let original = std::fs::read(&path).unwrap();
    let probed = subprocess::output(
        Command::new(BINARY)
            .current_dir(directory.path())
            .args(["probe", "--json", "--", input]),
    )
    .unwrap();
    assert!(
        probed.status.success(),
        "{}",
        String::from_utf8_lossy(&probed.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&probed.stdout).unwrap();
    // The lavfi source has exactly 16,000 samples at 16 kHz.
    assert_eq!(json["duration"], serde_json::json!({"num":1,"den":1}));
    let exported = subprocess::output(
        Command::new(BINARY)
            .args(["--export", "json", "-o"])
            .arg(&path)
            .arg("--")
            .arg(&path),
    )
    .unwrap();
    assert!(!exported.status.success());
    assert!(String::from_utf8_lossy(&exported.stderr).contains("same file"));
    assert_eq!(std::fs::read(path).unwrap(), original);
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
    let has_script = subprocess::output(Command::new("script").arg("--version"))
        .is_ok_and(|output| output.status.success());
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
    let result =
        subprocess::output(Command::new("script").args(["-qec", &command, "/dev/null"])).unwrap();
    let screen = String::from_utf8_lossy(&result.stdout);
    assert!(result.status.success(), "{screen}");
    assert!(screen.contains("rendering: segment"), "{screen}");
    assert!(screen.contains("/15 (100%)"), "{screen}");
    assert!(output.is_file());

    // Without a terminal (stderr piped) nothing is drawn.
    let piped = subprocess::output(Command::new(BINARY).args([
        input.to_str().unwrap(),
        "-o",
        output.to_str().unwrap(),
    ]))
    .unwrap();
    assert!(piped.status.success());
    assert!(!String::from_utf8_lossy(&piped.stderr).contains("rendering:"));
}
