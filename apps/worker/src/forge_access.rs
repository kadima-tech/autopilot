//! The forge credential a turn holds, and its renewal.
//!
//! A lease carries the forge's git credential as it was when the lease was
//! granted. A forge token can expire while the agent works, so before a later
//! forge command the worker asks the control plane, with its lease's run
//! token, for the credential as it is now. The answer is sealed to this
//! runtime's key, like the one in the lease.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use autopilot_contracts::git_access::{open_forge_git_access, ForgeGitAccess};
use autopilot_contracts::harness_credentials::SealedBoxEnvelope;
use serde_json::{json, Value};

/// How old a held credential may be before a forge command asks for a new
/// one. The control plane renews a token only in its last minute and caches
/// its answer for half of that, so 30 seconds is all a sealed token promises.
pub const FORGE_ACCESS_MAX_AGE: Duration = Duration::from_secs(30);

const RENEW_TIMEOUT: Duration = Duration::from_secs(30);

/// Where and as whom this lease renews its forge credential.
#[derive(Clone)]
pub struct ForgeAccessRenewal {
    pub url: String,
    /// The lease's run token.
    pub token: String,
    /// This runtime's secret key, which opens the sealed answer.
    pub secret_key: String,
}

pub enum Renewed {
    Fresh(ForgeGitAccess),
    /// The control plane predates renewal, or the lease names no way to ask.
    Unsupported,
    /// The control plane answered and did not issue one; its reason.
    Refused(String),
}

pub struct ForgeCredential {
    held: Mutex<(Option<ForgeGitAccess>, Instant)>,
    renewal: Option<ForgeAccessRenewal>,
    max_age: Duration,
    on_secret: Box<dyn Fn(&str) + Send + Sync>,
}

impl ForgeCredential {
    /// The lease's own credential, never renewed.
    pub fn leased(access: Option<ForgeGitAccess>) -> Self {
        Self::renewable(access, None, Box::new(|_| {}))
    }

    /// `on_secret` is told every credential value before it is used, so the run can redact it.
    pub fn renewable(access: Option<ForgeGitAccess>, renewal: Option<ForgeAccessRenewal>, on_secret: Box<dyn Fn(&str) + Send + Sync>) -> Self {
        let credential = Self { held: Mutex::new((None, Instant::now())), renewal, max_age: FORGE_ACCESS_MAX_AGE, on_secret };
        credential.hold(access);
        credential
    }

    #[cfg(test)]
    pub fn with_max_age(mut self, max_age: Duration) -> Self {
        self.max_age = max_age;
        self
    }

    fn hold(&self, access: Option<ForgeGitAccess>) {
        for value in access.iter().flat_map(|access| access.env.values()) {
            (self.on_secret)(value);
        }
        *self.held.lock().unwrap_or_else(|p| p.into_inner()) = (access, Instant::now());
    }

    fn held(&self) -> (Option<ForgeGitAccess>, Duration) {
        let held = self.held.lock().unwrap_or_else(|p| p.into_inner());
        (held.0.clone(), held.1.elapsed())
    }

    /// The credential for a forge command that starts now: the held one while
    /// it is young, otherwise a renewed one. A renewal that fails leaves the
    /// held one in use, and the forge's own answer decides.
    pub async fn current(&self) -> Option<ForgeGitAccess> {
        let (access, age) = self.held();
        if age <= self.max_age {
            return access;
        }
        match self.renew().await {
            Renewed::Fresh(fresh) => Some(fresh),
            Renewed::Unsupported | Renewed::Refused(_) => access,
        }
    }

    /// Ask the control plane for the credential as it is now, and hold it.
    pub async fn renew(&self) -> Renewed {
        let Some(renewal) = self.renewal.as_ref() else { return Renewed::Unsupported };
        let response = match autopilot_worker_kit::http::client().post(&renewal.url).bearer_auth(&renewal.token).json(&json!({})).timeout(RENEW_TIMEOUT).send().await {
            Ok(response) => response,
            // A transport error can echo the request, which carries the run token.
            Err(err) => {
                return Renewed::Refused(if err.is_timeout() { "the control plane did not answer in time".into() } else { "the control plane could not be reached".into() })
            }
        };
        let status = response.status().as_u16();
        if status == 404 || status == 405 {
            return Renewed::Unsupported;
        }
        let body: Value = response.json().await.unwrap_or(Value::Null);
        let envelope = body.get("access").cloned().and_then(|value| serde_json::from_value::<SealedBoxEnvelope>(value).ok());
        let Some(envelope) = envelope.filter(|_| (200..300).contains(&status)) else {
            let said = body.get("error").and_then(Value::as_str).filter(|error| !error.is_empty());
            return Renewed::Refused(said.map(str::to_owned).unwrap_or_else(|| format!("the control plane answered HTTP {status}")));
        };
        match open_forge_git_access(&envelope, &renewal.secret_key) {
            Ok(access) => {
                self.hold(Some(access.clone()));
                Renewed::Fresh(access)
            }
            Err(_) => Renewed::Refused("the fresh credential was not sealed to this runtime's key; its key may have changed".into()),
        }
    }
}

