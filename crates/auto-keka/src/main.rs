//! Auto-Keka 2.0. Parses the command line before any UI starts, so timer runs never need a display.

mod cli;
mod logging;
mod ui;
mod wiring;

use std::process::ExitCode;

use clap::Parser as _;
use clap::error::ErrorKind;

fn main() -> ExitCode {
    let cli = match cli::Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) if error.kind() == ErrorKind::UnknownArgument && is_rune_tooling_run() => {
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

// Rune's headless flags (`--snap`, `--tree`, …) render the window offscreen, but only when every
// argument is Rune's: Rune answers `--help` itself, and would ignore an Auto-Keka flag it doesn't know.
fn is_rune_tooling_run() -> bool {
    let asks_for_help = std::env::args().any(|arg| arg == "-h" || arg == "--help");
    !asks_for_help && rune::extra_args().is_empty() && rune::is_headless()
}
