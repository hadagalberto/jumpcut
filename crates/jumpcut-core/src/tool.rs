//! Discovery of the external `FFmpeg` command-line tools.

use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Locates an executable on `PATH` (or an explicit path) without spawning it.
///
/// This lets the decoder and probe report a clear, actionable error before
/// ffmpeg is invoked, instead of a bare "No such file or directory".
pub fn find(tool: &str) -> Option<PathBuf> {
    let paths = env::var_os("PATH");
    find_in(tool, paths.as_deref(), |_| true)
}

pub(crate) fn find_media_tool(tool: &str) -> Option<PathBuf> {
    let paths = env::var_os("PATH");
    find_in(tool, paths.as_deref(), media_executable)
        .and_then(|path| std::path::absolute(path).ok())
}

fn find_in(
    tool: &str,
    path_variable: Option<&std::ffi::OsStr>,
    allowed: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let direct = Path::new(tool);
    if direct.components().count() > 1 || direct.is_absolute() {
        return (direct.is_file() && allowed(direct)).then(|| direct.to_path_buf());
    }
    for directory in env::split_paths(path_variable?) {
        for name in executable_names(tool) {
            let candidate = directory.join(name);
            if candidate.is_file() && allowed(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(windows)]
fn media_executable(path: &Path) -> bool {
    // Windows launches batch files through cmd.exe, which does not use
    // the literal argument convention for native applications.
    // https://doc.rust-lang.org/std/process/struct.Command.html#method.arg
    path.extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
}

#[cfg(unix)]
fn media_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|metadata| metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(not(any(unix, windows)))]
fn media_executable(_: &Path) -> bool {
    true
}

/// Whether `tool` can be found on `PATH`.
pub fn is_available(tool: &str) -> bool {
    find(tool).is_some()
}

/// Human-readable guidance for a missing `FFmpeg` tool.
pub fn missing_message(tool: &str) -> String {
    format!(
        "`{tool}` was not found in PATH. Install FFmpeg (including ffprobe) \
         and make sure its bin directory is on PATH. See https://ffmpeg.org/download.html"
    )
}

#[cfg(windows)]
fn executable_names(tool: &str) -> Vec<OsString> {
    [".exe", ".bat", ".cmd", ""]
        .iter()
        .map(|extension| OsString::from(format!("{tool}{extension}")))
        .collect()
}

#[cfg(not(windows))]
fn executable_names(tool: &str) -> Vec<OsString> {
    vec![OsString::from(tool)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn finds_an_explicit_executable_path() {
        let directory = tempfile::tempdir().unwrap();
        let name = format!("jumpcut-tool-{}", std::process::id());
        let path = directory.path().join(name);
        std::fs::write(&path, b"not really an executable").unwrap();
        assert_eq!(find(path.to_str().unwrap()), Some(path.clone()));
        assert_eq!(
            find(path.to_str().unwrap()).unwrap().as_os_str(),
            path.as_os_str()
        );
    }

    #[test]
    fn missing_explicit_path_is_reported() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("definitely-not-here");
        assert_eq!(find(missing.to_str().unwrap()), None);
    }

    #[test]
    fn missing_message_names_the_tool() {
        let message = missing_message("ffmpeg");
        assert!(message.contains("ffmpeg"));
        assert!(message.contains("FFmpeg"));
        assert!(!is_available("jumpcut-tool-that-does-not-exist-12345"));
    }

    #[test]
    fn executable_names_cover_the_platform() {
        let names = executable_names("ffmpeg");
        assert!(
            names
                .iter()
                .any(|name| name == OsStr::new("ffmpeg") || name == OsStr::new("ffmpeg.exe"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn media_lookup_skips_batch_wrappers_on_path() {
        let directory = tempfile::tempdir().unwrap();
        let first = directory.path().join("first");
        let second = directory.path().join("second");
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&second).unwrap();
        let wrapper = first.join("ffmpeg.cmd");
        let binary = second.join("ffmpeg.exe");
        // These fixtures are inert. The native-argument boundary must
        // select the .exe path without trying to run the batch wrapper.
        // https://doc.rust-lang.org/std/process/struct.Command.html#method.arg
        std::fs::write(&wrapper, b"test wrapper").unwrap();
        let path = env::join_paths([first.as_path(), second.as_path()]).unwrap();
        assert_eq!(find_in("ffmpeg", Some(&path), media_executable), None);
        std::fs::write(&binary, b"test executable").unwrap();
        assert_eq!(
            find_in("ffmpeg", Some(&path), media_executable),
            Some(binary)
        );
    }

    #[cfg(unix)]
    #[test]
    fn media_lookup_skips_non_executable_path_entries() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("ffmpeg");
        std::fs::write(&file, b"test executable").unwrap();
        let path = env::join_paths([directory.path()]).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(find_in("ffmpeg", Some(&path), media_executable), None);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(find_in("ffmpeg", Some(&path), media_executable), Some(file));
    }
}
