//! The project vault (`project-vault.ts`): local configuration files a
//! checkout needs but its repository does not hold.
//!
//! The native app encrypts each file under the install vault key and uploads
//! ciphertext only. The AAD binds a ciphertext to one project, repository and
//! path, so it cannot be replayed somewhere else.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use zeroize::Zeroize;

use crate::harness_credentials::{decrypt_credential_with_aad, encrypt_harness_credential_with_aad, CredentialCiphertext};
use crate::{contract, view};

pub const PROJECT_VAULT_AAD: &str = "autopilot.project-vault-file.v1";
pub const PROJECT_VAULT_MAX_FILE_BYTES: usize = 256 * 1024;
pub const PROJECT_VAULT_MAX_TOTAL_BYTES: usize = 4 * 1024 * 1024;
pub const PROJECT_VAULT_MAX_FILES: usize = 200;
pub const PROJECT_VAULT_MAX_PATH: usize = 1024;

/// A checkout of a repository on one computer; the control plane records the path and never opens it.
#[contract(derive(Eq))]
pub struct LocalCheckoutInput {
    #[contract(trim, min = 1, max = 4096)]
    pub path: String,
    #[contract(trim, min = 1, max = 80)]
    pub machine_id: String,
}

/// Which stored file a ciphertext belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectVaultFileRef<'a> {
    pub project_id: &'a str,
    pub repo_id: &'a str,
    /// Relative to the repository root, `/`-separated.
    pub path: &'a str,
}

/// `projectVaultAad`.
pub fn project_vault_aad(file: ProjectVaultFileRef<'_>) -> String {
    [PROJECT_VAULT_AAD, file.project_id, file.repo_id, file.path].join("\n")
}

/// `projectVaultPathError`: why `path` cannot hold a vault file, or `None`.
pub fn project_vault_path_error(path: &str) -> Option<&'static str> {
    if path.is_empty() {
        return Some("A vault file needs a path");
    }
    if path.encode_utf16().count() > PROJECT_VAULT_MAX_PATH {
        return Some("That path is too long");
    }
    if path != crate::schema::js_trim(path) {
        return Some("A vault path cannot start or end with white space");
    }
    if path.chars().any(|c| c == '\\' || c == '\u{7f}' || c < '\u{20}') {
        return Some("A vault path cannot contain a backslash or a control character");
    }
    let mut chars = path.chars();
    let drive = matches!((chars.next(), chars.next()), (Some(letter), Some(':')) if letter.is_ascii_alphabetic());
    if path.starts_with('/') || drive {
        return Some("A vault path is relative to the repository, not absolute");
    }
    let segments: Vec<&str> = path.split('/').collect();
    if segments.iter().any(|segment| matches!(*segment, "" | "." | "..")) {
        return Some("A vault path cannot contain empty, `.` or `..` segments");
    }
    if segments.iter().any(|segment| segment.eq_ignore_ascii_case(".git")) {
        return Some("A vault file cannot live inside .git");
    }
    if segments[0].eq_ignore_ascii_case(".autopilot") {
        return Some("A vault file cannot live inside .autopilot");
    }
    None
}

/// `encryptProjectVaultFile`: the plaintext is the bytes as base64url, so a key file survives.
pub fn encrypt_project_vault_file(vault_key: &str, bytes: &[u8], file: ProjectVaultFileRef<'_>) -> Result<CredentialCiphertext, String> {
    let mut encoded = URL_SAFE_NO_PAD.encode(bytes);
    let sealed = encrypt_harness_credential_with_aad(vault_key, &encoded, None, &project_vault_aad(file));
    encoded.zeroize();
    sealed.map_err(|error| error.replace("a credential", "a vault file").replace("the credential", "the vault file"))
}

/// `decryptProjectVaultFile`: opens only for the project, repository and path it was stored under.
pub fn decrypt_project_vault_file(vault_key: &str, ciphertext: &CredentialCiphertext, file: ProjectVaultFileRef<'_>) -> Result<Vec<u8>, String> {
    let mut encoded = decrypt_credential_with_aad(vault_key, ciphertext, &project_vault_aad(file))
        .map_err(|error| error.replace("the credential", "the vault file"))?;
    let bytes = URL_SAFE_NO_PAD.decode(&encoded).ok().filter(|bytes| URL_SAFE_NO_PAD.encode(bytes) == encoded);
    encoded.zeroize();
    bytes.ok_or_else(|| "the vault file is not base64url".to_owned())
}

/// One vault file as a workstream lease carries it.
#[view(derive(Eq))]
pub struct LeaseProjectFile {
    pub project_id: String,
    pub repo_id: String,
    pub path: String,
    /// Unix permission bits.
    pub mode: i64,
    /// Hex SHA-256 of the plaintext bytes.
    pub sha256: String,
    pub ciphertext: CredentialCiphertext,
}

