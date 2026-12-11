//! Auto-Keka 2.0: the binary. Parses the command line before any UI starts, so timer runs
//! (`--punch`, `--check`) never need a display; with no arguments it opens the window.

mod ui;

use std::process::ExitCode;

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some("--version" | "-v") => print_version(),
        Some("--machine-id") => print_machine_id(),
        Some(flag @ ("--punch" | "--check" | "--app-path" | "--help" | "-h" | "--serve")) => {
            eprintln!("Auto-Keka: {flag} is not yet implemented in 2.0");
            return ExitCode::FAILURE;
        }
        // 1.0.24 exits 2 on an unknown option rather than opening the window.
        Some(flag) if flag.starts_with('-') => {
            eprintln!("unknown option: {flag}");
            return ExitCode::from(2);
        }
        _ => ui::run(),
    }
    ExitCode::SUCCESS
}

#[allow(clippy::print_stdout, reason = "CLI output")]
fn print_version() {
    println!("Auto-Keka {}", env!("CARGO_PKG_VERSION"));
}

/// What a buyer sends the seller to get a key that only unlocks this machine; 1.0.24's output.
#[allow(clippy::print_stdout, reason = "CLI output")]
fn print_machine_id() {
    match keka_infra::os::machine_id::read_machine_id() {
        Some(id) => println!("{id}"),
        None => println!("unavailable on this machine"),
    }
}
