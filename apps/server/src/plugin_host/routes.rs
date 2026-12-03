//! The built-in plugins' HTTP routes (`/api/canvas/*`, `/api/hooks/ci`, the
//! GitHub plugin's OAuth, bug report and release routes, …), which the
//! built-in host serves on a loopback port. It reports the port and every
//! route it registered (`routes`); this server forwards a request whose method
//! and path one of them matches there, after checking the caller as it checks
//! its own routes. Nothing here names a plugin.

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct ServedRoute {
    pub method: String,
    /// Fastify's pattern: `/api/canvas/:projectId`, a `*` wildcard last.
    pub url: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Served {
    /// `http://127.0.0.1:<port>`; empty until the host has answered.
    pub url: String,
    pub routes: Vec<ServedRoute>,
}

/// Whether `path` (no query) is one `pattern` serves, as Fastify's router
/// matches it: literal segments, `:name` for one non-empty segment, `*` for
/// the rest.
fn matches(pattern: &str, path: &str) -> bool {
    let mut wanted = pattern.split('/');
    let mut given = path.split('/');
    loop {
        match (wanted.next(), given.next()) {
            (None, None) => return true,
            (Some("*"), _) => return true,
            (Some(part), Some(segment)) if part.starts_with(':') => {
                if segment.is_empty() {
                    return false;
                }
            }
            (Some(part), Some(segment)) if part == segment => {}
            _ => return false,
        }
    }
}

impl Served {
    /// Whether a request is one of the plugins' routes. HEAD is served for every GET.
    pub fn serves(&self, method: &str, path: &str) -> bool {
        let method = if method == "HEAD" { "GET" } else { method };
        self.routes.iter().any(|route| route.method == method && matches(&route.url, path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn served() -> Served {
        let route = |method: &str, url: &str| ServedRoute { method: method.into(), url: url.into() };
        Served {
            url: "http://127.0.0.1:1".into(),
            routes: vec![
                route("GET", "/api/canvas/:projectId"),
                route("POST", "/api/canvas/:projectId/tickets/:ticketId/pickup"),
                route("POST", "/api/hooks/ci"),
                route("GET", "/api/app-releases/assets/*"),
            ],
        }
    }

    #[test]
    fn a_route_is_matched_by_method_and_path_pattern() {
        let served = served();
        assert!(served.serves("GET", "/api/canvas/proj_1"));
        assert!(served.serves("HEAD", "/api/canvas/proj_1"));
        assert!(!served.serves("POST", "/api/canvas/proj_1"));
        assert!(!served.serves("GET", "/api/canvas/"));
        assert!(!served.serves("GET", "/api/canvas/proj_1/extra"));
        assert!(served.serves("POST", "/api/canvas/p/tickets/t/pickup"));
        assert!(served.serves("POST", "/api/hooks/ci"));
        assert!(!served.serves("POST", "/api/hooks/ci/x"));
        assert!(served.serves("GET", "/api/app-releases/assets/a/b"));
        assert!(!served.serves("GET", "/api/projects"));
    }
}
