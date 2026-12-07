//! The workflow canvas on the stub graph, for a capture.
//!
//!   cargo run -p autopilot-plugin-workflow --example editor -- --capture out.png --capture-hidden
//!   cargo run -p autopilot-plugin-workflow --example editor -- --menu --capture menu.png --capture-hidden
//!   … --node design      the inspector for a node, with its options
//!   … --link planning    the inspector for the first line out of a node
//!   … --drop design      the Add menu after a line from a node is dropped on empty canvas
//!   … --tall               a 1280x1400 window, for an inspector with many options
//!   … --steps --fleet-harness <id> --node review
//!                               a workflow with the Review and Discovery plugin steps,
//!                               on a project whose worker default is that harness · opus;
//!                               Review has no choice, so it shows the default it runs on
//!   … --ci                 CI through Engineering: Main branch CI → Engineering, and
//!                               Engineering's ci.failed looped back to Engineering
//!   … --ci --menu          the Add node menu, the CI trigger first
//!   … --ci --node engineering   Engineering's CI retries option
//!   … --ci --node main     Main branch CI's attribution option
//!   … --steps --fleet-harness <id> --node discovery
//!                               Discovery's saved choice (`--discovery-harness`, default
//!                               `unavailable`, which the fleet does not offer)

use autopilot_plugin_workflow::{PreviewFixture, PreviewState, WorkflowScreen};
use autopilot_shared::api::{ApiClient, Harness, Project};
use autopilot_shared::layout::{InstalledPlugin, WorkspaceConfig};
use autopilot_shared::navigation;
use autopilot_shared::projects::workflow::{default_project_workflow, ProjectWorkflow};
use autopilot_ui::theme::{color, theme, UI_FONT};
use autopilot_ui::{harness, harness_picker, ChoiceBuilder, Segmented};
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, IntoElement, Render, Window, WindowBounds,
    WindowOptions,
};
use serde_json::{json, Value};

