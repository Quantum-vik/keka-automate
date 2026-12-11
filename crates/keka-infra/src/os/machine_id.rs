//! This machine's id, read from the same OS source as 1.0.24's `license._raw_machine_id`, so it
//! hashes to the same [`MachineId`] and machine-locked keys keep working.

use keka_domain::license::MachineId;

/// This machine's fingerprint; `None` when the OS id can't be read.
#[must_use]
pub fn read_machine_id() -> Option<MachineId> {
    MachineId::from_raw_os_id(&read_raw_machine_id().unwrap_or_default())
}

#[cfg(not(any(target_os = "macos", windows)))]
fn read_raw_machine_id() -> Option<String> {
    use std::path::Path;
    read_first_id_file(&[
        Path::new("/etc/machine-id"),
        Path::new("/var/lib/dbus/machine-id"),
    ])
}

// ponytail: no 10 s timeout as in 1.0.24; add one if `ioreg` is ever seen to hang.
#[cfg(target_os = "macos")]
fn read_raw_machine_id() -> Option<String> {
    let output = std::process::Command::new("ioreg")
        .args(["-rd1", "-c", "IOPlatformExpertDevice"])
        .output()
        .ok()?;
    parse_ioreg_platform_uuid(&String::from_utf8(output.stdout).ok()?)
}

#[cfg(windows)]
fn read_raw_machine_id() -> Option<String> {
    windows_registry::LOCAL_MACHINE
        .open(r"SOFTWARE\Microsoft\Cryptography")
        .and_then(|cryptography_key| cryptography_key.get_string("MachineGuid"))
        .ok()
}

/// The trimmed text of the first id file that exists and isn't blank.
#[cfg(any(not(any(target_os = "macos", windows)), test))]
fn read_first_id_file(paths: &[&std::path::Path]) -> Option<String> {
    paths.iter().find_map(|path| {
        let text = std::fs::read_to_string(path).ok()?;
        Some(text.trim().to_owned()).filter(|id| !id.is_empty())
    })
}

/// The last quoted value on `ioreg`'s first `IOPlatformUUID` line.
#[cfg(any(target_os = "macos", test))]
fn parse_ioreg_platform_uuid(ioreg_output: &str) -> Option<String> {
    let line = ioreg_output
        .lines()
        .find(|line| line.contains("IOPlatformUUID"))?;
    line.rsplit('"').nth(1).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn first_non_blank_id_file_wins() {
        let dir = tempfile::TempDir::new().unwrap();
        let (blank, dbus, missing) = (
            dir.path().join("blank"),
            dir.path().join("dbus"),
            dir.path().join("missing"),
        );
        fs::write(&blank, " \n").unwrap();
        fs::write(&dbus, "0123abcd\n").unwrap();
        assert_eq!(
            read_first_id_file(&[&missing, &blank, &dbus]).as_deref(),
            Some("0123abcd")
        );
        assert_eq!(read_first_id_file(&[&missing, &blank]), None);
    }

    #[test]
    fn platform_uuid_is_parsed_from_ioreg_output() {
        let ioreg_output = "+-o J314sAP  <class IOPlatformExpertDevice>\n    {\n      \
                            \"IOPlatformSerialNumber\" = \"C02XXXX\"\n      \
                            \"IOPlatformUUID\" = \"00000000-FAKE-0000-0000-000000000000\"\n    }\n";
        assert_eq!(
            parse_ioreg_platform_uuid(ioreg_output).as_deref(),
            Some("00000000-FAKE-0000-0000-000000000000")
        );
        assert_eq!(parse_ioreg_platform_uuid("no uuid here\n"), None);
    }
}
