//! Improvement item 5: every `jumpcut` command in the READMEs must parse.
//!
//! The commands are taken from the `sh` code blocks of `README.md` and
//! `README.pt-BR.md`, so a documented flag that the CLI does not accept (as
//! `jumpcut input.mp4 --auto --json` once was) fails this test.

use clap::Parser;
use clap::error::ErrorKind;
use jumpcut::Cli;

/// `jumpcut` command lines from the `sh` fences of a Markdown document, with
/// `\` continuations joined.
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
        if !in_sh {
            continue;
        }
        if !pending.is_empty() {
            pending.push(' ');
            pending.push_str(trimmed.trim_end_matches('\\').trim());
        } else if trimmed.starts_with("jumpcut") {
            pending.push_str(trimmed.trim_end_matches('\\').trim());
        } else {
            continue;
        }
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
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let mut checked = 0;
    for name in ["README.md", "README.pt-BR.md"] {
        let path = format!("{root}/{name}");
        let markdown =
            std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{path}: {error}"));
        let found = commands(&markdown);
        assert!(
            found.len() >= 20,
            "only {} commands found in {name}",
            found.len()
        );
        for command in found {
            let argv = words(&command);
            match Cli::try_parse_from(&argv) {
                Ok(_) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::DisplayVersion | ErrorKind::DisplayHelp
                    ) => {}
                Err(error) => panic!("{name}: `{command}` does not parse:\n{error}"),
            }
            checked += 1;
        }
    }
    assert!(checked >= 40, "{checked} commands checked");
}