struct Preview {
    screen: gpui::Entity<WorkflowScreen>,
    views: Vec<String>,
    active: usize,
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(color(base.bg))
            .text_color(color(base.text))
            .font_family(UI_FONT)
            .child(
                div()
                    .h(px(42.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_end()
                    .px(px(14.))
                    .bg(color(base.panel))
                    .border_b_1()
                    .border_color(color(base.line))
                    .child(Segmented::new("views").items(self.views.iter().cloned()).selected(self.active)),
            )
            .child(div().flex_1().min_h_0().child(self.screen.clone()))
    }
}

fn view_labels(workflow: &ProjectWorkflow, plugins: &[InstalledPlugin]) -> Vec<String> {
    let mut config = WorkspaceConfig::default();
    config.plugins.extend(plugins.iter().cloned());
    let views = navigation::project_views(workflow, &config);
    views.into_iter().map(|view| view.title).collect()
}

/// A built-in server plugin as the control plane lists it, from its own manifest.
fn plugin(manifest: &str) -> InstalledPlugin {
    let manifest: Value = serde_json::from_str(manifest).expect("plugin.json parses");
    serde_json::from_value(json!({ "manifest": manifest, "enabled": true, "builtin": true })).expect("an installed plugin")
}

/// The default workflow with Discovery before Engineering and Review after it.
fn with_steps(discovery_harness: &str) -> ProjectWorkflow {
    let mut workflow = serde_json::to_value(default_project_workflow()).expect("workflow serialises");
    let nodes = workflow["nodes"].as_array_mut().expect("nodes");
    nodes.push(json!({ "id": "discovery", "title": "Discovery", "plugin": "autopilot.discovery", "agent": "autopilot.discovery/agent", "order": 4, "lead": false,
        "harness": { "adapter": discovery_harness, "model": "opus", "profileId": "prof_work" } }));
    nodes.push(json!({ "id": "review", "title": "Review", "plugin": "autopilot.review", "view": "autopilot.review/agent", "agent": "autopilot.review/agent", "order": 5, "lead": false }));
    let links = workflow["links"].as_array_mut().expect("links");
    links.retain(|link| !(link["from"] == "planning" && link["to"] == "engineering"));
    links.push(json!({ "from": "planning", "to": "discovery", "trigger": "ticket.ready" }));
    links.push(json!({ "from": "discovery", "to": "engineering", "trigger": "ticket.ready" }));
    links.push(json!({ "from": "engineering", "to": "review", "trigger": "pr.opened" }));
    serde_json::from_value(workflow).expect("a workflow")
}

/// The default workflow with CI going through Engineering: Main branch CI
/// sends a red main into it, and its own `ci.failed` loops back to it.
fn with_ci() -> ProjectWorkflow {
    let mut workflow = serde_json::to_value(default_project_workflow()).expect("workflow serialises");
    let nodes = workflow["nodes"].as_array_mut().expect("nodes");
    nodes.push(json!({ "id": "main", "title": "Main branch CI", "plugin": "autopilot.ci-responder", "view": "autopilot.ci-responder/main", "agent": "autopilot.ci-responder/main", "order": 5, "lead": false, "position": { "x": 320., "y": 400. } }));
    let links = workflow["links"].as_array_mut().expect("links");
    links.push(json!({ "from": "main", "to": "engineering", "trigger": "ci.status_changed" }));
    links.push(json!({ "from": "engineering", "to": "engineering", "trigger": "ci.failed" }));
    serde_json::from_value(workflow).expect("a workflow")
}

fn ci_fixture() -> PreviewFixture {
    PreviewFixture {
        plugins: vec![plugin(include_str!("../../../../../plugins/ci-responder/plugin.json"))],
        workflow: Some(with_ci()),
        project: None,
    }
}

fn steps_fixture(fleet_harness: &str, discovery_harness: &str) -> PreviewFixture {
    PreviewFixture {
        plugins: vec![
            plugin(include_str!("../../../../../plugins/review/plugin.json")),
            plugin(include_str!("../../../../../plugins/discovery/plugin.json")),
        ],
        workflow: Some(with_steps(discovery_harness)),
        project: Some(
            serde_json::from_value::<Project>(json!({
                "id": "proj_fixture",
                "name": "Autopilot",
                "configuration": { "planning": { "workerAdapter": fleet_harness, "workerModel": "opus" } }
            }))
            .expect("a project"),
        ),
    }
}

/// One harness this computer offers, with its models.
fn fleet(id: &str) -> Vec<Harness> {
    serde_json::from_value(json!([{
        "id": id, "name": "Fixture harness", "installed": true, "status": "ready", "adapter": id,
        "profiles": [{ "id": "prof_work", "name": "Work", "fileCount": 3, "account": { "kind": "vault", "status": "ready" } }],
        "instances": [{ "id": "i1", "harnessId": id, "runtimeId": "rt_1", "name": "Work", "profileId": "prof_work" }],
        "models": { "status": "ok", "models": [
            { "id": "opus", "label": "Opus", "default": false },
            { "id": "sonnet", "label": "Sonnet", "default": true }
        ] }
    }]))
    .expect("harness fixture")
}

fn main() {
    let mut state = PreviewState::Plain;
    let mut steps = false;
    let mut ci = false;
    let mut tall = false;
    let mut fleet_harness = "fixture".to_owned();
    let mut discovery_harness = "unavailable".to_owned();
    let capture = harness::fixture_flags(|arg, value| match arg {
        "--steps" => steps = true,
        "--ci" => ci = true,
        "--tall" => tall = true,
        "--fleet-harness" => fleet_harness = value().unwrap_or_default(),
        "--discovery-harness" => discovery_harness = value().unwrap_or_default(),
        "--menu" => state = PreviewState::Menu,
        "--node" => state = PreviewState::Node(value().unwrap_or_default()),
        "--link" => state = PreviewState::Link(value().unwrap_or_default()),
        "--drop" => state = PreviewState::Dropped(value().unwrap_or_default()),
        _ => {}
    });

    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        // Nothing listens on this port: the catalog shows the fixture's harnesses.
        let catalog = harness_picker::init(ApiClient::new("http://127.0.0.1:9"), cx);
        catalog.update(cx, |catalog, cx| catalog.show(fleet(&fleet_harness), Vec::new(), cx));
        let fixture = if ci {
            ci_fixture()
        } else if steps {
            steps_fixture(&fleet_harness, &discovery_harness)
        } else {
            PreviewFixture::default()
        };
        let views = {
            let workflow = fixture.workflow.clone().unwrap_or_else(|| default_project_workflow().clone());
            view_labels(&workflow, &fixture.plugins)
        };
        let active = views.iter().position(|title| title == "Workflow").unwrap_or(0);
        let bounds = Bounds::centered(None, size(px(1280.), px(if tall { 1400. } else { 760. })), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("Workflow".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            cx.new(|cx| {
                let screen = cx.new(|cx| WorkflowScreen::preview(state.clone(), fixture.clone(), cx));
                if let Some(request) = capture.request() {
                    harness::capture_after(request, window, cx);
                }
                Preview { screen, views: views.clone(), active }
            })
        });
        if window.is_err() {
            cx.quit();
        }
        if !capture.hide_window() {
            cx.activate(true);
        }
    });
}
