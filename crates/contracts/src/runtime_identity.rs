//! Runtime identity and approval (`runtime-identity.ts`).
//!
//! The key format, fingerprint derivation, approval state and the first-hello
//! transition are defined once in the contract. The native app reads the same
//! values the worker and the API produce, and this module keeps that reading
//! honest with the same fixed test vectors.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use sha2::{Digest, Sha256};

/// The only key algorithm this protocol accepts.
pub const RUNTIME_KEY_ALGORITHM: &str = "x25519";
/// `x25519:` + unpadded base64url of the raw 32-byte public key.
pub const RUNTIME_PUBLIC_KEY_PREFIX: &str = "x25519:";
/// Raw X25519 public keys are 32 bytes.
pub const RUNTIME_PUBLIC_KEY_BYTES: usize = 32;
/// A domain separator keeps these fingerprints from colliding with other SHA-256 uses.
pub const RUNTIME_FINGERPRINT_DOMAIN: &str = "autopilot.runtime-key.v1";
/// How many digest bytes the short, human-readable fingerprint keeps.
pub const RUNTIME_FINGERPRINT_BYTES: usize = 10;
/// `rtfp-1234-abcd-…`.
pub const RUNTIME_FINGERPRINT_PREFIX: &str = "rtfp";
pub const RUNTIME_FINGERPRINT_GROUP_SIZE: usize = 4;

const BASE64URL_32_BYTES_LEN: usize = 43;

/// Normalise a public key to the one wire form (`x25519:<base64url>`).
///
/// A bare base64url body is accepted; any other algorithm or a key that is not
/// exactly 32 canonical bytes is rejected rather than stored.
pub fn normalize_runtime_public_key(value: &str) -> Option<String> {
    let mut body = value.trim();
    if body.is_empty() {
        return None;
    }
    if body
        .get(..RUNTIME_PUBLIC_KEY_PREFIX.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(RUNTIME_PUBLIC_KEY_PREFIX))
    {
        body = body[RUNTIME_PUBLIC_KEY_PREFIX.len()..].trim();
    } else if body.contains(':') {
        return None;
    }
    if body.len() != BASE64URL_32_BYTES_LEN
        || !body
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return None;
    }
    let raw = URL_SAFE_NO_PAD.decode(body).ok()?;
    if raw.len() != RUNTIME_PUBLIC_KEY_BYTES {
        return None;
    }
    // Reject non-canonical trailing bits by requiring a byte-for-byte round trip.
    if URL_SAFE_NO_PAD.encode(&raw) != body {
        return None;
    }
    Some(format!("{RUNTIME_PUBLIC_KEY_PREFIX}{body}"))
}

/// Whether `value` is one canonical X25519 public key.
pub fn is_runtime_public_key(value: &str) -> bool {
    normalize_runtime_public_key(value).is_some()
}

/// The short human fingerprint shown by the worker, the API and the app.
pub fn runtime_fingerprint(public_key: &str) -> Option<String> {
    let normalized = normalize_runtime_public_key(public_key)?;
    let raw = URL_SAFE_NO_PAD
        .decode(&normalized[RUNTIME_PUBLIC_KEY_PREFIX.len()..])
        .ok()?;
    let mut hasher = Sha256::new();
    hasher.update(RUNTIME_FINGERPRINT_DOMAIN.as_bytes());
    hasher.update([0u8]);
    hasher.update(&raw);
    let digest = hasher.finalize();
    let hex: String = digest[..RUNTIME_FINGERPRINT_BYTES]
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    let groups: Vec<&str> = hex
        .as_bytes()
        .chunks(RUNTIME_FINGERPRINT_GROUP_SIZE)
        .map(|chunk| std::str::from_utf8(chunk).unwrap_or_default())
        .collect();
    Some(format!("{RUNTIME_FINGERPRINT_PREFIX}-{}", groups.join("-")))
}

