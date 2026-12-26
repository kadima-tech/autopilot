use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelSpec {
    pub id: &'static str,
    pub default: f32,
    pub min: f32,
    pub max: f32,
    /// One size for the whole app and not one for each project.
    pub shared: bool,
}

impl PanelSpec {
    /// In whole points.
    pub fn clamp(&self, width: f32) -> f32 {
        if width.is_finite() {
            width.round().clamp(self.min, self.max)
        } else {
            self.default
        }
    }
}

const fn panel(id: &'static str, default: f32, min: f32, max: f32) -> PanelSpec {
    PanelSpec {
        id,
        default,
        min,
        max,
        shared: false,
    }
}

const fn shared(spec: PanelSpec) -> PanelSpec {
    PanelSpec { shared: true, ..spec }
}

pub mod panels {
    use super::{panel, shared, PanelSpec};

    pub const SHELL_SIDEBAR: PanelSpec = shared(panel("shell.sidebar", 310., 240., 480.));
    pub const SHELL_TERMINAL: PanelSpec = shared(panel("shell.terminal", 280., 140., 900.));
    pub const ENGINEERING_SIDEBAR: PanelSpec = panel("engineering.sidebar", 320., 220., 560.);
    pub const ENGINEERING_FILES: PanelSpec = panel("engineering.files", 260., 160., 520.);
    pub const ENGINEERING_WORKFLOW: PanelSpec = panel("engineering.workflow", 340., 260., 560.);
    pub const DESIGN_LIST: PanelSpec = panel("design.list", 320., 220., 560.);
    pub const DESIGN_ANNOTATIONS: PanelSpec = panel("design.annotations", 300., 220., 560.);
    pub const PROJECTS_LIST: PanelSpec = panel("projects.list", 320., 220., 560.);
    pub const PROJECTS_SETTINGS_NAV: PanelSpec = panel("projects.settingsNav", 196., 150., 360.);
    pub const PLANNING_IN_FLIGHT: PanelSpec = panel("planning.inFlight", 520., 300., 720.);
    pub const PLANNING_NOTES: PanelSpec = panel("planning.notes", 340., 220., 600.);
    pub const PLANNING_REFINEMENT: PanelSpec = panel("planning.refinement", 380., 300., 720.);
    pub const CANVAS_INSPECTOR: PanelSpec = panel("canvas.inspector", 258., 220., 520.);
    pub const CANVAS_AGENT: PanelSpec = panel("canvas.agent", 258., 220., 520.);
    pub const SETTINGS_NAV: PanelSpec = panel("settings.nav", 190., 150., 360.);

    pub const ALL: [PanelSpec; 15] = [
        SHELL_SIDEBAR,
        SHELL_TERMINAL,
        ENGINEERING_SIDEBAR,
        ENGINEERING_FILES,
        ENGINEERING_WORKFLOW,
        DESIGN_LIST,
        DESIGN_ANNOTATIONS,
        PROJECTS_LIST,
        PROJECTS_SETTINGS_NAV,
        PLANNING_IN_FLIGHT,
        PLANNING_NOTES,
        PLANNING_REFINEMENT,
        CANVAS_INSPECTOR,
        CANVAS_AGENT,
        SETTINGS_NAV,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Right,
    Left,
    Top,
}

impl Edge {
    /// `start` and `end` are the panel's left and right, or its top and bottom.
    pub fn dragged_size(self, start: f32, end: f32, pointer: f32) -> f32 {
        match self {
            Self::Right => pointer - start,
            Self::Left | Self::Top => end - pointer,
        }
    }
}

pub const ALL_WORK: &str = "*";

fn scope_key(project: Option<&str>) -> &str {
    project.unwrap_or(ALL_WORK)
}

fn key_of<'a>(project: Option<&'a str>, spec: &PanelSpec) -> &'a str {
    scope_key(project.filter(|_| !spec.shared))
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PanelSizes(BTreeMap<String, BTreeMap<String, f32>>);

impl PanelSizes {
    pub fn width(&self, project: Option<&str>, spec: &PanelSpec) -> f32 {
        self.saved(project, spec).unwrap_or(spec.default)
    }

    pub fn saved(&self, project: Option<&str>, spec: &PanelSpec) -> Option<f32> {
        self.0
            .get(key_of(project, spec))
            .and_then(|sizes| sizes.get(spec.id))
            .map(|width| spec.clamp(*width))
    }

    pub fn set(&mut self, project: Option<&str>, spec: &PanelSpec, width: f32) -> bool {
        let width = spec.clamp(width);
        if self.saved(project, spec) == Some(width) {
            return false;
        }
        if width == spec.default {
            return self.reset(project, spec);
        }
        self.0
            .entry(key_of(project, spec).to_owned())
            .or_default()
            .insert(spec.id.to_owned(), width);
        true
    }

    pub fn reset(&mut self, project: Option<&str>, spec: &PanelSpec) -> bool {
        let key = key_of(project, spec);
        let Some(sizes) = self.0.get_mut(key) else {
            return false;
        };
        let removed = sizes.remove(spec.id).is_some();
        if sizes.is_empty() {
            self.0.remove(key);
        }
        removed
    }

    pub fn reset_all(&mut self, project: Option<&str>) -> bool {
        let shared = panels::ALL.iter().filter(|spec| spec.shared && self.reset(None, spec)).count();
        self.0.remove(scope_key(project)).is_some() || shared > 0
    }

