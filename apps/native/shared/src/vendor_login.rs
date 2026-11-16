//! A separate vendor sign-in, driven by the harness's declared sign-in spec.
//!
//! Connecting an account must not reuse this computer's own CLI login: vendors
//! that rotate refresh tokens revoke a login when two refreshers share one
//! token. So the vendor's own CLI signs in once more, in a private throwaway
//! home (the spec's `homeEnv`), and the credential is read from what it leaves
//! behind:
//! - a login file, through the declared field paths (Codex, Grok), or
//! - its output, through the declared pattern (Claude's `setup-token`); a
//!   `terminal` spec runs in Terminal under `script`, which records the session
//!   to a file in the private home, so interactive prompts still work.
//!
//! Nothing here names a harness; a new one only declares its spec. The secret
//! goes straight to vault encryption and is wiped when dropped.

use crate::api::Harness;
use crate::harness::definition::{CredentialMethod, SignInSpec};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use zeroize::Zeroize;

/// Long enough to finish a browser sign-in with two-factor.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const SESSION_LOG: &str = "session.log";

/// What a fresh sign-in yields. The secret is wiped when dropped.
pub struct VendorLogin {
    /// The refresh token (broker) or the token/key (vault).
    pub secret: String,
    /// Empty when the method's output names no account.
    pub account_id: String,
    pub email: Option<String>,
    pub plan: Option<String>,
}

impl Drop for VendorLogin {
    fn drop(&mut self) {
        self.secret.zeroize();
    }
}

impl VendorLogin {
    /// "Codex · me@example.com"; the account id when there is no email.
    pub fn label(&self, vendor: &str) -> String {
        match self.email.as_deref().filter(|email| !email.is_empty()) {
            Some(email) => format!("{vendor} · {email}"),
            None if !self.account_id.is_empty() => format!("{vendor} · {}", self.account_id),
            None => vendor.to_owned(),
        }
    }
}

/* ------------------------------------------------------------------ */
/* Reading a login file through declared paths                         */
/* ------------------------------------------------------------------ */

/// Split `a."b.c".d` into `["a", "b.c", "d"]`.
fn path_segments(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for ch in path.chars() {
        match ch {
            '"' => quoted = !quoted,
            '.' if !quoted => out.push(std::mem::take(&mut current)),
            other => current.push(other),
        }
    }
    out.push(current);
    out.into_iter().filter(|segment| !segment.is_empty()).collect()
}

/// Follow segments; `*` takes the first object entry where the rest resolves.
fn walk<'a>(value: &'a Value, segments: &[String]) -> Option<&'a Value> {
    let Some((head, rest)) = segments.split_first() else {
        return Some(value);
    };
    if head == "*" {
        return value.as_object()?.values().find_map(|entry| walk(entry, rest));
    }
    walk(value.get(head.as_str())?, rest)
}

fn jwt_claims(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// One declared path: `a.b`, `*.c`, or `jwt:<path>#<claim path>`.
fn read_path(root: &Value, path: &str) -> Option<String> {
    let value = match path.strip_prefix("jwt:") {
        Some(spec) => {
            let (token_path, claim_path) = spec.split_once('#')?;
            let token = walk(root, &path_segments(token_path))?.as_str()?;
            let claims = jwt_claims(token)?;
            return walk(&claims, &path_segments(claim_path))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned);
        }
        None => walk(root, &path_segments(path))?,
    };
    value.as_str().map(str::trim).filter(|value| !value.is_empty()).map(str::to_owned)
}

/// The first of `paths` that resolves to a non-empty string.
fn first(root: &Value, paths: &[String]) -> Option<String> {
    paths.iter().find_map(|path| read_path(root, path))
}

/// Read a login file the way its spec declares.
pub fn parse_login_file(json: &str, spec: &SignInSpec, vendor: &str) -> Result<VendorLogin, String> {
    let fields = spec
        .fields
        .as_ref()
        .ok_or_else(|| format!("{vendor} does not declare where its sign-in keeps the credential."))?;
    let root: Value =
        serde_json::from_str(json).map_err(|_| format!("{vendor} wrote a login Autopilot could not read."))?;
    let secret = first(&root, &fields.secret).ok_or_else(|| {
        format!("The {vendor} sign-in finished without the expected credential. Sign in with your subscription, not an API key.")
    })?;
    let account_id =
        first(&root, &fields.account_id).ok_or_else(|| format!("The {vendor} login has no account id."))?;
    Ok(VendorLogin {
        secret,
        account_id,
        email: first(&root, &fields.email),
        plan: first(&root, &fields.plan),
    })
}

