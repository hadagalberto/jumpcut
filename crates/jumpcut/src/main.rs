//! Command-line entry point for jumpcut.

#![warn(clippy::pedantic)]
#![deny(unsafe_code)]

use std::process::ExitCode;

use clap::Parser;
use jumpcut::{Cli, is_broken_pipe, run};

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        // `jumpcut analyze x --json | head`: the reader went away, which is
        // not an error worth reporting.
        Err(error) if is_broken_pipe(&error) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error:?}");
            ExitCode::FAILURE
        }
    }
}
