//! Shared test-only command runner. The process implementation is private
//! to the library and is compiled here without expanding its public API.
#![allow(dead_code, reason = "each test binary uses a different subset")]

#[path = "../../src/process.rs"]
mod process;

#[allow(
    unused_imports,
    reason = "the broken-pipe test uses the streaming form"
)]
pub(crate) use process::{DIAGNOSTIC_LIMIT, Deadline, drain};

pub(crate) use std::time::Duration;
use std::{io, process::Command, process::Output};

pub(crate) const TEST_TIMEOUT: Duration = Duration::from_secs(90);

pub(crate) fn output(command: &mut Command) -> io::Result<Output> {
    let result = process::capture(command, TEST_TIMEOUT, process::METADATA_LIMIT)?;
    if result.stdout.truncated {
        return Err(io::Error::other("test command exceeded its stdout limit"));
    }
    Ok(Output {
        status: result.status,
        stdout: result.stdout.bytes,
        stderr: result.stderr.bytes,
    })
}