/// The credential in a CLI's output, by the declared pattern; colour codes are ignored.
///
/// A terminal wraps a long token over several lines, and a match that stopped
/// at the first line break would be a truncated token the vendor rejects. So a
/// match that runs to the end of its line takes in the lines after it for as
/// long as each is nothing but more of the same characters.
pub fn find_in_output(output: &str, pattern: &str) -> Option<String> {
    let ansi = regex::Regex::new(r"\x1b\[[0-9;?]*[A-Za-z]").ok()?;
    let clean = ansi.replace_all(output, "").replace('\r', "");
    let pattern = regex::Regex::new(pattern).ok()?;
    let found = pattern.find(&clean)?;
    let mut secret = found.as_str().to_owned();
    let mut rest = &clean[found.end()..];
    while let Some(after_break) = rest.strip_prefix('\n') {
        let line = after_break.lines().next().unwrap_or("");
        let piece = line.trim();
        // A continuation is a whole line the pattern accepts as more of the token.
        let joined = format!("{secret}{piece}");
        let continues = !piece.is_empty()
            && pattern.find(&joined).is_some_and(|m| m.start() == 0 && m.end() == joined.len());
        if !continues {
            break;
        }
        secret = joined;
        rest = &after_break[line.len()..];
    }
    Some(secret)
}

/* ------------------------------------------------------------------ */
/* Running the sign-in                                                 */
/* ------------------------------------------------------------------ */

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

fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(rest),
        None => PathBuf::from(path),
    }
}

/// The first installed binary that actually runs: a stale shim earlier on PATH
/// must not hide a working install. The harness's declared extra paths count.
fn working_binary(name: &str, extra: &[String]) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).map(|dir| dir.join(name)).collect())
        .unwrap_or_default();
    candidates.extend(extra.iter().map(|path| expand_home(path)));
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

