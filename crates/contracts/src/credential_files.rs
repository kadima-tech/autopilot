//! A named credential from the project credential store written into one file
//! of a run's checkout, after the user approves that exact transfer.
//!
//! The agent asks (`autopilot credential write --name … --path …`); the
//! control plane shows an approval naming the credential, the destination and
//! the run; only an approved request is performed, once. The value travels
//! sealed to the run's computer and is opened by its worker, which writes it
//! into the checkout and keeps it out of commits and of everything the run
//! reports. No answer, event, log or audit entry carries the value.

use crate::project_vault::project_vault_path_error;

/// The run-scoped tool that requests and performs a credential file write.
pub const CREDENTIAL_FILE_TOOL: &str = "credential.file";

/// The approval a credential file write waits on. It is never remembered,
/// never auto-approved and covers one write.
pub const CREDENTIAL_FILE_ACTION: &str = "credential_file";

/// The longest credential name a request may carry.
pub const MAX_CREDENTIAL_NAME: usize = 200;

/// The longest reason a request may carry.
pub const MAX_CREDENTIAL_REASON: usize = 500;

/// The approval card's title.
pub const CREDENTIAL_FILE_TITLE: &str = "Write a credential into a file";

/// The approval card's buttons.
pub const CREDENTIAL_FILE_APPROVE: &str = "Write it once";
pub const CREDENTIAL_FILE_DECLINE: &str = "Don't write";

/// Why a credential name cannot be requested, or `None`. A name is the key
/// the credential store files the value under (the configuration request's
/// key), such as `CM_IDIN_MERCHANT_TOKEN`.
pub fn credential_name_error(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        return Some("A credential write needs the credential's name");
    }
    if name.chars().count() > MAX_CREDENTIAL_NAME {
        return Some("That credential name is too long");
    }
    if name.chars().any(char::is_control) {
        return Some("A credential name cannot contain a control character");
    }
    None
}

/// Why `path` cannot receive a credential, or `None`: it must be a plain
/// relative path inside the checkout, outside `.git` and `.autopilot`.
pub fn credential_file_path_error(path: &str) -> Option<String> {
    project_vault_path_error(path).map(|error| format!("{path:?} cannot receive a credential: {error}"))
}

/// What the approval names. Everything here is shown to the user; none of it
/// is the value.
pub struct CredentialFileRequest<'a> {
    pub credential: &'a str,
    pub path: &'a str,
    /// The work the run belongs to, as the board names it.
    pub run_label: &'a str,
    pub run_id: &'a str,
    /// The computer the run is on, by name.
    pub computer: &'a str,
    /// Why the agent needs it, in its own words; may be empty.
    pub reason: &'a str,
}

/// The approval card's body: what goes where, for which run, and what
/// approving does and does not do.
pub fn credential_file_approval_detail(request: &CredentialFileRequest<'_>) -> String {
    let mut lines = vec![
        format!("Credential: {}", request.credential),
        format!("Into file: {} (in this run's checkout)", request.path),
        format!("Asked by: {} · {} on {}", request.run_label, request.run_id, request.computer),
    ];
    if !request.reason.is_empty() {
        lines.push(format!("Why: {}", request.reason));
    }
    [
        lines.join("\n"),
        "Approving writes the value from the project credential store into this one file, once. The agent is not shown the value, the file is kept out of commits and pushes, and the value is hidden from the run's logs and messages.".to_owned(),
        "Nothing is written if you decline. Each write asks again.".to_owned(),
    ]
    .join("\n\n")
}

/// The run's activity line once the file is written. Names, never the value.
pub fn credential_file_written_note(credential: &str, path: &str) -> String {
    format!("Wrote credential {credential} into {path} · approved for this one write, not retained")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_a_store_key() {
        assert_eq!(credential_name_error("CM_IDIN_MERCHANT_TOKEN"), None);
        assert_eq!(credential_name_error("mcp:abc:API_KEY"), None);
        assert_eq!(credential_name_error("stripe api key"), None, "any key the store files a value under");
        assert!(credential_name_error("").is_some());
        assert!(credential_name_error("A\nB").is_some());
        assert!(credential_name_error(&"A".repeat(MAX_CREDENTIAL_NAME + 1)).is_some());
    }

    #[test]
    fn a_destination_stays_in_the_checkout() {
        assert_eq!(credential_file_path_error("config/token.txt"), None);
        for path in ["/etc/passwd", "../outside", "a/../../b", ".git/config", ".autopilot/x", "C:/x", ""] {
            assert!(credential_file_path_error(path).is_some(), "{path}");
        }
    }

    #[test]
    fn the_approval_names_the_credential_the_file_and_the_run() {
        let detail = credential_file_approval_detail(&CredentialFileRequest {
            credential: "CM_IDIN_MERCHANT_TOKEN",
            path: "secrets/idin.token",
            run_label: "Add iDIN merchant",
            run_id: "run_1",
            computer: "Build Mac",
            reason: "Encrypt it into secrets.enc.yaml with sops",
        });
        assert!(detail.starts_with("Credential: CM_IDIN_MERCHANT_TOKEN\nInto file: secrets/idin.token (in this run's checkout)\nAsked by: Add iDIN merchant · run_1 on Build Mac\nWhy: Encrypt"), "{detail}");
        assert!(detail.contains("once") && detail.contains("Nothing is written if you decline"), "{detail}");
        let quiet = credential_file_approval_detail(&CredentialFileRequest { credential: "K", path: "p", run_label: "W", run_id: "r", computer: "c", reason: "" });
        assert!(!quiet.contains("Why:"), "{quiet}");
    }
}
