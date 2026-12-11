//! Auto-Keka 2.0. Parses the command line before any UI starts, so timer runs never need a display.

mod cli;
mod logging;
mod ui;

use std::process::ExitCode;

use clap::Parser as _;
use clap::error::ErrorKind;

fn main() -> ExitCode {
    let cli = match cli::Cli::try_parse() {
        Ok(cli) => cli,
        // Rune's own headless flags (`--snap`, `--tree`, …) render the window offscreen.
        Err(error) if error.kind() == ErrorKind::UnknownArgument && rune::is_headless() => {
            ui::run();
            return ExitCode::SUCCESS;
        }
        Err(error) => error.exit(),
    };
    if let Some(exit_code) = cli::run(&cli) {
        return exit_code;
    }
    ui::run();
    ExitCode::SUCCESS
}
