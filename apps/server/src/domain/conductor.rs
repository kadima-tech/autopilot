//! Port of `organizationFromRemote` and `normalizeRemoteUrl` from `apps/api/src/domain/conductor.ts`,
//! for the project views and moving repositories. Importing Conductor workspaces is still the
//! TypeScript API's.

use std::sync::LazyLock;

use regex::Regex;

/// The host and repository path of a URL or scp-style remote.
fn remote_parts(remote_url: Option<&str>) -> Option<(String, String)> {
    static SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[a-z][a-z0-9+.-]*://").unwrap());
    static GIT_SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.git$").unwrap());
    static SCP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:[^@/]+@)?([^:/]+):(.+)$").unwrap());
    let trimmed = autopilot_contracts::js::trim(remote_url?);
    let value = GIT_SUFFIX.replace(trimmed, "");
    if value.is_empty() {
        return None;
    }
    if SCHEME.is_match(&value) {
        let parsed = url::Url::parse(&value).ok()?;
        let host = parsed.host_str().filter(|host| !host.is_empty())?.to_string();
        let path = parsed.path().trim_start_matches('/').to_string();
        return (!path.is_empty()).then_some((host, path));
    }
    let captures = SCP.captures(&value)?;
    Some((captures[1].to_string(), captures[2].trim_start_matches('/').to_string()))
}

/// `decodeURIComponent`, keeping the text as it is where that would throw.
fn decode_uri_component(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = text.get(index + 1..index + 3).and_then(|hex| u8::from_str_radix(hex, 16).ok());
            let Some(byte) = hex else { return text.to_string() };
            out.push(byte);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}

/// The remote's owner or group (`github.com/kadima-tech/…` → `kadima-tech`).
pub fn organization_from_remote(remote_url: Option<&str>) -> Option<String> {
    let (_, path) = remote_parts(remote_url)?;
    path.split('/').find(|segment| !segment.is_empty()).map(decode_uri_component)
}

/// The form two remotes are compared in, across https, ssh and scp spellings.
pub fn normalize_remote_url(remote_url: Option<&str>) -> Option<String> {
    let (host, path) = remote_parts(remote_url)?;
    Some(format!("{}/{}", host.to_lowercase(), path.to_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_owner_is_read_from_every_remote_spelling() {
        assert_eq!(organization_from_remote(Some("https://github.com/kadima-tech/autopilot.git")).as_deref(), Some("kadima-tech"));
        assert_eq!(organization_from_remote(Some("git@github.com:kadima-tech/autopilot.git")).as_deref(), Some("kadima-tech"));
        assert_eq!(organization_from_remote(Some("ssh://git@gitlab.com/group%20x/sub/repo")).as_deref(), Some("group x"));
        assert_eq!(organization_from_remote(Some("https://github.com/")), None);
        assert_eq!(organization_from_remote(Some("/srv/git/web.git")), None);
        assert_eq!(organization_from_remote(None), None);
    }
}
