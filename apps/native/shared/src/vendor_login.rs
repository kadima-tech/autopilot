//! A separate vendor sign-in for the credential broker.
//!
//! Connecting a Codex or Grok subscription must not reuse this Mac's own login:
//! those vendors rotate refresh tokens, so the broker and the local CLI
//! refreshing one token would trip reuse detection and could revoke the login.
//! Instead the vendor's own CLI signs in once more, in a private throwaway home
//! (`CODEX_HOME`, or `HOME` for Grok). The browser shows the vendor's normal
//! sign-in; the CLI writes a fresh, independent login there; this module reads
//! the refresh token, account id, plan and email from it and deletes the folder.
//! The refresh token goes straight to vault encryption and is never logged.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use zeroize::Zeroize;

/// Long enough to finish a browser sign-in with two-factor.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// What a fresh sign-in yields. The refresh token is wiped when dropped.
pub struct VendorLogin {
    pub refresh_token: String,
    pub account_id: String,
    pub email: Option<String>,
    pub plan: Option<String>,
}

impl Drop for VendorLogin {
    fn drop(&mut self) {
        self.refresh_token.zeroize();
    }
}

impl VendorLogin {
    /// "Codex · sjaak@example.com", or the account id when the email is absent.
    pub fn label(&self, vendor: &str) -> String {
        format!("{vendor} · {}", self.email.as_deref().unwrap_or(&self.account_id))
    }
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::trim).filter(|value| !value.is_empty()).map(str::to_owned)
}

/// The claims of a JWT, without verifying it (the vendor already did).
fn jwt_claims(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Codex's `auth.json`: `tokens.refresh_token`, `tokens.account_id`, and the
/// email and ChatGPT plan from the `id_token` claims.
pub fn parse_codex_login(json: &str) -> Result<VendorLogin, String> {
    let root: Value = serde_json::from_str(json).map_err(|_| "Codex wrote a login Autopilot could not read.".to_owned())?;
    let tokens = &root["tokens"];
    let refresh_token = text(&tokens["refresh_token"])
        .ok_or("The Codex sign-in finished without a ChatGPT login (no refresh token). Sign in with ChatGPT, not an API key.")?;
    let claims = tokens["id_token"].as_str().and_then(jwt_claims).unwrap_or(Value::Null);
    let auth = &claims["https://api.openai.com/auth"];
    let account_id = text(&tokens["account_id"])
        .or_else(|| text(&auth["chatgpt_account_id"]))
        .ok_or("The Codex login has no ChatGPT account id.")?;
    Ok(VendorLogin {
        refresh_token,
        account_id,
        email: text(&claims["email"]),
        plan: text(&auth["chatgpt_plan_type"]),
    })
}

/// Grok's `auth.json`: one entry per issuer with `refresh_token`, `user_id`
/// and `email`.
pub fn parse_grok_login(json: &str) -> Result<VendorLogin, String> {
    let root: Value = serde_json::from_str(json).map_err(|_| "Grok wrote a login Autopilot could not read.".to_owned())?;
    let entry = root
        .as_object()
        .and_then(|entries| entries.values().find(|entry| text(&entry["refresh_token"]).is_some()))
        .ok_or("The Grok sign-in finished without a refresh token.")?;
    Ok(VendorLogin {
        refresh_token: text(&entry["refresh_token"]).unwrap_or_default(),
        account_id: text(&entry["user_id"])
            .or_else(|| text(&entry["principal_id"]))
            .ok_or("The Grok login has no account id.")?,
        email: text(&entry["email"]),
        plan: None,
    })
}

/// A private folder that is removed on drop, whatever happens.
struct ThrowawayHome(PathBuf);

impl ThrowawayHome {
    fn create() -> Result<Self, String> {
        let mut random = [0u8; 12];
        getrandom::getrandom(&mut random).map_err(|error| error.to_string())?;
        let name: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        let path = std::env::temp_dir().join(format!("autopilot-signin-{name}"));
        std::fs::create_dir(&path).map_err(|error| format!("Could not create a sign-in folder: {error}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
                .map_err(|error| format!("Could not protect the sign-in folder: {error}"))?;
        }
        Ok(Self(path))
    }
}

impl Drop for ThrowawayHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The first installed binary that actually runs: a stale shim earlier on
/// PATH must not hide a working install.
fn working_binary(name: &str, extra: &[PathBuf]) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).map(|dir| dir.join(name)).collect())
        .unwrap_or_default();
    candidates.extend(extra.iter().cloned());
    candidates.extend(["/opt/homebrew/bin", "/usr/local/bin"].iter().map(|dir| Path::new(dir).join(name)));
    candidates.into_iter().filter(|path| path.is_file()).find(|path| {
        Command::new(path)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    })
}

