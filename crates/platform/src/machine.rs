//! This machine's identity for Settings.
//!
//! The native app and a worker on the same computer hold separate keys, so the
//! control plane needs one more fact to show them as one computer: a machine id
//! both report. It is derived with the contracts' `machine_id_from_raw` (a
//! hash of the OS hardware id, so the raw id never leaves the machine), and
//! both clients read it here.

use std::process::Command;

/// `mach_` + the first 20 hex digits of SHA-256 over the normalised raw id;
/// the contracts' derivation, shared with the worker.
pub use autopilot_contracts::computers::machine_id_from_raw;

/// macOS `IOPlatformUUID` from `ioreg` output.
pub fn parse_ioreg_platform_uuid(output: &str) -> Option<String> {
    let line = output
        .lines()
        .find(|line| line.contains("\"IOPlatformUUID\""))?;
    let value = line.split('=').nth(1)?.trim().trim_matches('"').trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// Windows `MachineGuid` from `reg query HKLM\SOFTWARE\Microsoft\Cryptography /v MachineGuid`.
pub fn parse_reg_machine_guid(output: &str) -> Option<String> {
    let line = output.lines().find(|line| line.trim_start().starts_with("MachineGuid"))?;
    let value = line.split("REG_SZ").nth(1)?.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn command_output(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn raw_machine_id() -> Option<String> {
    if cfg!(target_os = "macos") {
        return command_output("ioreg", &["-rd1", "-c", "IOPlatformExpertDevice"])
            .and_then(|output| parse_ioreg_platform_uuid(&output));
    }
    if cfg!(target_os = "windows") {
        return command_output("reg", &["query", r"HKLM\SOFTWARE\Microsoft\Cryptography", "/v", "MachineGuid"])
            .and_then(|output| parse_reg_machine_guid(&output));
    }
    ["/etc/machine-id", "/var/lib/dbus/machine-id"]
        .iter()
        .find_map(|path| std::fs::read_to_string(path).ok())
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// The id this app reports; `None` when the OS gives no stable hardware id.
pub fn machine_id() -> Option<String> {
    raw_machine_id().and_then(|raw| machine_id_from_raw(&raw))
}

/// The host name, as a worker on this machine reports it.
pub fn host_name() -> Option<String> {
    command_output("hostname", &[])
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// "Sjaak's MacBook Pro" on macOS; the short host name elsewhere.
pub fn computer_name() -> Option<String> {
    if cfg!(target_os = "macos") {
        if let Some(name) = command_output("scutil", &["--get", "ComputerName"])
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
        {
            return Some(name.chars().take(120).collect());
        }
    }
    host_name().and_then(|host| host.split('.').next().map(str::to_owned))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_machine_id_matches_the_contract_vector() {
        // Same vector as `machineIdFromRaw` in packages/contracts/src/computers.test.ts.
        let raw = "6F1C2A5E-0B9D-4C8E-9F3A-2D7E1B4C5A60";
        assert_eq!(
            machine_id_from_raw(raw).as_deref(),
            Some("mach_822afc3128d4558f09f2")
        );
        assert_eq!(
            machine_id_from_raw(&format!(" {}\n", raw.to_lowercase())).as_deref(),
            Some("mach_822afc3128d4558f09f2")
        );
        assert_eq!(machine_id_from_raw("  "), None);
    }

    #[test]
    fn the_platform_uuid_is_read_from_ioreg_output() {
        let output = "+-o J316sAP  <class IOPlatformExpertDevice>\n    {\n      \"IOPlatformSerialNumber\" = \"XXXX\"\n      \"IOPlatformUUID\" = \"6F1C2A5E-0B9D-4C8E-9F3A-2D7E1B4C5A60\"\n    }";
        assert_eq!(
            parse_ioreg_platform_uuid(output).as_deref(),
            Some("6F1C2A5E-0B9D-4C8E-9F3A-2D7E1B4C5A60")
        );
        assert_eq!(parse_ioreg_platform_uuid("nothing"), None);
    }

    #[test]
    fn the_machine_guid_is_read_from_reg_output() {
        let output = "\r\nHKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Cryptography\r\n    MachineGuid    REG_SZ    6f1c2a5e-0b9d-4c8e-9f3a-2d7e1b4c5a60\r\n\r\n";
        assert_eq!(
            parse_reg_machine_guid(output).as_deref(),
            Some("6f1c2a5e-0b9d-4c8e-9f3a-2d7e1b4c5a60")
        );
        assert_eq!(parse_reg_machine_guid("ERROR: The system was unable to find the specified registry key or value."), None);
    }
}
