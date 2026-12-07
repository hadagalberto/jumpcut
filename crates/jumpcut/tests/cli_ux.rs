//! Improvement item 7: command-line robustness.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

use clap::Parser;
use jumpcut::Cli;

#[path = "../../jumpcut-core/tests/common/subprocess.rs"]
mod subprocess;

const BINARY: &str = env!("CARGO_BIN_EXE_jumpcut");

fn failure(command: &mut Command) -> String {
    let output = subprocess::output(
        command
            .env("RUST_BACKTRACE", "1")
            .env("RUST_LIB_BACKTRACE", "1"),
    )
    .unwrap();
    let stderr = std::str::from_utf8(&output.stderr).unwrap();
    // Runtime user errors exit with status 1 and send diagnostics only to stderr.
    assert_eq!(output.status.code(), Some(1), "{command:?}: {stderr}");
    assert!(output.stdout.is_empty(), "{command:?}: {output:?}");
    assert!(!stderr.contains("Stack backtrace:"), "{stderr}");
    assert!(!stderr.contains("panicked at"), "{stderr}");
    stderr.to_owned()
}

#[test]
fn rendering_without_a_destination_explains_the_required_option() {
    let directory = tempfile::tempdir().unwrap();
    for prefix in [&[][..], &["render"][..]] {
        // The missing output option can be diagnosed even if the input is
        // absent. A bare input is a render request in both entry points.
        let stderr = failure(
            Command::new(BINARY)
                .current_dir(directory.path())
                .args(prefix)
                .arg("absent.wav"),
        );
        assert!(
            stderr.contains("output file required (-o OUTPUT)"),
            "{stderr}"
        );
        assert!(stderr.contains("--preview"), "{stderr}");
    }
}

#[test]
fn expected_errors_keep_the_reason_without_a_backtrace() {
    let directory = tempfile::tempdir().unwrap();
    for prefix in [&["probe"][..], &["analyze"][..], &["--export", "edl"][..]] {
        let stderr = failure(
            Command::new(BINARY)
                .current_dir(directory.path())
                .args(prefix)
                .arg("absent.wav"),
        );
        assert!(
            stderr.contains("input file not found: `absent.wav`"),
            "{stderr}"
        );
    }

    let stderr = failure(Command::new(BINARY).args(["analyze", "absent.wav", "--margin", "0.1s,"]));
    assert!(stderr.contains("invalid --margin"), "{stderr}");
    assert!(stderr.contains("before,after"), "{stderr}");

    // SMPTE drop-frame applies to NTSC-family rates. PAL 25 fps has no
    // fractional rate to compensate for by dropping labels.
    let stderr =
        failure(Command::new(BINARY).args(["timecode", "25", "--rate", "25", "--drop-frame"]));
    assert!(stderr.contains("drop-frame timecode requires"), "{stderr}");
}

#[test]
fn missing_ffprobe_reports_how_to_install_it() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("input.wav");
    // A local file passes path validation. Finding the tool happens before
    // inspecting file contents, so the fixture needs no FFmpeg dependency.
    std::fs::write(&input, b"test input").unwrap();
    let stderr = failure(
        Command::new(BINARY)
            .env("PATH", directory.path())
            .arg("probe")
            .arg(&input),
    );
    assert!(
        stderr.contains("`ffprobe` was not found in PATH"),
        "{stderr}"
    );
    assert!(stderr.contains("Install FFmpeg"), "{stderr}");
}

#[test]
fn media_failures_name_the_operation_and_affected_path() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("tone.wav");
    ffmpeg(
        &["-f", "lavfi", "-i", "sine=sample_rate=16000:duration=1"],
        &input,
    );
    let corrupt = directory.path().join("corrupt.wav");
    std::fs::write(&corrupt, b"this file has no WAV header or audio").unwrap();
    let command = || {
        let mut command = Command::new(BINARY);
        command.current_dir(directory.path());
        command
    };
    let stderr = failure(command().args(["probe", "corrupt.wav"]));
    assert!(stderr.contains("failed to probe corrupt.wav"), "{stderr}");
    assert!(stderr.contains("`ffprobe` failed"), "{stderr}");

    // The only track has zero-based audio index 0.
    let stderr = failure(command().args(["analyze", "tone.wav", "--audio-stream", "1"]));
    assert!(stderr.contains("audio stream 1 does not exist"), "{stderr}");
    let valid =
        subprocess::output(command().args(["analyze", "tone.wav", "--audio-stream", "0"])).unwrap();
    assert!(valid.status.success(), "{valid:?}");

    // At 16 kHz, 40 ms is 640 samples and 0.1 ms rounds to two samples.
    // The window therefore spans 320 hops, above the 256-hop limit.
    let stderr =
        failure(command().args(["analyze", "tone.wav", "--window", "40ms", "--hop", "0.1ms"]));
    assert!(
        stderr.contains("frame window must be at most 256 hops long"),
        "{stderr}"
    );

    // A forced PAL export cannot use drop-frame labels and must fail before
    // replacing the existing destination.
    let existing = directory.path().join("existing.edl");
    std::fs::write(&existing, b"existing edit").unwrap();
    let stderr = failure(command().args([
        "tone.wav",
        "--fps",
        "25",
        "--drop-frame",
        "--export",
        "edl",
        "-o",
        "existing.edl",
    ]));
    assert!(
        stderr.contains("failed to export tone.wav as edl"),
        "{stderr}"
    );
    assert!(stderr.contains("drop-frame timecode requires"), "{stderr}");
    assert_eq!(std::fs::read(existing).unwrap(), b"existing edit");

    // The parent is deliberately absent. No output or staging file can be created there.
    let export = Path::new("missing").join("edit.json");
    let stderr = failure(
        command()
            .args(["tone.wav", "--export", "json", "-o"])
            .arg(&export),
    );
    assert!(
        stderr.contains(&format!("failed to write {}", export.display())),
        "{stderr}"
    );
    let render = Path::new("missing").join("cut.wav");
    let stderr = failure(command().args(["tone.wav", "-o"]).arg(&render));
    assert!(
        stderr.contains(&format!("failed to render {}", render.display())),
        "{stderr}"
    );
    assert!(!directory.path().join("missing").exists());
}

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