#[cfg(test)]
pub mod testing {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use autopilot_contracts::git_access::{seal_forge_git_access, ForgeGitAccess};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    /// A credential made of one environment variable.
    pub fn access(name: &str, value: &str) -> ForgeGitAccess {
        ForgeGitAccess { env: [(name.to_owned(), value.to_owned())].into_iter().collect(), config: Vec::new() }
    }

    /// A control plane that answers every renewal request with `answer`
    /// (status and JSON body), counting the requests and keeping the last one.
    pub struct FakeControlPlane {
        pub url: String,
        pub requests: Arc<AtomicUsize>,
        pub last_request: Arc<Mutex<String>>,
    }

    impl FakeControlPlane {
        pub async fn answering(status: u16, body: Value) -> Self {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/api/agent/tools/forge-access", listener.local_addr().unwrap());
            let requests = Arc::new(AtomicUsize::new(0));
            let last_request = Arc::new(Mutex::new(String::new()));
            let (count, last) = (requests.clone(), last_request.clone());
            tokio::spawn(async move {
                loop {
                    let Ok((mut socket, _)) = listener.accept().await else { return };
                    let mut buffer = vec![0u8; 16 * 1024];
                    let read = socket.read(&mut buffer).await.unwrap_or(0);
                    *last.lock().unwrap() = String::from_utf8_lossy(&buffer[..read]).into_owned();
                    count.fetch_add(1, Ordering::SeqCst);
                    let payload = body.to_string();
                    let response = format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{payload}",
                        payload.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                }
            });
            Self { url, requests, last_request }
        }

        /// One that issues `fresh`, sealed to `public_key`.
        pub async fn issuing(fresh: &ForgeGitAccess, public_key: &str) -> Self {
            let envelope = seal_forge_git_access(fresh, public_key).unwrap();
            Self::answering(200, json!({ "ok": true, "access": envelope })).await
        }

        pub fn count(&self) -> usize {
            self.requests.load(Ordering::SeqCst)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;
    use autopilot_platform::secret_store::MemoryStore;

    fn renewal(control: &FakeControlPlane, secret_key: &str) -> Option<ForgeAccessRenewal> {
        Some(ForgeAccessRenewal { url: control.url.clone(), token: "run-token".into(), secret_key: secret_key.to_owned() })
    }

    #[tokio::test]
    async fn a_young_credential_is_used_as_leased_and_an_old_one_is_renewed_with_the_run_token() {
        let identity = crate::identity::load_or_create_runtime_identity("rt", &MemoryStore::new()).unwrap();
        let control = FakeControlPlane::issuing(&access("TOKEN", "fresh"), &identity.public_key).await;
        let seen = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        let record = seen.clone();
        let on_secret = Box::new(move |secret: &str| record.lock().unwrap().push(secret.to_owned()));

        let young = ForgeCredential::renewable(Some(access("TOKEN", "leased")), renewal(&control, &identity.secret_key), on_secret);
        assert_eq!(young.current().await, Some(access("TOKEN", "leased")));
        assert_eq!(control.count(), 0);

        let old = young.with_max_age(Duration::ZERO);
        assert_eq!(old.current().await, Some(access("TOKEN", "fresh")));
        assert_eq!(control.count(), 1);
        assert!(control.last_request.lock().unwrap().to_lowercase().contains("authorization: bearer run-token"));
        assert_eq!(*seen.lock().unwrap(), ["leased", "fresh"], "every value is handed over for redaction");
    }

    #[tokio::test]
    async fn an_older_control_plane_or_a_refusal_keeps_the_leased_credential() {
        let identity = crate::identity::load_or_create_runtime_identity("rt", &MemoryStore::new()).unwrap();
        let none = ForgeCredential::leased(Some(access("TOKEN", "leased"))).with_max_age(Duration::ZERO);
        assert!(matches!(none.renew().await, Renewed::Unsupported));
        assert_eq!(none.current().await, Some(access("TOKEN", "leased")));

        let old = FakeControlPlane::answering(404, json!({ "message": "Route not found" })).await;
        let credential = ForgeCredential::renewable(Some(access("TOKEN", "leased")), renewal(&old, &identity.secret_key), Box::new(|_| {})).with_max_age(Duration::ZERO);
        assert!(matches!(credential.renew().await, Renewed::Unsupported));
        assert_eq!(credential.current().await, Some(access("TOKEN", "leased")));

        let refusing = FakeControlPlane::answering(401, json!({ "ok": false, "error": "This run token is invalid or expired" })).await;
        let credential = ForgeCredential::renewable(Some(access("TOKEN", "leased")), renewal(&refusing, &identity.secret_key), Box::new(|_| {}));
        assert!(matches!(credential.renew().await, Renewed::Refused(reason) if reason == "This run token is invalid or expired"));

        let other = crate::identity::load_or_create_runtime_identity("other", &MemoryStore::new()).unwrap();
        let foreign = FakeControlPlane::issuing(&access("TOKEN", "fresh"), &other.public_key).await;
        let credential = ForgeCredential::renewable(None, renewal(&foreign, &identity.secret_key), Box::new(|_| {}));
        assert!(matches!(credential.renew().await, Renewed::Refused(reason) if reason.contains("not sealed to this runtime's key")));
    }
}
