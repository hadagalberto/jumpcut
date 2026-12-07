//! Execute documented media recipes against generated audio and video.
//!
//! The commands are taken from the `sh` code blocks of `README.md` and
//! `README.pt-BR.md`, so a documented flag that the CLI does not accept (as
//! `jumpcut input.mp4 --auto --json` once was) fails this test.

use clap::Parser;
use clap::error::ErrorKind;
use jumpcut::Cli;
use std::path::Path;
use std::process::Command;

#[path = "../../jumpcut-core/tests/common/subprocess.rs"]
mod subprocess;

const READMES: [&str; 2] = ["README.md", "README.pt-BR.md"];

fn readme(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(name);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("could not read {}: {error}", path.display()))
}

/// All command lines from the `sh` fences, with `\` continuations joined.
fn commands(markdown: &str) -> Vec<String> {
    let mut commands = Vec::new();
    let mut in_sh = false;
    let mut pending = String::new();
    for line in markdown.lines() {
        let trimmed = line.trim();
        if let Some(fence) = trimmed.strip_prefix("```") {
            in_sh = !in_sh && fence.trim() == "sh";
            continue;
        }
        if !in_sh || trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if !pending.is_empty() {
            pending.push(' ');
        }
        pending.push_str(trimmed.trim_end_matches('\\').trim());
        if !trimmed.ends_with('\\') {
            commands.push(std::mem::take(&mut pending));
        }
    }
    assert!(pending.is_empty(), "unterminated continuation: {pending}");
    commands
}

/// A small POSIX-style word splitter: whitespace separates words, single and
/// double quotes group, `#` starts a comment, and a redirection (`>`, `2>`)
/// or pipe ends the jumpcut arguments.
fn words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    for character in command.chars() {
        match (quote, character) {
            (Some(open), close) if open == close => quote = None,
            (Some(_), other) => word.push(other),
            (None, '\'' | '"') => {
                quote = Some(character);
                in_word = true;
            }
            (None, '#') if !in_word => break,
            (None, '>' | '|') => {
                if word.chars().all(|digit| digit.is_ascii_digit()) {
                    word.clear();
                    in_word = false;
                }
                break;
            }
            (None, space) if space.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            (None, other) => {
                word.push(other);
                in_word = true;
            }
        }
    }
    assert!(quote.is_none(), "unterminated quote in {command}");
    if in_word {
        words.push(word);
    }
    words
}

#[test]
fn word_splitter_handles_quotes_redirects_and_comments() {
    assert_eq!(
        words("jumpcut 'my file.mp4' --margin \"0.1s,0.2s\" > out.json"),
        ["jumpcut", "my file.mp4", "--margin", "0.1s,0.2s"]
    );
    assert_eq!(
        words("jumpcut a.mp4 --json 2> log | head"),
        ["jumpcut", "a.mp4", "--json"]
    );
    assert_eq!(words("jumpcut a.mp4 # trailing note"), ["jumpcut", "a.mp4"]);
}

#[test]
fn every_readme_command_parses() {
    let mut checked = 0;
    for name in READMES {
        let found = commands(&readme(name));
        assert!(found.len() >= 20, "only {} commands found", found.len());
        for command in found {
            let argv = words(&command);
            match argv[0].as_str() {
                "ffmpeg" | "ffprobe" => continue,
                "jumpcut" => (),
                tool => panic!("undocumented test setup for `{tool}` in `{command}`"),
            }
            match Cli::try_parse_from(&argv) {
                Ok(_) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::DisplayVersion | ErrorKind::DisplayHelp
                    ) => {}
                Err(error) => panic!("`{command}` does not parse:\n{error}"),
            }
            checked += 1;
        }
    }
    assert!(checked >= 40, "{checked} commands checked");
}

