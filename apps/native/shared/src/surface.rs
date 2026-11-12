//! Which implementation serves each screen, and how the shell talks to a
//! native surface process.
//!
//! A *screen* is a top-level destination of the workbench (the same set the
//! web app's `show-*` desktop commands name). Each screen is served either by
//! the web workbench in the Tauri webview or by a native GPUI process. The
//! shell resolves every navigation through [`SurfaceConfig`], so the menus,
//! tray, notifications and the web app itself route the same way.
//!
//! The shell and a native surface speak newline-delimited JSON over the
//! child's stdin/stdout ([`ShellToSurface`] / [`SurfaceToShell`]). A closed
//! stdin means the shell is gone and the surface exits.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Screen {
    Engineering,
    Planning,
    Projects,
    Design,
}

impl Screen {
    pub const ALL: [Screen; 4] = [
        Screen::Engineering,
        Screen::Planning,
        Screen::Projects,
        Screen::Design,
    ];

    /// Screens that have a native implementation today. Asking for any other
    /// screen natively falls back to web.
    pub const NATIVE_CAPABLE: [Screen; 4] = [
        Screen::Engineering,
        Screen::Planning,
        Screen::Design,
        Screen::Projects,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Screen::Engineering => "engineering",
            Screen::Planning => "planning",
            Screen::Projects => "projects",
            Screen::Design => "design",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "engineering" | "workspace" => Some(Screen::Engineering),
            "planning" | "board" => Some(Screen::Planning),
            "projects" => Some(Screen::Projects),
            "design" => Some(Screen::Design),
            _ => None,
        }
    }

    /// The `show-*` desktop command that opens this screen in the web app.
    pub fn web_command(self) -> &'static str {
        match self {
            Screen::Engineering => "show-engineering",
            Screen::Planning => "show-planning",
            Screen::Projects => "show-projects",
            Screen::Design => "show-design",
        }
    }

    pub fn has_native(self) -> bool {
        Self::NATIVE_CAPABLE.contains(&self)
    }
}

impl fmt::Display for Screen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Implementation {
    Web,
    Native,
}

impl Implementation {
    pub fn as_str(self) -> &'static str {
        match self {
            Implementation::Web => "web",
            Implementation::Native => "native",
        }
    }
}

/// A destination: a screen plus, optionally, the workstream to select.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Route {
    pub screen: Screen,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workstream_id: Option<String>,
}

impl Route {
    pub fn screen(screen: Screen) -> Self {
        Self {
            screen,
            workstream_id: None,
        }
    }

    pub fn workstream(id: impl Into<String>) -> Self {
        Self {
            screen: Screen::Engineering,
            workstream_id: Some(id.into()),
        }
    }
}

/// Environment variable that lists the screens to serve natively, e.g.
/// `AUTOPILOT_NATIVE_SCREENS=engineering`. `none` forces every screen to web.
pub const NATIVE_SCREENS_ENV: &str = "AUTOPILOT_NATIVE_SCREENS";

/// The persisted preference (the shell's View menu writes it).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SurfacePreferences {
    pub native_screens: Vec<Screen>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SurfaceConfig {
    native: BTreeSet<Screen>,
    /// True when the environment decided, so a menu toggle cannot override it.
    from_env: bool,
}

impl SurfaceConfig {
    /// Everything on web: the default, so nothing changes unless asked.
    pub fn web_only() -> Self {
        Self::default()
    }

    /// The environment wins over the saved preference when it is set.
    pub fn resolve(env_value: Option<&str>, saved: Option<&SurfacePreferences>) -> Self {
        if let Some(raw) = env_value.map(str::trim).filter(|raw| !raw.is_empty()) {
            let native = raw
                .split(',')
                .filter_map(Screen::parse)
                .filter(|screen| screen.has_native())
                .collect();
            return Self {
                native,
                from_env: true,
            };
        }
        let native = saved
            .map(|prefs| {
                prefs
                    .native_screens
                    .iter()
                    .copied()
                    .filter(|screen| screen.has_native())
                    .collect()
            })
            .unwrap_or_default();
        Self {
            native,
            from_env: false,
        }
    }

    pub fn implementation(&self, screen: Screen) -> Implementation {
        if self.native.contains(&screen) {
            Implementation::Native
        } else {
            Implementation::Web
        }
    }

    pub fn is_native(&self, screen: Screen) -> bool {
        self.implementation(screen) == Implementation::Native
    }

    pub fn locked_by_env(&self) -> bool {
        self.from_env
    }

    /// Returns false (and changes nothing) when the environment pins the choice
    /// or the screen has no native implementation.
    pub fn set(&mut self, screen: Screen, implementation: Implementation) -> bool {
        if self.from_env || (implementation == Implementation::Native && !screen.has_native()) {
            return false;
        }
        match implementation {
            Implementation::Native => self.native.insert(screen),
            Implementation::Web => self.native.remove(&screen),
        };
        true
    }

