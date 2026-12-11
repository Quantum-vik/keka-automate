//! Auto-Keka 2.0. Parses the command line before any UI starts, so timer runs never need a display.

mod cli;
mod logging;
mod ui;

use std::process::ExitCode;

use clap::Parser as _;

fn main() -> ExitCode {
    if let Some(exit_code) = cli::run(&cli::Cli::parse()) {
        return exit_code;
    }
    ui::run();
    ExitCode::SUCCESS
}