/// Whether two hello keys name the same key. Two absent keys never match.
pub fn same_runtime_key(a: Option<&str>, b: Option<&str>) -> bool {
    match (normalize_runtime_public_key(a.unwrap_or("")), normalize_runtime_public_key(b.unwrap_or(""))) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

/// Where a runtime sits in the approval lifecycle.
#[crate::contract(derive(Default))]
pub enum RuntimeApprovalState {
    #[default]
    Pending,
    Approved,
    Rejected,
    Removed,
}

/// Every approval state, in lifecycle order.
pub const RUNTIME_APPROVAL_STATES: &[&str] = RuntimeApprovalState::WIRE;

impl RuntimeApprovalState {
    /// `parseRuntimeApprovalState`.
    pub fn parse(value: &str) -> Option<Self> {
        Self::from_wire(value)
    }

    /// Only an approved key may receive leases.
    pub fn can_receive_leases(self) -> bool {
        self == Self::Approved
    }

    /// A pending runtime is the one a user still has to decide about.
    pub fn needs_decision(self) -> bool {
        self == Self::Pending
    }

    /// The label the native Runtimes screen uses.
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "Pending approval",
            Self::Approved => "Approved",
            Self::Rejected => "Rejected",
            Self::Removed => "Removed",
        }
    }
}

/// The stored identity half of a runtime row.
#[crate::view(derive(Eq))]
pub struct RuntimeIdentityRecord {
    pub public_key: Option<String>,
    pub fingerprint: Option<String>,
    pub approval_state: RuntimeApprovalState,
    /// True for a runtime that predates per-device keys.
    pub legacy_unclaimed: bool,
}

/// What a first hello did to a runtime's identity.
#[crate::contract(rename_all = "kebab-case")]
pub enum RuntimeIdentityOutcome {
    Invalid,
    Enrolled,
    Pending,
    Approved,
    KeyChanged,
    Grandfathered,
    Rejected,
}

#[crate::view(derive(Eq))]
pub struct RuntimeIdentityTransition {
    pub outcome: RuntimeIdentityOutcome,
    pub state: RuntimeApprovalState,
    pub public_key: Option<String>,
    pub fingerprint: Option<String>,
    pub previous_fingerprint: Option<String>,
    /// A known id arrived with a different key; the old approval is not inherited.
    pub key_changed: bool,
    /// This transition is the one-time upgrade grandfathering.
    pub grandfathered: bool,
    pub reason: String,
}

fn invalid(reason: &str) -> RuntimeIdentityTransition {
    RuntimeIdentityTransition {
        outcome: RuntimeIdentityOutcome::Invalid,
        state: RuntimeApprovalState::Pending,
        public_key: None,
        fingerprint: None,
        previous_fingerprint: None,
        key_changed: false,
        grandfathered: false,
        reason: reason.to_owned(),
    }
}