    pub fn preferences(&self) -> SurfacePreferences {
        SurfacePreferences {
            native_screens: self.native.iter().copied().collect(),
        }
    }

    /// `{ "engineering": "native", "planning": "web", … }` for the web bridge.
    pub fn as_map(&self) -> serde_json::Map<String, serde_json::Value> {
        Screen::ALL
            .iter()
            .map(|screen| {
                (
                    screen.as_str().to_owned(),
                    serde_json::Value::String(self.implementation(*screen).as_str().to_owned()),
                )
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ShellToSurface {
    /// Bring the window forward on this route (opening it if needed).
    Show {
        route: Route,
    },
    Hide,
    Quit,
    /// Write a PNG of the surface window (macOS; no screen-recording permission
    /// needed for a process's own window).
    Capture {
        path: String,
    },
    /// Drive the window through GPUI's own event dispatch, for end-to-end
    /// checks. A surface ignores it unless started with
    /// `AUTOPILOT_NATIVE_TEST_INPUT=1`.
    TestInput {
        input: TestInput,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum TestInput {
    /// A left click at window coordinates in points.
    Click { x: f32, y: f32 },
    /// Text typed into whatever has focus.
    Text { text: String },
    /// Space-separated keystrokes in GPUI syntax, e.g. `enter` or `cmd-enter`.
    Keys { keys: String },
    /// A scroll-wheel turn at window points; positive `dy` scrolls the content down.
    Scroll { x: f32, y: f32, dy: f32 },
    /// Press at (`x`, `y`), move with the button held to (`to_x`, `to_y`), release.
    Drag {
        x: f32,
        y: f32,
        to_x: f32,
        to_y: f32,
    },
}

pub const TEST_INPUT_ENV: &str = "AUTOPILOT_NATIVE_TEST_INPUT";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum SurfaceToShell {
    Ready {
        screen: Screen,
    },
    /// The surface wants the shell to route somewhere. `implementation` set to
    /// `web` asks for the web workbench even if the screen is native, which is
    /// how a native view hands off interactions it does not implement yet.
    Navigate {
        route: Route,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        implementation: Option<Implementation>,
    },
    /// Open an http(s) link in the system browser. The shell owns this so a
    /// surface opens links the same way the webview does.
    OpenExternal {
        url: String,
    },
    /// The user closed the native window; the process exits after sending it.
    Closed,
}

/// What a native surface restores when it is started without a route: the
/// shell passes `--state <app config dir>/native-<screen>.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ViewState {
    pub workstream_id: Option<String>,
    pub tab: Option<String>,
    /// The selected project tab; `None` is All Work.
    pub project_id: Option<String>,
    /// Sidebar sections the user opened or closed, by key (`ready`,
    /// `archived`, `runtimes`, `harnesses`…). Missing keys use the default.
    pub groups: std::collections::BTreeMap<String, bool>,
    /// The screen the window showed last; `None` is Engineering.
    pub screen: Option<Screen>,
    /// The PM or breakout conversation last open, per project id.
    pub planning_conversations: std::collections::BTreeMap<String, String>,
    pub design_task_id: Option<String>,
    /// The project page open on the Projects screen; `None` is the portfolio.
    pub project_detail_id: Option<String>,
    pub project_tab: Option<String>,
    /// The Planning and Design screens' selected tabs, by key.
    pub planning_tab: Option<String>,
    pub design_tab: Option<String>,
    /// The Planning screen's active-work panel was hidden.
    pub planning_context_hidden: bool,
}

impl ViewState {
    pub fn load(path: &std::path::Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).unwrap_or_default())?;
        std::fs::rename(tmp, path)
    }
}

/// Lines carry this prefix so stray library output on stdout is ignored.
pub const LINE_PREFIX: &str = "@autopilot ";

pub fn encode<T: Serialize>(message: &T) -> String {
    format!(
        "{LINE_PREFIX}{}",
        serde_json::to_string(message).unwrap_or_else(|_| "{}".to_owned())
    )
}

pub fn decode<T: for<'de> Deserialize<'de>>(line: &str) -> Option<T> {
    let body = line.trim().strip_prefix(LINE_PREFIX.trim_end())?;
    serde_json::from_str(body.trim()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_web_everywhere() {
        let config = SurfaceConfig::resolve(None, None);
        for screen in Screen::ALL {
            assert_eq!(config.implementation(screen), Implementation::Web);
        }
    }

    #[test]
    fn env_selects_native_screens_and_ignores_unsupported_ones() {
        let config = SurfaceConfig::resolve(Some("engineering, planning, projects, bogus"), None);
        assert!(config.is_native(Screen::Engineering));
        assert!(config.is_native(Screen::Planning));
        assert!(config.is_native(Screen::Projects));
        assert!(!config.is_native(Screen::Design));
        assert!(config.locked_by_env());
    }

    #[test]
    fn env_overrides_saved_preferences() {
        let saved = SurfacePreferences {
            native_screens: vec![Screen::Engineering],
        };
        assert!(SurfaceConfig::resolve(None, Some(&saved)).is_native(Screen::Engineering));
        assert!(!SurfaceConfig::resolve(Some("none"), Some(&saved)).is_native(Screen::Engineering));
    }

    #[test]
    fn toggling_respects_env_lock_and_native_support() {
        let mut config = SurfaceConfig::web_only();
        assert!(config.set(Screen::Engineering, Implementation::Native));
        assert!(config.is_native(Screen::Engineering));
        assert!(config.set(Screen::Projects, Implementation::Native));
        assert_eq!(
            config.preferences().native_screens,
            vec![Screen::Engineering, Screen::Projects]
        );

        let mut locked = SurfaceConfig::resolve(Some("engineering"), None);
        assert!(!locked.set(Screen::Engineering, Implementation::Web));
        assert!(locked.is_native(Screen::Engineering));
    }

    #[test]
    fn protocol_round_trips_and_ignores_noise() {
        let show = ShellToSurface::Show {
            route: Route::workstream("ws_1"),
        };
        let line = encode(&show);
        assert_eq!(
            line,
            r#"@autopilot {"type":"show","route":{"screen":"engineering","workstreamId":"ws_1"}}"#
        );
        assert_eq!(decode::<ShellToSurface>(&line), Some(show));

        let handoff = SurfaceToShell::Navigate {
            route: Route::workstream("ws_2"),
            implementation: Some(Implementation::Web),
        };
        assert_eq!(decode::<SurfaceToShell>(&encode(&handoff)), Some(handoff));
        let link = SurfaceToShell::OpenExternal {
            url: "https://example.com/pr/1".into(),
        };
        assert_eq!(
            encode(&link),
            r#"@autopilot {"type":"open-external","url":"https://example.com/pr/1"}"#
        );
        assert_eq!(decode::<SurfaceToShell>(&encode(&link)), Some(link));
        assert_eq!(
            decode::<ShellToSurface>(
                r#"@autopilot {"type":"test-input","input":{"kind":"click","x":10,"y":20.5}}"#
            ),
            Some(ShellToSurface::TestInput {
                input: TestInput::Click { x: 10.0, y: 20.5 }
            })
        );
        assert_eq!(
            decode::<ShellToSurface>(
                r#"@autopilot {"type":"test-input","input":{"kind":"drag","x":1,"y":2,"to_x":3,"to_y":4}}"#
            ),
            Some(ShellToSurface::TestInput {
                input: TestInput::Drag {
                    x: 1.0,
                    y: 2.0,
                    to_x: 3.0,
                    to_y: 4.0
                }
            })
        );
        assert_eq!(decode::<SurfaceToShell>("[gpui] some log line"), None);
        assert_eq!(decode::<SurfaceToShell>(r#"{"type":"closed"}"#), None);
    }

    #[test]
    fn view_state_round_trips_and_tolerates_a_missing_or_bad_file() {
        let dir = std::env::temp_dir().join(format!("ap-view-state-{}", std::process::id()));
        let path = dir.join("native-engineering.json");
        assert_eq!(ViewState::load(&path), ViewState::default());
        let state = ViewState {
            workstream_id: Some("ws_1".into()),
            tab: Some("changes".into()),
            project_id: Some("proj_1".into()),
            groups: [("archived".to_owned(), true)].into_iter().collect(),
            screen: Some(Screen::Planning),
            planning_conversations: [("proj_1".to_owned(), "conv_1".to_owned())]
                .into_iter()
                .collect(),
            design_task_id: Some("task_1".into()),
            project_detail_id: Some("proj_1".into()),
            project_tab: Some("harnesses".into()),
            planning_tab: Some("board".into()),
            design_tab: Some("options".into()),
            planning_context_hidden: true,
        };
        state.save(&path).expect("save");
        assert_eq!(ViewState::load(&path), state);
        std::fs::write(&path, "{not json").expect("write");
        assert_eq!(ViewState::load(&path), ViewState::default());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn bridge_map_names_every_screen() {
        let mut config = SurfaceConfig::web_only();
        config.set(Screen::Engineering, Implementation::Native);
        let map = config.as_map();
        assert_eq!(map["engineering"], "native");
        assert_eq!(map["planning"], "web");
        assert_eq!(map.len(), Screen::ALL.len());
    }
}
