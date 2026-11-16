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
