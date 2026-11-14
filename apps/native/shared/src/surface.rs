//! The app's screens and routes, the state file a window restores, and the
//! optional stdin/stdout control channel (`--control`) that end-to-end checks
//! use to drive and capture the window: [`Control`] in, [`ControlEvent`] out,
//! newline-delimited JSON. A closed stdin ends a controlled process.

use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Screen {
    Engineering,
    Planning,
    Projects,
    Design,
    Settings,
}

impl Screen {
    pub const ALL: [Screen; 5] = [
        Screen::Engineering,
        Screen::Planning,
        Screen::Projects,
        Screen::Design,
        Screen::Settings,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Screen::Engineering => "engineering",
            Screen::Planning => "planning",
            Screen::Projects => "projects",
            Screen::Design => "design",
            Screen::Settings => "settings",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "engineering" | "workspace" => Some(Screen::Engineering),
            "planning" | "board" => Some(Screen::Planning),
            "projects" => Some(Screen::Projects),
            "design" => Some(Screen::Design),
            "settings" | "runtimes" | "machines" => Some(Screen::Settings),
            _ => None,
        }
    }
}

impl fmt::Display for Screen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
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

    /// A stable identifier for this route in the native app, used in bug
    /// reports and diagnostics.
    pub fn native_url(&self) -> String {
        let mut url = format!("autopilot://{}", self.screen.as_str());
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
    Ready { screen: Screen },
}

/// What the window restores when it is started without a route (`--state`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ViewState {
    pub workstream_id: Option<String>,
    pub tab: Option<String>,
    /// The selected project tab; `None` is All Work.
    pub project_id: Option<String>,
    /// The projects whose tabs are open, in tab order. Empty means no project
    /// tabs, not "every project"; the tab bar is explicit membership.
    pub open_projects: Vec<String>,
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
    /// The Planning board's search, reveal toggles, scope and "who you are".
    pub planning_board: crate::planning::board::BoardFilters,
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
            screen: Screen::Projects,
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
            workstream_id: Some("ws_1".into()),
            tab: Some("changes".into()),
            project_id: Some("proj_1".into()),
            open_projects: vec!["proj_2".into(), "proj_1".into()],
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
            planning_board: crate::planning::board::BoardFilters {
                query: "checkout".into(),
                ..Default::default()
            },
        };
        state.save(&path).expect("save");
        assert_eq!(ViewState::load(&path), state);
        std::fs::write(&path, "{not json").expect("write");
        assert_eq!(ViewState::load(&path), ViewState::default());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_state_file_from_before_open_tabs_restores_none() {
        let state: ViewState =
            serde_json::from_str(r#"{"projectId":"proj_1","screen":"engineering"}"#)
                .expect("older state");
        assert_eq!(state.project_id.as_deref(), Some("proj_1"));
        assert!(state.open_projects.is_empty());
    }

    #[test]
    fn routes_become_native_identifiers() {
        assert_eq!(
            Route::workstream("ws_1").native_url(),
            "autopilot://engineering/workstream/ws_1"
        );
        assert_eq!(
            Route::screen(Screen::Planning).native_url(),
            "autopilot://planning"
        );
    }
}