fn run(directory: &Path, tool: &str, args: &[impl AsRef<std::ffi::OsStr>]) -> Vec<u8> {
    let mut command = Command::new(tool);
    command.current_dir(directory).args(args);
    let result = subprocess::output(&mut command).unwrap();
    assert!(
        result.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    result.stdout
}

fn doc_media(path: &Path) {
    let tone = "aevalsrc='0.5*sin(2*PI*440*t)*lt(mod(t,2),1)':s=16000:d=3";
    run(
        path,
        "ffmpeg",
        &["-v", "error", "-f", "lavfi", "-i", tone, "episode.wav"],
    );
    run(
        path,
        "ffmpeg",
        &[
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=size=32x32:rate=25:duration=3",
            "-i",
            "episode.wav",
            "-c:v",
            "libx264",
            "-c:a",
            "aac",
            "input.mp4",
        ],
    );
    for name in ["live.mp4", "interview.mp4", "entrevista.mp4"] {
        std::fs::copy(path.join("input.mp4"), path.join(name)).unwrap();
    }
    for name in ["episodio.wav", "host.wav", "guest.wav"] {
        std::fs::copy(path.join("episode.wav"), path.join(name)).unwrap();
    }
    // The documented punchline is at 12:04. Use a tiny 2 fps video
    // with a tone only at the beginning so both review renders are valid.
    run(
        path,
        "ffmpeg",
        &[
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=size=16x16:rate=2:duration=730",
            "-f",
            "lavfi",
            "-i",
            "aevalsrc='0.5*sin(2*PI*440*t)*lt(t,2)':s=8000:d=730",
            "-c:v",
            "libx264",
            "-c:a",
            "aac",
            "talk.mp4",
        ],
    );
    std::fs::copy(path.join("talk.mp4"), path.join("palestra.mp4")).unwrap();
}

fn check_json(path: &Path, recipe: &str, args: &[String], stdout: &str) {
    let Some((_, redirected)) = recipe.split_once(" > ") else {
        return;
    };
    let output = path.join(redirected);
    std::fs::write(&output, stdout).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
    if args.iter().any(|arg| arg == "--export") {
        // The fixture is three seconds long at 25 fps.
        assert_eq!(json["source_duration"], "3/1s", "{recipe}");
        assert!(json["edits"].is_array(), "{recipe}");
        return;
    }
    assert_eq!(json["sample_rate"], 16_000, "{recipe}");
    assert_eq!(
        json.get("frames").is_none(),
        args.iter().any(|arg| arg == "--compact")
    );
    if args.iter().any(|arg| arg == "--window") {
        // Three seconds at one measurement per 20 ms yields 150 frames.
        // The last starts at 149 * 20 ms and measures just 10 ms.
        let frames = json["frames"].as_array().unwrap();
        assert_eq!(frames.len(), 150, "{recipe}");
        assert_eq!(
            frames[149]["start"],
            serde_json::json!({"num":149,"den":50})
        );
        assert_eq!(
            frames[149]["duration"],
            serde_json::json!({"num":1,"den":50})
        );
        assert_eq!(
            frames[149]["window_duration"],
            serde_json::json!({"num":1,"den":100})
        );
    }
}

#[test]
fn both_readmes_run_their_media_recipes() {
    for name in READMES {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        let recipes = commands(&readme(name));
        let mut fixture_ready = false;
        for recipe in recipes {
            let args = words(&recipe);
            let (tool, args) = args.split_first().unwrap();
            if matches!(tool.as_str(), "ffmpeg" | "ffprobe") && args == ["-version"] {
                let stdout = run(path, tool, args);
                assert!(
                    std::str::from_utf8(&stdout)
                        .unwrap()
                        .starts_with(&format!("{tool} version "))
                );
                continue;
            }
            if tool == "jumpcut"
                && matches!(args, [flag] if flag == "--version" || flag == "--help")
            {
                let stdout = run(path, env!("CARGO_BIN_EXE_jumpcut"), args);
                let stdout = std::str::from_utf8(&stdout).unwrap();
                if args == ["--version"] {
                    assert_eq!(
                        stdout.trim(),
                        concat!("jumpcut ", env!("CARGO_PKG_VERSION"))
                    );
                } else {
                    assert!(stdout.contains("Usage: jumpcut"), "{stdout}");
                }
                continue;
            }
            if !fixture_ready {
                doc_media(path);
                fixture_ready = true;
            }
            if tool == "ffmpeg" {
                run(path, tool, args);
                let stdout = run(
                    path,
                    "ffprobe",
                    &["-v", "error", "-show_streams", "-of", "json", "podcast.m4a"],
                );
                let json: serde_json::Value = serde_json::from_slice(&stdout).unwrap();
                // The recipe maps one WAV stream per input into the M4A.
                assert_eq!(json["streams"].as_array().unwrap().len(), 2);
                continue;
            }
            assert_eq!(tool, "jumpcut", "unsupported recipe: {recipe}");
            let stdout = run(path, env!("CARGO_BIN_EXE_jumpcut"), args);
            let stdout = std::str::from_utf8(&stdout).unwrap();
            if args.first().is_some_and(|arg| arg == "timecode") {
                // SMPTE drop-frame skips labels ;00 and ;01 at minute one.
                assert_eq!(stdout.trim(), "00:01:00;02");
            }
            if args.first().is_some_and(|arg| arg == "probe") {
                // The generated color source has 75 frames at 25 fps.
                if args.iter().any(|arg| arg == "--json") {
                    let json: serde_json::Value = serde_json::from_str(stdout).unwrap();
                    assert_eq!(json["duration"], serde_json::json!({"num":3,"den":1}));
                } else {
                    assert!(stdout.contains("duration: 3.000 s"), "{stdout}");
                }
            }
            if args.iter().any(|arg| arg == "--preview") {
                assert!(stdout.contains("loudness: "), "{recipe}: {stdout}");
            }
            check_json(path, &recipe, args, stdout);
            if let Some([_, output]) = args.windows(2).find(|pair| pair[0] == "-o") {
                assert!(
                    std::fs::metadata(path.join(output)).unwrap().len() > 0,
                    "{recipe}"
                );
            }
        }
    }
}
