//! Renders every scene offscreen with Rune's `--snap`. `RUNE_BLESS=1` rewrites `snapshots/`.

use std::path::Path;
use std::process::Command;

const SNAPSHOTS: [(&str, &str); 12] = [
    ("license", "light"),
    ("setup", "light"),
    ("onboarding", "light"),
    ("onboarding-sign-in", "light"),
    ("onboarding-schedule", "light"),
    ("onboarding-done", "light"),
    ("main", "light"),
    ("main", "dark"),
    ("main-alerts", "light"),
    ("main-alerts", "dark"),
    ("settings", "light"),
    ("settings", "dark"),
];

// The binary must never see the real data folder, even though scenes read no file.
fn auto_keka(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_auto-keka"));
    command
        .env("HOME", home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env("APPDATA", home.join("data"));
    command
}

fn png_size(png: &[u8]) -> Option<(u32, u32)> {
    let header = png.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    let read = |at: usize| Some(u32::from_be_bytes(header.get(at..at + 4)?.try_into().ok()?));
    Some((read(8)?, read(12)?))
}

#[test]
fn every_scene_renders_a_snapshot() {
    let home = tempfile::tempdir().unwrap();
    let scenes = auto_keka(home.path())
        .arg("--list-scenes")
        .output()
        .unwrap();
    let scenes = String::from_utf8(scenes.stdout).unwrap();
    let snapshots_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots");
    let is_blessing = std::env::var("RUNE_BLESS").is_ok_and(|value| value != "0");
    for (scene, theme) in SNAPSHOTS {
        assert!(
            scenes.lines().any(|line| line == scene),
            "{scene} missing; is the binary current?"
        );
        let name = format!("{scene}-{theme}.png");
        let out = if is_blessing {
            snapshots_dir.join(&name)
        } else {
            home.path().join(&name)
        };
        let mut snap = auto_keka(home.path());
        snap.args(["--snap"]).arg(&out).args([
            "--scene", scene, "--theme", theme, "--settle", "--size", "860x760", "--scale", "1",
        ]);
        let checks_cpu = (scene, theme) == ("main", "light");
        if checks_cpu {
            snap.arg("--cpu-boot").arg(home.path().join("cpu"));
        }
        let output = snap.output().unwrap();
        assert!(
            output.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            png_size(&std::fs::read(&out).unwrap()),
            Some((860, 760)),
            "{name}"
        );
        if checks_cpu {
            let report =
                String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
            assert!(
                report.contains("\"over_two\":0"),
                "the CPU painter drifts from the GPU frame: {report}"
            );
        }
        assert!(
            snapshots_dir.join(&name).is_file(),
            "{name} not committed; run with RUNE_BLESS=1"
        );
    }
}
