//! The project vault as the app uses it: sealing a file from a checkout into
//! the `project.vault.file.save` payload, and the Vault page's wording.
//! Plaintext is read and encrypted here and never leaves this module.

use crate::present::relative_time;
use autopilot_contracts::project_vault::{
    encrypt_project_vault_file, project_vault_path_error, ProjectVaultFileRef,
    ProjectVaultFileView, RepositoryLocalSource, PROJECT_VAULT_MAX_FILE_BYTES,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::Path;
use zeroize::Zeroize;

use super::vault_scan::size_label;

pub const NO_VAULT_KEY: &str = "This computer has no vault key yet. Open Settings → Security and create or restore the vault, then store the files from the project's Vault page.";

#[cfg(unix)]
fn mode_of(meta: &std::fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o777
}

#[cfg(not(unix))]
fn mode_of(_: &std::fs::Metadata) -> u32 {
    0o600
}

/// Read `path` inside the checkout at `root`, encrypt it under the vault key
/// for this project, repository and path, and build the save command's
/// payload: ciphertext and metadata only.
pub fn save_payload(
    vault_key: &str,
    project_id: &str,
    repo_id: &str,
    root: &Path,
    path: &str,
    machine_id: Option<&str>,
) -> Result<Value, String> {
    if let Some(error) = project_vault_path_error(path) {
        return Err(format!("{path}: {error}."));
    }
    let file = root.join(path);
    let meta = std::fs::symlink_metadata(&file)
        .map_err(|_| format!("{path} is no longer in {}.", root.display()))?;
    if !meta.is_file() {
        return Err(format!("{path} is not a regular file."));
    }
    if meta.len() > PROJECT_VAULT_MAX_FILE_BYTES as u64 {
        return Err(format!(
            "{path} is over {} KB, the most the vault stores for one file.",
            PROJECT_VAULT_MAX_FILE_BYTES / 1024
        ));
    }
    let mut bytes =
        std::fs::read(&file).map_err(|error| format!("{path} could not be read: {error}."))?;
    let sha256: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let size = bytes.len();
    let sealed = encrypt_project_vault_file(
        vault_key,
        &bytes,
        ProjectVaultFileRef {
            project_id,
            repo_id,
            path,
        },
    );
    bytes.zeroize();
    let ciphertext = sealed.map_err(|error| format!("{path}: {error}."))?;
    let mut payload = json!({
        "projectId": project_id,
        "repoId": repo_id,
        "path": path,
        "ciphertext": ciphertext,
        "size": size,
        "sha256": sha256,
        "mode": mode_of(&meta),
    });
    if let Some(machine_id) = machine_id {
        payload["sourceMachineId"] = json!(machine_id);
    }
    Ok(payload)
}

pub fn remove_payload(project_id: &str, file_id: &str) -> Value {
    json!({ "projectId": project_id, "fileId": file_id })
}

pub fn link_checkout_payload(
    project_id: &str,
    repo_id: &str,
    path: &str,
    machine_id: &str,
) -> Value {
    json!({
        "projectId": project_id,
        "repoId": repo_id,
        "localCheckout": { "path": path, "machineId": machine_id },
    })
}

/// `Checkout on Sjaak's MacBook Pro`, for a repository's row.
pub fn local_sources_line(sources: &[RepositoryLocalSource]) -> Option<String> {
    let names: Vec<&str> = sources
        .iter()
        .map(|source| {
            source
                .computer_name
                .as_deref()
                .unwrap_or("another computer")
        })
        .collect();
    (!names.is_empty()).then(|| format!("Checkout on {}", names.join(", ")))
}

/// Where this computer has `repo_id` checked out, if it said so.
pub fn checkout_here<'a>(
    sources: &'a [RepositoryLocalSource],
    repo_id: &str,
    machine_id: Option<&str>,
) -> Option<&'a RepositoryLocalSource> {
    let machine_id = machine_id?;
    sources
        .iter()
        .find(|source| source.repo_id == repo_id && source.machine_id == machine_id)
}

/// `web · 1.2 KB · from Sjaak's MacBook Pro · updated 2h ago`.
pub fn file_line(file: &ProjectVaultFileView, now: i64) -> String {
    format!(
        "{} · {} · from {} · updated {}",
        file.repo_name,
        size_label(file.size.max(0) as u64),
        file.source_computer
            .as_deref()
            .unwrap_or("an unknown computer"),
        relative_time(&file.updated_at, now),
    )
}

