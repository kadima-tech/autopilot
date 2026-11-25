//! The app's resizable sidebars and panels: each one's default, minimum and
//! maximum width, and the widths the user dragged them to, kept per project
//! in the window's state file. A panel with no saved width shows its default,
//! so a new project starts on the defaults and a reset forgets the width.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// One resizable sidebar or panel. `id` is what its width is saved under.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelSpec {
    pub id: &'static str,
    pub default: f32,
    pub min: f32,
    pub max: f32,
}

impl PanelSpec {
    /// `width` kept between the panel's minimum and maximum, in whole points.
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
    }
}

/// Every resizable panel in the app, at the width it had before it could be
/// resized.
pub mod panels {
    use super::{panel, PanelSpec};

    /// Engineering's workstream sidebar.
    pub const ENGINEERING_SIDEBAR: PanelSpec = panel("engineering.sidebar", 320., 220., 560.);
    /// The changed files beside a workstream's diff.
    pub const ENGINEERING_FILES: PanelSpec = panel("engineering.files", 260., 160., 520.);
    /// Design's list of design tasks.
    pub const DESIGN_LIST: PanelSpec = panel("design.list", 320., 220., 560.);
    /// The annotations beside a design option in the viewer.
    pub const DESIGN_ANNOTATIONS: PanelSpec = panel("design.annotations", 300., 220., 560.);
    /// The Projects screen's list of projects.
    pub const PROJECTS_LIST: PanelSpec = panel("projects.list", 320., 220., 560.);
    /// The section list on a project's settings.
    pub const PROJECTS_SETTINGS_NAV: PanelSpec = panel("projects.settingsNav", 196., 150., 360.);
    /// Planning's active-work panel beside the chat.
    pub const PLANNING_CONTEXT: PanelSpec = panel("planning.context", 300., 220., 560.);
    /// Planning's list of notes.
    pub const PLANNING_NOTES: PanelSpec = panel("planning.notes", 340., 220., 600.);
    /// The source note and drafts beside a refinement chat.
    pub const PLANNING_REFINEMENT: PanelSpec = panel("planning.refinement", 380., 300., 720.);
    /// The canvas inspector.
    pub const CANVAS_INSPECTOR: PanelSpec = panel("canvas.inspector", 258., 220., 520.);
    /// The canvas agent's pending changes beside the board.
    pub const CANVAS_AGENT: PanelSpec = panel("canvas.agent", 258., 220., 520.);
    /// The section list in Settings.
    pub const SETTINGS_NAV: PanelSpec = panel("settings.nav", 190., 150., 360.);

    pub const ALL: [PanelSpec; 12] = [
        ENGINEERING_SIDEBAR,
        ENGINEERING_FILES,
        DESIGN_LIST,
        DESIGN_ANNOTATIONS,
        PROJECTS_LIST,
        PROJECTS_SETTINGS_NAV,
        PLANNING_CONTEXT,
        PLANNING_NOTES,
        PLANNING_REFINEMENT,
        CANVAS_INSPECTOR,
        CANVAS_AGENT,
        SETTINGS_NAV,
    ];
}

/// Which edge of a panel the user drags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    /// A panel on the left of what it sits beside: its right edge moves.
    Right,
    /// A panel on the right: its left edge moves.
    Left,
}

impl Edge {
    /// The width a panel spanning `left..right` gets when its edge is dragged
    /// to `pointer`; the opposite edge stays put.
    pub fn dragged_width(self, left: f32, right: f32, pointer: f32) -> f32 {
        match self {
            Self::Right => pointer - left,
            Self::Left => right - pointer,
        }
    }
}

/// The key the All Work scope's widths are saved under.
pub const ALL_WORK: &str = "*";

fn scope_key(project: Option<&str>) -> &str {
    project.unwrap_or(ALL_WORK)
}

/// The widths the user chose, per project (`*` for All Work) and panel id.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PanelSizes(BTreeMap<String, BTreeMap<String, f32>>);

impl PanelSizes {
    /// The panel's width in this project: what the user chose, or its default.
    pub fn width(&self, project: Option<&str>, spec: &PanelSpec) -> f32 {
        self.saved(project, spec).unwrap_or(spec.default)
    }

    /// The width the user chose for the panel in this project, if any.
    pub fn saved(&self, project: Option<&str>, spec: &PanelSpec) -> Option<f32> {
        self.0
            .get(scope_key(project))
            .and_then(|sizes| sizes.get(spec.id))
            .map(|width| spec.clamp(*width))
    }