/// Run `binary args` in Terminal under `script`, recording the session to
/// `log`, and wait until `pattern` appears in it.
fn terminal_capture(
    binary: &Path,
    args: &[String],
    home_env: &str,
    home: &Path,
    pattern: &str,
    vendor: &str,
) -> Result<String, String> {
    let quote = crate::present::shell_quote;
    let log = home.join(SESSION_LOG);
    let command = std::iter::once(binary.display().to_string())
        .chain(args.iter().cloned())
        .map(|part| quote(&part))
        .collect::<Vec<_>>()
        .join(" ");
    let home_text = home.display().to_string();
    let script = format!(
        "cd {home} && {env}={home} script -q {log} {command}; exit",
        home = quote(&home_text),
        env = home_env,
        log = quote(&log.display().to_string()),
    );
    let apple = format!(
        "tell application \"Terminal\" to do script \"{}\"\ntell application \"Terminal\" to activate",
        script.replace('\\', "\\\\").replace('"', "\\\"")
    );
    let status = Command::new("osascript")
        .args(["-e", &apple])
        .status()
        .map_err(|error| format!("Could not open Terminal: {error}"))?;
    if !status.success() {
        return Err("Could not open Terminal for the sign-in.".to_owned());
    }
    let started = Instant::now();
    while started.elapsed() < SIGN_IN_TIMEOUT {
        if let Ok(mut output) = std::fs::read_to_string(&log) {
            let found = find_in_output(&output, pattern);
            output.zeroize();
            if let Some(secret) = found {
                return Ok(secret);
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(format!("The {vendor} sign-in did not finish within 10 minutes."))
}

/// Sign in with `method` of `harness` and return the fresh credential. Blocks
/// until the sign-in ends; run it off the UI thread.
pub fn sign_in(harness: &Harness, method: &CredentialMethod) -> Result<VendorLogin, String> {
    let definition = harness
        .definition
        .as_ref()
        .ok_or_else(|| format!("{} is not declared by this control plane.", harness.name))?;
    let vendor = definition.short_name().to_owned();
    let spec = method
        .sign_in
        .as_ref()
        .ok_or_else(|| format!("{} has no automatic sign-in; paste the value instead.", method.label))?;
    let (program, args) = spec
        .command
        .split_first()
        .ok_or_else(|| format!("{vendor} declares an empty sign-in command."))?;
    let binary = working_binary(program, &definition.extra_paths).ok_or_else(|| {
        format!("{} is not installed on this computer. Install it and try again.", definition.name)
    })?;
    let home = ThrowawayHome::create()?;

    if let Some(pattern) = spec.output_pattern.as_deref() {
        let secret = if spec.terminal {
            terminal_capture(&binary, args, &spec.home_env, &home.0, pattern, &vendor)?
        } else {
            let output = Command::new(&binary)
                .args(args)
                .env(&spec.home_env, &home.0)
                .stdin(Stdio::null())
                .output()
                .map_err(|error| format!("Could not start the {vendor} sign-in: {error}"))?;
            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
            let found = find_in_output(&text, pattern);
            text.zeroize();
            found.ok_or_else(|| format!("The {vendor} sign-in printed no credential."))?
        };
        return Ok(VendorLogin { secret, account_id: String::new(), email: None, plan: None });
    }

    let login_file = spec
        .login_file
        .as_deref()
        .ok_or_else(|| format!("{vendor} declares neither a login file nor an output pattern."))?;
    let child = Command::new(&binary)
        .args(args)
        .env(&spec.home_env, &home.0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("Could not start the {vendor} sign-in: {error}"))?;
    wait(child, &vendor)?;
    let mut json = std::fs::read_to_string(home.0.join(login_file))
        .map_err(|_| format!("The {vendor} sign-in finished, but no login file was written."))?;
    let login = parse_login_file(&json, spec, &vendor);
    json.zeroize();
    login
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::definition::SignInFields;

    fn jwt(claims: &str) -> String {
        format!("e30.{}.sig", URL_SAFE_NO_PAD.encode(claims))
    }

    fn spec(secret: &[&str], account: &[&str], email: &[&str], plan: &[&str]) -> SignInSpec {
        let list = |paths: &[&str]| paths.iter().map(|path| path.to_string()).collect();
        SignInSpec {
            command: vec!["x".into()],
            home_env: "HOME".into(),
            login_file: Some("auth.json".into()),
            fields: Some(SignInFields {
                secret: list(secret),
                account_id: list(account),
                email: list(email),
                plan: list(plan),
            }),
            output_pattern: None,
            terminal: false,
        }
    }

    #[test]
    fn declared_paths_read_nested_keys_jwt_claims_and_quoted_names() {
        let id_token = jwt(r#"{"email":"me@example.com","https://api.openai.com/auth":{"chatgpt_plan_type":"plus","chatgpt_account_id":"acct-claim"}}"#);
        let json = format!(r#"{{"tokens":{{"id_token":"{id_token}","refresh_token":"rt-1"}}}}"#);
        let login = parse_login_file(
            &json,
            &spec(
                &["tokens.refresh_token"],
                &["tokens.account_id", r#"jwt:tokens.id_token#"https://api.openai.com/auth".chatgpt_account_id"#],
                &["jwt:tokens.id_token#email"],
                &[r#"jwt:tokens.id_token#"https://api.openai.com/auth".chatgpt_plan_type"#],
            ),
            "Vendor",
        )
        .unwrap();
        assert_eq!(login.secret, "rt-1");
        assert_eq!(login.account_id, "acct-claim", "falls through to the JWT claim");
        assert_eq!(login.email.as_deref(), Some("me@example.com"));
        assert_eq!(login.plan.as_deref(), Some("plus"));
        assert_eq!(login.label("Vendor"), "Vendor · me@example.com");
    }

    #[test]
    fn a_star_takes_the_first_entry_that_has_the_field() {
        let json = r#"{"https://issuer::client":{"refresh_token":"rt-g","user_id":"u-1","email":"me@x.ai"}}"#;
        let login = parse_login_file(json, &spec(&["*.refresh_token"], &["*.user_id"], &["*.email"], &[]), "V").unwrap();
        assert_eq!(login.secret, "rt-g");
        assert_eq!(login.account_id, "u-1");
        assert!(parse_login_file("{}", &spec(&["*.refresh_token"], &["*.user_id"], &[], &[]), "V").is_err());
    }

    #[test]
    fn a_missing_secret_says_to_sign_in_with_the_subscription() {
        let error = parse_login_file(r#"{"OPENAI_API_KEY":"sk-x"}"#, &spec(&["tokens.refresh_token"], &["x"], &[], &[]), "Vendor")
            .err()
            .unwrap();
        assert!(error.contains("not an API key"), "{error}");
    }

    #[test]
    fn output_patterns_ignore_colour_codes() {
        let output = "\x1b[32mYour token:\x1b[0m sk-ant-oat01-AbC_123-xyz\r\n";
        assert_eq!(
            find_in_output(output, "sk-ant-oat01-[A-Za-z0-9_-]+").as_deref(),
            Some("sk-ant-oat01-AbC_123-xyz")
        );
        assert_eq!(find_in_output("nothing here", "sk-ant-oat01-[A-Za-z0-9_-]+"), None);
    }

    #[test]
    fn a_token_the_terminal_wrapped_is_read_whole() {
        let pattern = "sk-ant-oat01-[A-Za-z0-9_-]+";
        let wrapped = "Your token:\r\n\r\n  sk-ant-oat01-AbC_123\r\n  xyz-456_DEF\r\n  789\r\n\r\nStore it securely. Keep it secret.\r\n";
        assert_eq!(
            find_in_output(wrapped, pattern).as_deref(),
            Some("sk-ant-oat01-AbC_123xyz-456_DEF789")
        );
        // A following line of words, or a blank one, is not part of the token.
        let spaced = "sk-ant-oat01-AbC_123\nAll done now\n";
        assert_eq!(find_in_output(spaced, pattern).as_deref(), Some("sk-ant-oat01-AbC_123"));
        let blank = "sk-ant-oat01-AbC_123\n\nxyz\n";
        assert_eq!(find_in_output(blank, pattern).as_deref(), Some("sk-ant-oat01-AbC_123"));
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