/// The banner after the ticked files were sent: how many are stored, and
/// each one that was not, with the reason.
pub fn stored_note(stored: usize, failures: &[String]) -> String {
    let files = |count: usize| format!("{count} file{}", if count == 1 { "" } else { "s" });
    match (stored, failures.is_empty()) {
        (_, true) => format!("Stored {} in the project vault.", files(stored)),
        (0, false) => format!("No file was stored in the vault. {}", failures.join(" ")),
        (_, false) => format!(
            "Stored {} in the project vault; {} could not be stored. {}",
            files(stored),
            files(failures.len()),
            failures.join(" ")
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::super::checkout::testing::TempDir;
    use super::*;
    use autopilot_contracts::harness_credentials::{create_vault_key, CredentialCiphertext};
    use autopilot_contracts::project_vault::decrypt_project_vault_file;

    #[test]
    fn a_file_is_sealed_for_its_project_repository_and_path_with_its_metadata() {
        let dir = TempDir::new("vault-seal");
        std::fs::create_dir_all(dir.path().join("apps/web")).unwrap();
        let file = dir.path().join("apps/web/.env.local");
        std::fs::write(&file, b"API_KEY=sk-live-1234567890\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
        }
        let key = create_vault_key().unwrap();
        let payload = save_payload(
            &key,
            "proj_1",
            "repo_1",
            dir.path(),
            "apps/web/.env.local",
            Some("mach_1"),
        )
        .unwrap();
        assert_eq!(payload["projectId"], "proj_1");
        assert_eq!(payload["repoId"], "repo_1");
        assert_eq!(payload["path"], "apps/web/.env.local");
        assert_eq!(payload["size"], 27);
        assert_eq!(payload["sourceMachineId"], "mach_1");
        #[cfg(unix)]
        assert_eq!(payload["mode"], 0o640);
        let sha256 = payload["sha256"].as_str().unwrap();
        assert!(
            sha256.len() == 64
                && sha256
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        // Nothing but ciphertext and metadata travels.
        let sent = payload.to_string();
        assert!(!sent.contains("sk-live"));
        let keys: Vec<&str> = payload
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "projectId",
                "repoId",
                "path",
                "ciphertext",
                "size",
                "sha256",
                "mode",
                "sourceMachineId"
            ]
        );

        let ciphertext: CredentialCiphertext =
            serde_json::from_value(payload["ciphertext"].clone()).unwrap();
        let stored = ProjectVaultFileRef {
            project_id: "proj_1",
            repo_id: "repo_1",
            path: "apps/web/.env.local",
        };
        assert_eq!(
            decrypt_project_vault_file(&key, &ciphertext, stored).unwrap(),
            b"API_KEY=sk-live-1234567890\n"
        );
        let moved = ProjectVaultFileRef {
            path: ".env",
            ..stored
        };
        assert!(decrypt_project_vault_file(&key, &ciphertext, moved).is_err());
    }

    #[test]
    fn a_file_that_cannot_be_stored_says_why() {
        let dir = TempDir::new("vault-refuse");
        let key = create_vault_key().unwrap();
        let seal = |path: &str| save_payload(&key, "p", "r", dir.path(), path, None).unwrap_err();
        assert_eq!(
            seal("../.env"),
            "../.env: A vault path cannot contain empty, `.` or `..` segments."
        );
        assert_eq!(
            seal(".git/config"),
            ".git/config: A vault file cannot live inside .git."
        );
        assert!(seal(".env").starts_with(".env is no longer in "));
        std::fs::write(dir.path().join("empty.env"), b"").unwrap();
        assert_eq!(
            seal("empty.env"),
            "empty.env: a vault file cannot be empty."
        );
        std::fs::write(
            dir.path().join("big.pem"),
            vec![b'x'; PROJECT_VAULT_MAX_FILE_BYTES + 1],
        )
        .unwrap();
        assert_eq!(
            seal("big.pem"),
            "big.pem is over 256 KB, the most the vault stores for one file."
        );
        std::fs::create_dir(dir.path().join("folder.key")).unwrap();
        assert_eq!(seal("folder.key"), "folder.key is not a regular file.");
    }

    #[test]
    fn the_page_names_the_computer_a_checkout_and_a_file_came_from() {
        let source = |machine: &str, name: Option<&str>| RepositoryLocalSource {
            repo_id: "repo_1".into(),
            machine_id: machine.into(),
            computer_name: name.map(str::to_owned),
            path: "/Users/me/app".into(),
        };
        let sources = [
            source("mach_1", Some("Sjaak's MacBook Pro")),
            source("mach_2", None),
        ];
        assert_eq!(
            local_sources_line(&sources).as_deref(),
            Some("Checkout on Sjaak's MacBook Pro, another computer")
        );
        assert_eq!(local_sources_line(&[]), None);
        assert_eq!(
            checkout_here(&sources, "repo_1", Some("mach_2")).map(|s| s.machine_id.as_str()),
            Some("mach_2")
        );
        assert!(checkout_here(&sources, "repo_2", Some("mach_1")).is_none());
        assert!(checkout_here(&sources, "repo_1", None).is_none());

        let file = ProjectVaultFileView {
            id: "pvf_1".into(),
            repo_id: "repo_1".into(),
            repo_name: "web".into(),
            path: ".env".into(),
            size: 1536,
            sha256: String::new(),
            mode: 0o600,
            source_machine_id: Some("mach_1".into()),
            source_computer: Some("Sjaak's MacBook Pro".into()),
            created_at: "2026-11-18T10:00:00.000Z".into(),
            updated_at: "2026-11-18T10:00:00.000Z".into(),
        };
        let now = crate::present::parse_iso_seconds("2026-11-18T12:00:00.000Z").unwrap();
        assert_eq!(
            file_line(&file, now),
            "web · 1.5 KB · from Sjaak's MacBook Pro · updated 2h ago"
        );
    }

    #[test]
    fn the_result_of_storing_names_what_was_left_out() {
        assert_eq!(stored_note(2, &[]), "Stored 2 files in the project vault.");
        assert_eq!(stored_note(1, &[]), "Stored 1 file in the project vault.");
        assert_eq!(
            stored_note(1, &[".env.local: too big.".to_owned()]),
            "Stored 1 file in the project vault; 1 file could not be stored. .env.local: too big."
        );
        assert_eq!(
            stored_note(0, &["x.".to_owned()]),
            "No file was stored in the vault. x."
        );
    }
}
