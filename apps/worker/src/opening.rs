//! Opens the secrets a run brings. A device that a host made has no vault key: it asks its host, which opens them one by one.

use anyhow::{anyhow, bail};
use autopilot_contracts::harness_credentials::{open_sealed_value, LeaseCredential, SealedBoxEnvelope};
use autopilot_contracts::project_vault::{decrypt_project_vault_file, LeaseProjectFile, ProjectVaultFileRef};
use autopilot_worker_kit::RunCredential;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::state::Shared;
use crate::vault::lease_credential_value;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Sealed {
    Credential(LeaseCredential),
    ProjectFile(LeaseProjectFile),
    /// The key of a handoff package, sealed to this computer.
    PackageKey(SealedBoxEnvelope),
}

pub async fn credential(shared: &Shared, sealed: &LeaseCredential) -> anyhow::Result<RunCredential> {
    let value = String::from_utf8(open(shared, Sealed::Credential(sealed.clone())).await?)?;
    Ok(RunCredential { profile_id: sealed.profile_id.clone(), kind: sealed.kind.clone(), env_var: sealed.env_var.clone(), value })
}

pub async fn open(shared: &Shared, sealed: Sealed) -> anyhow::Result<Vec<u8>> {
    match &shared.host {
        Some(host) => host.open(sealed).await,
        None => open_here(shared, &sealed),
    }
}

pub fn open_here(shared: &Shared, sealed: &Sealed) -> anyhow::Result<Vec<u8>> {
    match sealed {
        Sealed::Credential(sealed) => Ok(lease_credential_value(&vault_key(shared, "credential")?, sealed)?.into_bytes()),
        Sealed::ProjectFile(file) => project_file(&vault_key(shared, "project files")?, file),
        Sealed::PackageKey(sealed) => {
            let key = open_sealed_value(sealed, &shared.identity.secret_key).map_err(anyhow::Error::msg)?;
            // The vault key is sealed to this computer in the same way.
            if shared.vault.lock().unwrap_or_else(|p| p.into_inner()).key.as_deref() == Some(URL_SAFE_NO_PAD.encode(&key).as_str()) {
                bail!("this is not the key of a package");
            }
            Ok(key)
        }
    }
}

pub fn project_file(vault_key: &str, file: &LeaseProjectFile) -> anyhow::Result<Vec<u8>> {
    let stored = ProjectVaultFileRef { project_id: &file.project_id, repo_id: &file.repo_id, path: &file.path };
    decrypt_project_vault_file(vault_key, &file.ciphertext, stored).map_err(|_| {
        anyhow!("project file rejected: {} could not be decrypted for this run. Rotate the vault, or remove the file and add it again in the project's Vault settings.", file.path)
    })
}

fn vault_key(shared: &Shared, what: &str) -> anyhow::Result<String> {
    let vault = shared.vault.lock().unwrap_or_else(|p| p.into_inner());
    vault.key.clone().ok_or_else(|| {
        anyhow!(vault.error.clone().unwrap_or_else(|| format!("{what} unavailable: this runtime has no wrapped vault key. Approve it and rewrap the vault.")))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_contracts::harness_credentials::{create_vault_key, seal_bytes_for_recipient, seal_vault_key_for_recipient};

    #[test]
    fn a_device_never_gets_the_vault_key_as_if_it_were_a_package_key() {
        let dir = tempfile::tempdir().unwrap();
        let (shared, _outbox) = Shared::for_test(dir.path().into());
        let vault_key = create_vault_key().unwrap();
        shared.vault.lock().unwrap().key = Some(vault_key.clone());
        let package = Sealed::PackageKey(seal_bytes_for_recipient(&[7; 32], &shared.identity.public_key, None).unwrap());
        assert_eq!(open_here(&shared, &package).unwrap(), [7; 32]);
        let vault = Sealed::PackageKey(seal_vault_key_for_recipient(&vault_key, &shared.identity.public_key, None).unwrap());
        assert!(open_here(&shared, &vault).is_err());
    }
}
