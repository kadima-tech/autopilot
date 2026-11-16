//! Accounts: what Settings → Accounts lists and Add account creates (`accounts.ts`).

use crate::credential_broker::BillingMode;
use crate::view;

#[crate::contract]
pub enum AccountKind {
    Vault,
    Broker,
    Local,
}

#[crate::contract]
pub enum AccountStatus {
    Ready,
    NeedsReconnect,
    Revoked,
    NoCredential,
}

/// What kind of account a profile is and whether it can be used, as far as the control plane knows.
#[view]
pub struct AccountState {
    pub kind: AccountKind,
    pub status: AccountStatus,
}

/// Whether an account is configured: a credential stored through its harness,
/// in working order. Only a configured account is offered for a run; a config
/// found on one computer is a candidate to set up, not an account.
pub fn is_configured_account(account: Option<&AccountState>) -> bool {
    account.is_some_and(|account| {
        account.kind != AccountKind::Local && account.status == AccountStatus::Ready
    })
}

/// A harness profile plus the credential it runs with.
#[view]
pub struct AccountView {
    /// The profile id runs and projects pin; null for a subscription connected
    /// before accounts were profiles.
    pub profile_id: Option<String>,
    pub harness_id: String,
    pub harness_name: String,
    pub name: String,
    /// The credential method it was added with, when known.
    pub method_id: Option<String>,
    pub method_label: Option<String>,
    /// How runs on it pay; null for a local login.
    pub billing: Option<BillingMode>,
    pub kind: AccountKind,
    pub status: AccountStatus,
    pub detail: Option<String>,
    pub plan: Option<String>,
    pub broker_account_id: Option<String>,
    pub source_path: Option<String>,
}
