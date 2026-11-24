//! The app's screens and routes, the state file a window restores, and the
//! optional stdin/stdout control channel (`--control`) that end-to-end checks
//! use to drive and capture the window: [`Control`] in, [`ControlEvent`] out,
//! newline-delimited JSON. A closed stdin ends a controlled process.

use serde::{Deserialize, Serialize};
use std::fmt;

/// A view's route id: the name the layout gives one of its views
/// (`autopilot://<id>`). The built-in layout's ids are constants here; a
/// layout may add any others.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub struct ViewId(String);

impl ViewId {
    pub const ENGINEERING: &'static str = "engineering";
    pub const PLANNING: &'static str = "planning";
    pub const PROJECTS: &'static str = "projects";
    pub const DESIGN: &'static str = "design";
    pub const SETTINGS: &'static str = "settings";

    /// A view id as typed or saved: trimmed, lowercased, with the names the
    /// built-in views used to go by.
    pub fn new(value: impl AsRef<str>) -> Self {
        let value = value.as_ref().trim().to_ascii_lowercase();
        Self(match value.as_str() {
            "workspace" => Self::ENGINEERING.to_owned(),
            "board" => Self::PLANNING.to_owned(),
            "runtimes" | "machines" => Self::SETTINGS.to_owned(),
            _ => value,
        })
    }

