use std::fs;
use std::process::Command;

use tempfile::TempDir;

// Only runs that stop before any notification or network: the data folder is an empty temp folder.
#[test]
fn command_line_runs_exit_with_1_0_24s_codes() {
    let home = TempDir::new().unwrap();
    let appimage = home.path().join("Auto-Keka.AppImage");
    fs::write(&appimage, "").unwrap();
    let appimage_text = appimage.to_string_lossy().into_owned();
    let version_line = format!("Auto-Keka {}\n", env!("CARGO_PKG_VERSION"));
    let cases: [(&str, &[&str], u8, Option<&str>); 13] = [
        ("version", &["-v"], 0, Some(&version_line)),
        ("help", &["--help"], 0, None),
        (
            "app path is the AppImage file",
            &["--app-path"],
            0,
            Some(&format!("{appimage_text}\n")),
        ),
        ("--serve was dropped", &["--serve"], 2, None),
        ("punch needs in or out", &["--punch", "sideways"], 2, None),
        ("positional", &["foo"], 2, None),
        ("unknown flag", &["--bogus"], 2, None),
        (
            "Rune's headless flags reach the window",
            &["--list-scenes"],
            0,
            None,
        ),
        (
            "Rune flag beside a punch",
            &["--punch", "in", "--scheduled", "--list-scenes"],
            2,
            None,
        ),
        (
            "Rune flag beside a positional",
            &["foo", "--list-scenes"],
            2,
            None,
        ),
        (
            "help beside an unknown flag",
            &["--bogus", "--help"],
            2,
            None,
        ),
        ("one run at a time", &["--check", "--punch", "in"], 2, None),
        (
            "punch before setup is retryable",
            &["--punch", "in", "--scheduled"],
            1,
            None,
        ),
    ];
    for (name, args, expected_code, expected_stdout) in cases {
        let output = Command::new(env!("CARGO_BIN_EXE_auto-keka"))
            .args(args)
            .env_clear()
            .env("HOME", home.path())
            .env("XDG_DATA_HOME", home.path())
            .env("APPDATA", home.path())
            .env("APPIMAGE", &appimage)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(i32::from(expected_code)),
            "{name}"
        );
        if let Some(expected_stdout) = expected_stdout {
            assert_eq!(
                String::from_utf8_lossy(&output.stdout),
                expected_stdout,
                "{name}"
            );
        }
    }
}
