//! Regression tests for the repository configuration fixed in milestone 5.
//!
//! These guard the cross-platform formatting and documentation problems that
//! cannot be observed from the library API alone.

use std::path::{Path, PathBuf};

fn workspace_file(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(name)
}

fn read(name: &str) -> String {
    std::fs::read_to_string(workspace_file(name))
        .unwrap_or_else(|error| panic!("could not read {name}: {error}"))
}

#[test]
fn gitattributes_normalises_text_and_leaves_media_binary() {
    let attributes = read(".gitattributes");
    assert!(
        attributes
            .lines()
            .any(|line| line.trim() == "* text=auto eol=lf"),
        "text files must be normalised to LF on every platform"
    );
    for pattern in ["*.mp4", "*.mov", "*.wav", "*.png", "*.zip"] {
        assert!(
            attributes
                .lines()
                .any(|line| line.starts_with(pattern) && line.contains("binary")),
            "{pattern} must be treated as binary"
        );
    }
}

#[test]
fn ci_uses_per_os_ffmpeg_and_the_release_test_gate() {
    let ci = read(".github/workflows/ci.yml");
    assert!(ci.contains("on:\n  push:\n  pull_request:\n  workflow_dispatch:"));
    assert!(ci.contains("os: [ubuntu-latest, windows-latest, macos-latest]"));
    for os in ["Linux", "macOS", "Windows"] {
        assert!(
            ci.contains(&format!("Install ffmpeg ({os})")),
            "missing {os} ffmpeg install step"
        );
    }
    let guide = read("CONTRIBUTING.md");
    for block in guide.split("```sh\n").skip(1) {
        let (commands, _) = block.split_once("```").expect("closed shell block");
        for command in commands.lines().filter(|line| !line.is_empty()) {
            assert!(
                ci.lines()
                    .any(|line| line.trim() == format!("run: {command}")),
                "CONTRIBUTING command is missing from CI: {command}"
            );
        }
    }
    for command in [
        "cargo build --workspace --locked",
        "cargo check --workspace --all-targets --locked",
        "cargo fmt --all -- --check",
        "cargo clippy --workspace --all-targets --locked -- -D warnings",
        "cargo test --workspace --release --locked",
        "cargo bench --locked -p jumpcut-core --bench analysis -- --test",
    ] {
        assert!(guide.lines().any(|line| line == command), "{command}");
    }
    assert!(!ci.contains("RUSTFLAGS: -Dwarnings"));
}

#[test]
fn readme_examples_use_commands_that_actually_run() {
    let english = read("README.md");
    let portuguese = read("README.pt-BR.md");
    for text in [&english, &portuguese] {
        assert!(text.contains("-c aac podcast.m4a"));
        assert!(!text.contains("-c copy podcast.m4a"));
        assert!(text.contains("FFVideoFormatRateUndefined"));
    }
    assert!(!english.contains("force them on other NTSC rates"));
    assert!(!portuguese.contains("force-os em outras taxas NTSC"));
}
