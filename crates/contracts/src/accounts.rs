//! Accounts: what Settings → Accounts lists and Add account creates.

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

/// Only a credential stored through its harness and in working order is offered for a run; a local config is not.
pub fn is_configured_account(account: Option<&AccountState>) -> bool {
    account.is_some_and(|account| account.kind != AccountKind::Local && account.status == AccountStatus::Ready)
}

/// A harness profile plus the credential it runs with.
#[view]
pub struct AccountView {
    /// The profile id runs and projects pin; null for a subscription connected before accounts were profiles.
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
    /// Why it needs attention, in a sentence.
    pub detail: Option<String>,
    /// The vendor plan, when known ("plus").
    pub plan: Option<String>,
    /// The broker account behind a subscription, for reconnect and revoke.
    pub broker_account_id: Option<String>,
    /// The computer folder a local account was imported from.
    pub source_path: Option<String>,
}