/// A stored vault file, as Settings lists it. Never ciphertext.
#[view(derive(Eq))]
pub struct ProjectVaultFileView {
    pub id: String,
    pub repo_id: String,
    pub repo_name: String,
    pub path: String,
    pub size: i64,
    pub sha256: String,
    pub mode: i64,
    pub source_machine_id: Option<String>,
    /// The computer the file was read from, by name.
    pub source_computer: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Where a repository is checked out on someone's computer.
#[view(derive(Eq))]
pub struct RepositoryLocalSource {
    pub repo_id: String,
    pub machine_id: String,
    pub computer_name: Option<String>,
    pub path: String,
}

/// A project's vault page, in one read.
#[view(derive(Eq))]
pub struct ProjectVaultView {
    #[contract(default)]
    pub files: Vec<ProjectVaultFileView>,
    #[contract(default)]
    pub checkouts: Vec<RepositoryLocalSource>,
}

/// A vault file the native app re-encrypts during vault-key rotation.
#[view(derive(Eq))]
pub struct VaultRotationProjectFile {
    pub id: String,
    pub project_id: String,
    pub repo_id: String,
    pub path: String,
    pub ciphertext: CredentialCiphertext,
}

#[view(derive(Eq))]
pub struct RepositoryOwnersForge {
    pub forge: String,
    pub label: String,
    #[contract(default)]
    pub owners: Vec<String>,
    /// Why the owners could not be listed.
    pub error: Option<String>,
}

/// The forges that can create a repository for the connected account.
#[view(derive(Eq))]
pub struct RepositoryOwnersView {
    #[contract(default)]
    pub forges: Vec<RepositoryOwnersForge>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness_credentials::create_vault_key;

    const FILE: ProjectVaultFileRef<'static> = ProjectVaultFileRef { project_id: "proj_1", repo_id: "repo_1", path: ".env" };

    #[test]
    fn the_path_rule_answers_the_shared_cases_as_typescript_does() {
        let cases: Vec<(String, bool)> = crate::constants::decode("PROJECT_VAULT_PATH_CASES");
        assert!(cases.len() > 10);
        for (path, allowed) in cases {
            assert_eq!(project_vault_path_error(&path).is_none(), allowed, "{path:?}");
        }
    }

    #[test]
    fn a_file_round_trips_as_bytes_and_only_under_its_own_project_repository_and_path() {
        let key = create_vault_key().unwrap();
        let bytes = [0u8, 159, 146, 150, b'\n', 255];
        let sealed = encrypt_project_vault_file(&key, &bytes, FILE).unwrap();
        assert_eq!(decrypt_project_vault_file(&key, &sealed, FILE).unwrap(), bytes);
        for moved in [
            ProjectVaultFileRef { path: ".env.local", ..FILE },
            ProjectVaultFileRef { repo_id: "repo_2", ..FILE },
            ProjectVaultFileRef { project_id: "proj_2", ..FILE },
        ] {
            assert!(decrypt_project_vault_file(&key, &sealed, moved).is_err(), "{moved:?}");
        }
        let other = create_vault_key().unwrap();
        assert!(decrypt_project_vault_file(&other, &sealed, FILE).is_err());
    }

    #[test]
    fn the_typescript_vector_opens_here() {
        let vector: serde_json::Value =
            serde_json::from_str(include_str!("../data/project-vault.vectors.json")).unwrap();
        let credentials: serde_json::Value =
            serde_json::from_str(include_str!("../data/harness-credentials.vectors.json")).unwrap();
        let ciphertext: CredentialCiphertext = serde_json::from_value(vector["ciphertext"].clone()).unwrap();
        let file = ProjectVaultFileRef {
            project_id: vector["file"]["projectId"].as_str().unwrap(),
            repo_id: vector["file"]["repoId"].as_str().unwrap(),
            path: vector["file"]["path"].as_str().unwrap(),
        };
        let opened = decrypt_project_vault_file(credentials["vaultKey"].as_str().unwrap(), &ciphertext, file).unwrap();
        assert_eq!(opened, vector["plaintext"].as_str().unwrap().as_bytes());
        assert_eq!(project_vault_aad(file), "autopilot.project-vault-file.v1\nproj_1\nrepo_1\n.env");
    }

    #[test]
    fn an_empty_file_is_refused() {
        let key = create_vault_key().unwrap();
        assert_eq!(encrypt_project_vault_file(&key, &[], FILE).unwrap_err(), "a vault file cannot be empty");
    }

    #[test]
    fn a_path_that_is_too_long_or_missing_says_so() {
        assert_eq!(project_vault_path_error(&"a".repeat(1025)), Some("That path is too long"));
        assert_eq!(project_vault_path_error(""), Some("A vault file needs a path"));
    }
}