    /// Keep `width` (clamped) for the panel in this project. Whether it
    /// changed what is shown.
    pub fn set(&mut self, project: Option<&str>, spec: &PanelSpec, width: f32) -> bool {
        let width = spec.clamp(width);
        if self.saved(project, spec) == Some(width) {
            return false;
        }
        if width == spec.default {
            return self.reset(project, spec);
        }
        self.0
            .entry(scope_key(project).to_owned())
            .or_default()
            .insert(spec.id.to_owned(), width);
        true
    }

    /// Back to the panel's default in this project. Whether anything changed.
    pub fn reset(&mut self, project: Option<&str>, spec: &PanelSpec) -> bool {
        let key = scope_key(project);
        let Some(sizes) = self.0.get_mut(key) else {
            return false;
        };
        let removed = sizes.remove(spec.id).is_some();
        if sizes.is_empty() {
            self.0.remove(key);
        }
        removed
    }

    /// Every panel back to its default in this project.
    pub fn reset_all(&mut self, project: Option<&str>) -> bool {
        self.0.remove(scope_key(project)).is_some()
    }

    /// Whether any panel in this project has a width the user chose.
    pub fn is_customised(&self, project: Option<&str>) -> bool {
        self.0.contains_key(scope_key(project))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The palette action that puts every panel back to its default size.
pub const RESET_PANELS: &str = "Reset panel sizes";
/// What a resize handle says on hover.
pub const HANDLE_HINT: &str = "Drag to resize · double-click to reset";

#[cfg(test)]
mod tests {
    use super::panels::{ENGINEERING_SIDEBAR as SIDEBAR, PLANNING_CONTEXT};
    use super::*;

    #[test]
    fn a_project_with_nothing_saved_shows_the_defaults() {
        let sizes = PanelSizes::default();
        assert_eq!(sizes.width(Some("proj_1"), &SIDEBAR), 320.);
        assert_eq!(sizes.width(None, &PLANNING_CONTEXT), 300.);
    }

    #[test]
    fn widths_are_kept_per_project() {
        let mut sizes = PanelSizes::default();
        assert!(sizes.set(Some("proj_1"), &SIDEBAR, 400.));
        assert!(sizes.set(None, &SIDEBAR, 260.));
        assert_eq!(sizes.width(Some("proj_1"), &SIDEBAR), 400.);
        assert_eq!(sizes.width(None, &SIDEBAR), 260.);
        assert_eq!(
            sizes.width(Some("proj_2"), &SIDEBAR),
            320.,
            "a new project starts on the default"
        );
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
        sizes.set(Some("p"), &PLANNING_CONTEXT, 400.);
        assert!(sizes.reset(Some("p"), &SIDEBAR));
        assert_eq!(sizes.width(Some("p"), &SIDEBAR), 320.);
        assert!(!sizes.reset(Some("p"), &SIDEBAR));
        assert!(sizes.reset_all(Some("p")));
        assert_eq!(sizes.width(Some("p"), &PLANNING_CONTEXT), 300.);
        assert!(sizes.is_empty());
    }

    #[test]
    fn dragging_back_to_the_default_saves_nothing() {
        let mut sizes = PanelSizes::default();
        sizes.set(Some("p"), &SIDEBAR, 400.);
        assert!(sizes.set(Some("p"), &SIDEBAR, 320.));
        assert!(!sizes.is_customised(Some("p")));
        assert!(
            !sizes.set(Some("p"), &SIDEBAR, 320.),
            "an unchanged width is no change"
        );
    }

    #[test]
    fn the_dragged_edge_moves_and_the_other_stays() {
        assert_eq!(Edge::Right.dragged_width(100., 420., 500.), 400.);
        assert_eq!(Edge::Left.dragged_width(900., 1200., 800.), 400.);
    }

    #[test]
    fn every_panel_has_a_unique_id_and_its_default_within_its_bounds() {
        let mut ids: Vec<_> = panels::ALL.iter().map(|spec| spec.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), panels::ALL.len());
        for spec in panels::ALL {
            assert!(
                spec.min <= spec.default && spec.default <= spec.max,
                "{}",
                spec.id
            );
        }
    }

    #[test]
    fn sizes_round_trip_through_the_state_file() {
        let mut sizes = PanelSizes::default();
        sizes.set(Some("proj_1"), &SIDEBAR, 400.);
        let text = serde_json::to_string(&sizes).expect("json");
        assert_eq!(text, r#"{"proj_1":{"engineering.sidebar":400.0}}"#);
        assert_eq!(
            serde_json::from_str::<PanelSizes>(&text).expect("sizes"),
            sizes
        );
    }
}