/// Decide what a hello means for one runtime. Port of
/// `runtimeIdentityAfterHello`.
pub fn runtime_identity_after_hello(
    existing: Option<&RuntimeIdentityRecord>,
    presented_public_key: &str,
    presented_fingerprint: Option<&str>,
) -> RuntimeIdentityTransition {
    let Some(public_key) = normalize_runtime_public_key(presented_public_key) else {
        return invalid("the runtime did not present a valid X25519 public key");
    };
    let Some(fingerprint) = runtime_fingerprint(&public_key) else {
        return invalid("the runtime's public key could not be fingerprinted");
    };
    if let Some(presented) = presented_fingerprint {
        if presented != fingerprint {
            return invalid("the presented fingerprint does not match the public key");
        }
    }
    let Some(existing) = existing else {
        return RuntimeIdentityTransition {
            outcome: RuntimeIdentityOutcome::Enrolled,
            state: RuntimeApprovalState::Pending,
            public_key: Some(public_key),
            fingerprint: Some(fingerprint.clone()),
            previous_fingerprint: None,
            key_changed: false,
            grandfathered: false,
            reason: format!(
                "new runtime key {fingerprint} is pending approval; it receives no leases until a user approves it"
            ),
        };
    };
    if same_runtime_key(existing.public_key.as_deref(), Some(&public_key)) {
        let (outcome, reason) = match existing.approval_state {
            RuntimeApprovalState::Approved => (
                RuntimeIdentityOutcome::Approved,
                format!("runtime key {fingerprint} is approved"),
            ),
            RuntimeApprovalState::Rejected => (
                RuntimeIdentityOutcome::Rejected,
                format!("runtime key {fingerprint} was rejected in the app"),
            ),
            RuntimeApprovalState::Removed => (
                RuntimeIdentityOutcome::Pending,
                format!(
                    "runtime {fingerprint} was removed; it is pending approval again and receives no leases"
                ),
            ),
            RuntimeApprovalState::Pending => (
                RuntimeIdentityOutcome::Pending,
                format!("runtime key {fingerprint} is pending approval; it receives no leases"),
            ),
        };
        return RuntimeIdentityTransition {
            outcome,
            state: if existing.approval_state == RuntimeApprovalState::Rejected {
                RuntimeApprovalState::Rejected
            } else if existing.approval_state == RuntimeApprovalState::Approved {
                RuntimeApprovalState::Approved
            } else {
                RuntimeApprovalState::Pending
            },
            public_key: Some(public_key),
            fingerprint: Some(fingerprint),
            previous_fingerprint: existing.fingerprint.clone(),
            key_changed: false,
            grandfathered: false,
            reason,
        };
    }
    if existing.public_key.is_none() && existing.legacy_unclaimed {
        return RuntimeIdentityTransition {
            outcome: RuntimeIdentityOutcome::Grandfathered,
            state: RuntimeApprovalState::Approved,
            public_key: Some(public_key),
            fingerprint: Some(fingerprint.clone()),
            previous_fingerprint: None,
            key_changed: false,
            grandfathered: true,
            reason: format!(
                "existing runtime approved once by upgrade grandfathering onto its first presented key {fingerprint}"
            ),
        };
    }
    RuntimeIdentityTransition {
        outcome: RuntimeIdentityOutcome::KeyChanged,
        state: RuntimeApprovalState::Pending,
        public_key: Some(public_key),
        fingerprint: Some(fingerprint.clone()),
        previous_fingerprint: existing.fingerprint.clone(),
        key_changed: true,
        grandfathered: false,
        reason: match &existing.fingerprint {
            Some(previous) => format!(
                "runtime presented a new key {fingerprint} (was {previous}); it is pending and does not inherit the previous approval"
            ),
            None => format!(
                "runtime presented a new key {fingerprint}; it is pending and does not inherit the previous approval"
            ),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY_A: &str = "x25519:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
    const FINGERPRINT_A: &str = "rtfp-E805-33A1-553B-90EF-3A88";
    const KEY_ZERO: &str = "x25519:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    const FINGERPRINT_ZERO: &str = "rtfp-2E80-1838-CE70-A312-9C01";

    fn record() -> RuntimeIdentityRecord {
        RuntimeIdentityRecord {
            public_key: Some(KEY_A.into()),
            fingerprint: Some(FINGERPRINT_A.into()),
            approval_state: RuntimeApprovalState::Approved,
            legacy_unclaimed: false,
        }
    }

    #[test]
    fn the_key_format_matches_the_contract() {
        assert_eq!(
            normalize_runtime_public_key(KEY_A).as_deref(),
            Some(KEY_A)
        );
        assert_eq!(
            normalize_runtime_public_key(&format!("  {KEY_A}  ")).as_deref(),
            Some(KEY_A)
        );
        assert_eq!(
            normalize_runtime_public_key(&KEY_A[RUNTIME_PUBLIC_KEY_PREFIX.len()..]).as_deref(),
            Some(KEY_A)
        );
        assert_eq!(
            normalize_runtime_public_key(
                "ed25519:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8"
            ),
            None
        );
        assert_eq!(normalize_runtime_public_key("x25519:short"), None);
        assert!(is_runtime_public_key(KEY_A));
        assert!(!is_runtime_public_key("x25519:short"));
        assert!(same_runtime_key(Some(KEY_A), Some(KEY_A)));
        assert!(!same_runtime_key(Some(KEY_A), Some(KEY_ZERO)));
        assert!(!same_runtime_key(None, None));
    }

    #[test]
    fn the_fingerprint_vectors_match_the_contract() {
        assert_eq!(runtime_fingerprint(KEY_A).as_deref(), Some(FINGERPRINT_A));
        assert_eq!(
            runtime_fingerprint(KEY_ZERO).as_deref(),
            Some(FINGERPRINT_ZERO)
        );
        assert_eq!(runtime_fingerprint("nonsense"), None);
        assert_eq!(FINGERPRINT_A.len(), "rtfp-".len() + 5 * 4 + 4);
    }

    #[test]
    fn approval_states_parse_and_only_approved_leases() {
        for (raw, state) in [
            ("pending", RuntimeApprovalState::Pending),
            ("approved", RuntimeApprovalState::Approved),
            ("rejected", RuntimeApprovalState::Rejected),
            ("removed", RuntimeApprovalState::Removed),
        ] {
            assert_eq!(RuntimeApprovalState::parse(raw), Some(state));
            assert_eq!(state.as_str(), raw);
            assert_eq!(state.can_receive_leases(), state == RuntimeApprovalState::Approved);
            assert_eq!(state.needs_decision(), state == RuntimeApprovalState::Pending);
        }
        assert_eq!(RuntimeApprovalState::parse("approved-ish"), None);
    }

    #[test]
    fn an_unknown_runtime_is_pending_not_approved() {
        let transition = runtime_identity_after_hello(None, KEY_A, Some(FINGERPRINT_A));
        assert_eq!(transition.outcome, RuntimeIdentityOutcome::Enrolled);
        assert_eq!(transition.state, RuntimeApprovalState::Pending);
        assert_eq!(transition.fingerprint.as_deref(), Some(FINGERPRINT_A));
        assert!(!transition.key_changed);
    }

    #[test]
    fn a_changed_key_does_not_inherit_approval() {
        let transition = runtime_identity_after_hello(Some(&record()), KEY_ZERO, Some(FINGERPRINT_ZERO));
        assert_eq!(transition.outcome, RuntimeIdentityOutcome::KeyChanged);
        assert_eq!(transition.state, RuntimeApprovalState::Pending);
        assert!(transition.key_changed);
        assert_eq!(transition.previous_fingerprint.as_deref(), Some(FINGERPRINT_A));
    }

    #[test]
    fn removal_requires_approval_and_rejection_refuses_the_key() {
        let removed = runtime_identity_after_hello(
            Some(&RuntimeIdentityRecord {
                approval_state: RuntimeApprovalState::Removed,
                ..record()
            }),
            KEY_A,
            Some(FINGERPRINT_A),
        );
        assert_eq!(removed.outcome, RuntimeIdentityOutcome::Pending);
        assert_eq!(removed.state, RuntimeApprovalState::Pending);

        let rejected = runtime_identity_after_hello(
            Some(&RuntimeIdentityRecord {
                approval_state: RuntimeApprovalState::Rejected,
                ..record()
            }),
            KEY_A,
            Some(FINGERPRINT_A),
        );
        assert_eq!(rejected.outcome, RuntimeIdentityOutcome::Rejected);
        assert_eq!(rejected.state, RuntimeApprovalState::Rejected);
    }

    #[test]
    fn a_pre_key_runtime_is_grandfathered_once() {
        let transition = runtime_identity_after_hello(
            Some(&RuntimeIdentityRecord {
                public_key: None,
                fingerprint: None,
                approval_state: RuntimeApprovalState::Approved,
                legacy_unclaimed: true,
            }),
            KEY_A,
            Some(FINGERPRINT_A),
        );
        assert_eq!(transition.outcome, RuntimeIdentityOutcome::Grandfathered);
        assert_eq!(transition.state, RuntimeApprovalState::Approved);
        assert!(transition.grandfathered);
    }

    #[test]
    fn a_missing_or_mismatched_fingerprint_is_invalid() {
        assert_eq!(
            runtime_identity_after_hello(None, "x25519:short", None).outcome,
            RuntimeIdentityOutcome::Invalid
        );
        assert_eq!(
            runtime_identity_after_hello(None, KEY_A, Some(FINGERPRINT_ZERO)).outcome,
            RuntimeIdentityOutcome::Invalid
        );
    }

    #[test]
    fn every_transition_says_why_and_every_state_has_a_label() {
        assert!(runtime_identity_after_hello(None, KEY_A, Some(FINGERPRINT_A)).reason.contains("pending approval"));
        assert!(runtime_identity_after_hello(Some(&record()), KEY_ZERO, Some(FINGERPRINT_ZERO)).reason.contains("does not inherit"));
        assert!(runtime_identity_after_hello(None, KEY_A, Some(FINGERPRINT_ZERO)).reason.contains("fingerprint"));
        let legacy = RuntimeIdentityRecord { public_key: None, fingerprint: None, legacy_unclaimed: true, ..record() };
        assert!(runtime_identity_after_hello(Some(&legacy), KEY_A, Some(FINGERPRINT_A)).reason.contains("grandfathering"));
        for state in [RuntimeApprovalState::Pending, RuntimeApprovalState::Approved, RuntimeApprovalState::Rejected, RuntimeApprovalState::Removed] {
            assert!(!state.label().is_empty(), "{state:?}");
        }
    }
}