fn wait(mut child: std::process::Child, vendor: &str) -> Result<(), String> {
    let started = Instant::now();
    loop {
        match child.try_wait().map_err(|error| error.to_string())? {
            Some(status) if status.success() => return Ok(()),
            Some(_) => return Err(format!("The {vendor} sign-in was cancelled or failed.")),
            None if started.elapsed() > SIGN_IN_TIMEOUT => {
                let _ = child.kill();
                return Err(format!("The {vendor} sign-in did not finish within 10 minutes."));
            }
            None => std::thread::sleep(Duration::from_millis(300)),
        }
    }
}

fn read_login(path: &Path, vendor: &str) -> Result<String, String> {
    std::fs::read_to_string(path)
        .map_err(|_| format!("The {vendor} sign-in finished, but no login file was written."))
}

/// Sign in to `harness_id` ("codex" or "grok") in the browser and return the
/// fresh login. Blocks until the sign-in ends; run it off the UI thread.
pub fn sign_in(harness_id: &str) -> Result<VendorLogin, String> {
    let home = ThrowawayHome::create()?;
    let real_home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    match harness_id {
        "codex" => {
            let codex = working_binary("codex", &[])
                .ok_or("Codex CLI is not installed on this Mac. Install it (npm i -g @openai/codex) and try again.")?;
            let child = Command::new(codex)
                .arg("login")
                .env("CODEX_HOME", &home.0)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|error| format!("Could not start the Codex sign-in: {error}"))?;
            wait(child, "Codex")?;
            let mut json = read_login(&home.0.join("auth.json"), "Codex")?;
            let login = parse_codex_login(&json);
            json.zeroize();
            login
        }
        "grok" => {
            let grok = working_binary("grok", &[real_home.join(".grok/bin/grok")])
                .ok_or("Grok CLI is not installed on this Mac. Install it from https://x.ai and try again.")?;
            let child = Command::new(grok)
                .args(["login", "--oauth"])
                .env("HOME", &home.0)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|error| format!("Could not start the Grok sign-in: {error}"))?;
            wait(child, "Grok")?;
            let mut json = read_login(&home.0.join(".grok/auth.json"), "Grok")?;
            let login = parse_grok_login(&json);
            json.zeroize();
            login
        }
        other => Err(format!("{other} has no browser sign-in for the broker.")),
    }
}

/// Open Terminal on `claude setup-token`, which prints a long-lived token for
/// the vault. Claude's own login is a refresh-token login the vault refuses.
pub fn open_claude_setup_token() -> Result<(), String> {
    let status = Command::new("osascript")
        .args([
            "-e",
            "tell application \"Terminal\" to do script \"claude setup-token\"",
            "-e",
            "tell application \"Terminal\" to activate",
        ])
        .status()
        .map_err(|error| format!("Could not open Terminal: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("Could not open Terminal. Run `claude setup-token` yourself and paste the token here.".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jwt(claims: &str) -> String {
        format!("e30.{}.sig", URL_SAFE_NO_PAD.encode(claims))
    }

    #[test]
    fn a_codex_login_yields_its_refresh_token_account_plan_and_email() {
        let id_token = jwt(r#"{"email":"me@example.com","https://api.openai.com/auth":{"chatgpt_plan_type":"plus","chatgpt_account_id":"acct-claim"}}"#);
        let json = format!(
            r#"{{"auth_mode":"chatgpt","OPENAI_API_KEY":null,"tokens":{{"id_token":"{id_token}","access_token":"a","refresh_token":"rt-1","account_id":"acct-1"}},"last_refresh":"x"}}"#
        );
        let login = parse_codex_login(&json).unwrap();
        assert_eq!(login.refresh_token, "rt-1");
        assert_eq!(login.account_id, "acct-1");
        assert_eq!(login.email.as_deref(), Some("me@example.com"));
        assert_eq!(login.plan.as_deref(), Some("plus"));
        assert_eq!(login.label("Codex"), "Codex · me@example.com");
    }

    #[test]
    fn an_api_key_codex_login_is_refused() {
        let error = parse_codex_login(r#"{"auth_mode":"apikey","OPENAI_API_KEY":"sk-x","tokens":null}"#).err().unwrap();
        assert!(error.contains("Sign in with ChatGPT"), "{error}");
    }

    #[test]
    fn a_grok_login_yields_its_refresh_token_and_user() {
        let json = r#"{"https://auth.x.ai::client":{"key":"k","refresh_token":"rt-g","user_id":"u-1","email":"me@x.ai","expires_at":"x"}}"#;
        let login = parse_grok_login(json).unwrap();
        assert_eq!(login.refresh_token, "rt-g");
        assert_eq!(login.account_id, "u-1");
        assert_eq!(login.email.as_deref(), Some("me@x.ai"));
        assert!(parse_grok_login("{}").is_err());
    }

    #[test]
    fn the_sign_in_folder_is_private_and_removed() {
        let path = {
            let home = ThrowawayHome::create().unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&home.0).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o700);
            }
            std::fs::write(home.0.join("auth.json"), "{}").unwrap();
            home.0.clone()
        };
        assert!(!path.exists());
    }
}