    pub fn is_customised(&self, project: Option<&str>) -> bool {
        self.0.contains_key(scope_key(project))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

pub const RESET_PANELS: &str = "Reset panel sizes";
pub const HANDLE_HINT: &str = "Drag to resize · double-click to reset";

#[cfg(test)]
mod tests {
    use super::panels::{ENGINEERING_SIDEBAR as SIDEBAR, PLANNING_IN_FLIGHT, SHELL_SIDEBAR};
    use super::*;

    #[test]
    fn a_project_with_nothing_saved_shows_the_defaults() {
        let sizes = PanelSizes::default();
        assert_eq!(sizes.width(Some("proj_1"), &SIDEBAR), 320.);
        assert_eq!(sizes.width(None, &PLANNING_IN_FLIGHT), 520.);
    }

    #[test]
    fn widths_are_kept_per_project() {
        let mut sizes = PanelSizes::default();
        assert!(sizes.set(Some("proj_1"), &SIDEBAR, 400.));
        assert!(sizes.set(None, &SIDEBAR, 260.));
        assert_eq!(sizes.width(Some("proj_1"), &SIDEBAR), 400.);
        assert_eq!(sizes.width(None, &SIDEBAR), 260.);
        assert_eq!(sizes.width(Some("proj_2"), &SIDEBAR), 320., "a new project starts on the default");
    }

    #[test]
    fn a_width_stays_between_the_panels_minimum_and_maximum() {
        let mut sizes = PanelSizes::default();
        sizes.set(Some("p"), &SIDEBAR, 10.);
        assert_eq!(sizes.width(Some("p"), &SIDEBAR), SIDEBAR.min);
        sizes.set(Some("p"), &SIDEBAR, 5000.);
        assert_eq!(sizes.width(Some("p"), &SIDEBAR), SIDEBAR.max);
        assert_eq!(SIDEBAR.clamp(f32::NAN), SIDEBAR.default);
        assert_eq!(SIDEBAR.clamp(333.4), 333.);
    }

    #[test]
    fn a_saved_width_outside_the_bounds_is_shown_clamped() {
        let sizes: PanelSizes =
            serde_json::from_str(r#"{ "p": { "engineering.sidebar": 9000 } }"#).expect("sizes");
        assert_eq!(sizes.width(Some("p"), &SIDEBAR), SIDEBAR.max);
    }

    #[test]
    fn resetting_returns_to_the_default_and_forgets_the_width() {
        let mut sizes = PanelSizes::default();
        sizes.set(Some("p"), &SIDEBAR, 400.);
        sizes.set(Some("p"), &PLANNING_IN_FLIGHT, 400.);
        assert!(sizes.reset(Some("p"), &SIDEBAR));
        assert_eq!(sizes.width(Some("p"), &SIDEBAR), 320.);
        assert!(!sizes.reset(Some("p"), &SIDEBAR));
        assert!(sizes.reset_all(Some("p")));
        assert_eq!(sizes.width(Some("p"), &PLANNING_IN_FLIGHT), 520.);
        assert!(sizes.is_empty());
    }

    #[test]
    fn a_shared_panel_has_one_width_in_every_project() {
        let mut sizes = PanelSizes::default();
        assert!(sizes.set(Some("p"), &SHELL_SIDEBAR, 400.));
        assert_eq!(sizes.width(Some("q"), &SHELL_SIDEBAR), 400.);
        assert_eq!(sizes.width(None, &SHELL_SIDEBAR), 400.);
        assert!(sizes.reset_all(Some("q")));
        assert_eq!(sizes.width(Some("p"), &SHELL_SIDEBAR), SHELL_SIDEBAR.default);
    }

    #[test]
    fn dragging_back_to_the_default_saves_nothing() {
        let mut sizes = PanelSizes::default();
        sizes.set(Some("p"), &SIDEBAR, 400.);
        assert!(sizes.set(Some("p"), &SIDEBAR, 320.));
        assert!(!sizes.is_customised(Some("p")));
        assert!(!sizes.set(Some("p"), &SIDEBAR, 320.), "an unchanged width is no change");
    }

    #[test]
    fn the_dragged_edge_moves_and_the_other_stays() {
        assert_eq!(Edge::Right.dragged_size(100., 420., 500.), 400.);
        assert_eq!(Edge::Left.dragged_size(900., 1200., 800.), 400.);
        assert_eq!(Edge::Top.dragged_size(600., 860., 500.), 360.);
    }

    #[test]
    fn every_panel_has_a_unique_id_and_its_default_within_its_bounds() {
        let mut ids: Vec<_> = panels::ALL.iter().map(|spec| spec.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), panels::ALL.len());
        for spec in panels::ALL {
            assert!(spec.min <= spec.default && spec.default <= spec.max, "{}", spec.id);
        }
    }

    #[test]
    fn sizes_round_trip_through_the_state_file() {
        let mut sizes = PanelSizes::default();
        sizes.set(Some("proj_1"), &SIDEBAR, 400.);
        let text = serde_json::to_string(&sizes).expect("json");
        assert_eq!(text, r#"{"proj_1":{"engineering.sidebar":400.0}}"#);
        assert_eq!(serde_json::from_str::<PanelSizes>(&text).expect("sizes"), sizes);
    }
}