    pub fn engineering() -> Self {
        Self(Self::ENGINEERING.to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for ViewId {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl From<&str> for ViewId {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<ViewId> for String {
    fn from(value: ViewId) -> Self {
        value.0
    }
}

impl PartialEq<str> for ViewId {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for ViewId {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl fmt::Display for ViewId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A destination: a view plus, optionally, the workstream to select.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Route {
    #[serde(rename = "screen")]
    pub view: ViewId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workstream_id: Option<String>,
}

impl Route {
    pub fn view(view: impl Into<ViewId>) -> Self {
        Self {
            view: view.into(),
            workstream_id: None,
        }
    }

    pub fn workstream(id: impl Into<String>) -> Self {
        Self {
            view: ViewId::engineering(),
            workstream_id: Some(id.into()),
        }
    }

    /// A stable identifier for this route in the native app, used in bug
    /// reports and diagnostics.
    pub fn native_url(&self) -> String {
        let mut url = format!("autopilot://{}", self.view);
        if let Some(id) = &self.workstream_id {
            url.push_str("/workstream/");
            url.push_str(id);
        }
        url
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Control {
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
pub enum ControlEvent {
    Ready { screen: ViewId },
}

/// What the window restores when it is started without a route (`--state`).
/// Only the shell's own state is typed here; each view keeps its state as a
/// JSON value under its view id ([`crate::view_state`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ViewState {
    /// The selected project tab; `None` is All Projects.
    pub project_id: Option<String>,
    /// The projects whose tabs are open, in tab order. Empty means no project
    /// tabs, not "every project"; the tab bar is explicit membership.
    pub open_projects: Vec<String>,
    /// The view the window showed last; `None` is the layout's default.
    pub screen: Option<ViewId>,
    /// The sub-view each project tab showed last, by project id.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub project_views: crate::navigation::RememberedViews,
    /// Each view's own state, by view id.
    pub views: std::collections::BTreeMap<String, serde_json::Value>,
    /// The workspace configuration last served, so the window opens on the
    /// user's layout before the control plane answers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<crate::layout::WorkspaceConfig>,
    /// Voice mode: whether it is on and how it is set up.
    pub voice: crate::voice::VoiceSettings,
    /// The sidebar and panel widths the user chose, per project.
    #[serde(skip_serializing_if = "crate::panel_sizes::PanelSizes::is_empty")]
    pub panel_sizes: crate::panel_sizes::PanelSizes,
}

impl ViewState {
    pub fn load(path: &std::path::Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| crate::view_state::parse(&text))
            .unwrap_or_default()
    }

    /// A view's saved state, or its default when none (or an unreadable one)
    /// was saved.
    pub fn view<T: serde::de::DeserializeOwned + Default>(&self, id: &str) -> T {
        self.views
            .get(id)
            .and_then(|value| serde_json::from_value(value.clone()).ok())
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
    fn protocol_round_trips_and_ignores_noise() {
        let show = Control::Show {
            route: Route::workstream("ws_1"),
        };
        let line = encode(&show);
        assert_eq!(
            line,
            r#"@autopilot {"type":"show","route":{"screen":"engineering","workstreamId":"ws_1"}}"#
        );
        assert_eq!(decode::<Control>(&line), Some(show));

        let ready = ControlEvent::Ready {
            screen: ViewId::new(ViewId::PROJECTS),
        };
        assert_eq!(
            encode(&ready),
            r#"@autopilot {"type":"ready","screen":"projects"}"#
        );
        assert_eq!(
            decode::<Control>(
                r#"@autopilot {"type":"test-input","input":{"kind":"click","x":10,"y":20.5}}"#
            ),
            Some(Control::TestInput {
                input: TestInput::Click { x: 10.0, y: 20.5 }
            })
        );
        assert_eq!(
            decode::<Control>(
                r#"@autopilot {"type":"test-input","input":{"kind":"drag","x":1,"y":2,"to_x":3,"to_y":4}}"#
            ),
            Some(Control::TestInput {
                input: TestInput::Drag {
                    x: 1.0,
                    y: 2.0,
                    to_x: 3.0,
                    to_y: 4.0
                }
            })
        );
        assert_eq!(decode::<ControlEvent>("[gpui] some log line"), None);
        assert_eq!(decode::<ControlEvent>(r#"{"type":"closed"}"#), None);
    }

    #[test]
    fn view_state_round_trips_and_tolerates_a_missing_or_bad_file() {
        let dir = std::env::temp_dir().join(format!("ap-view-state-{}", std::process::id()));
        let path = dir.join("native-engineering.json");
        assert_eq!(ViewState::load(&path), ViewState::default());
        let state = ViewState {
            project_id: Some("proj_1".into()),
            open_projects: vec!["proj_2".into(), "proj_1".into()],
            screen: Some(ViewId::new(ViewId::PLANNING)),
            project_views: [("proj_1".to_owned(), "design".to_owned())].into_iter().collect(),
            views: [(
                "planning".to_owned(),
                serde_json::json!({ "tab": "board", "contextHidden": true }),
            )]
            .into_iter()
            .collect(),
            workspace: Some(crate::layout::WorkspaceConfig::default()),
            voice: crate::voice::VoiceSettings::default(),
            panel_sizes: {
                let mut sizes = crate::panel_sizes::PanelSizes::default();
                sizes.set(
                    Some("proj_1"),
                    &crate::panel_sizes::panels::ENGINEERING_SIDEBAR,
                    400.,
                );
                sizes
            },
        };
        state.save(&path).expect("save");
        assert_eq!(ViewState::load(&path), state);
        std::fs::write(&path, "{not json").expect("write");
        assert_eq!(ViewState::load(&path), ViewState::default());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn view_ids_keep_the_names_the_built_in_views_went_by() {
        assert_eq!(ViewId::new(" Workspace "), ViewId::ENGINEERING);
        assert_eq!(ViewId::new("board"), ViewId::PLANNING);
        assert_eq!(ViewId::new("machines"), ViewId::SETTINGS);
        assert_eq!(ViewId::new("acme.kanban"), "acme.kanban");
        let route: Route = serde_json::from_str(r#"{"screen":"runtimes"}"#).expect("route");
        assert_eq!(route.view, ViewId::SETTINGS);
    }

    #[test]
    fn routes_become_native_identifiers() {
        assert_eq!(
            Route::workstream("ws_1").native_url(),
            "autopilot://engineering/workstream/ws_1"
        );
        assert_eq!(
            Route::view(ViewId::PLANNING).native_url(),
            "autopilot://planning"
        );
    }
}
