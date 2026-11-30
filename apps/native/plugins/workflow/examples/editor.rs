//! The workflow canvas on the stub graph, for a capture.
//!
//!   cargo run -p autopilot-plugin-workflow --example editor -- --capture out.png --capture-hidden
//!   cargo run -p autopilot-plugin-workflow --example editor -- --menu --capture menu.png --capture-hidden
//!   … --node design      the inspector for a node, with its options
//!   … --link planning    the inspector for the first line out of a node
//!   … --drop design      the Add menu after a line from a node is dropped on empty canvas
//!   … --steps --fleet-harness <id> --node review
//!                               a workflow with the Review and Discovery plugin steps,
//!                               on a project whose worker default is that harness · opus;
//!                               Review has no choice, so it shows the default it runs on
//!   … --ci                 the default workflow with both CI triggers: Main branch CI →
//!                               CI fix → Engineering, and Ticket branch CI → Engineering
//!   … --ci --menu          the Add node menu, CI triggers first
//!   … --ci --node branch   the Ticket branch CI trigger's attempts
//!   … --steps --fleet-harness <id> --node discovery
//!                               Discovery's saved choice (`--discovery-harness`, default
//!                               `unavailable`, which the fleet does not offer)

use autopilot_plugin_workflow::{PreviewFixture, PreviewState, WorkflowScreen};
use autopilot_shared::api::{ApiClient, Harness, Project};
use autopilot_shared::layout::InstalledPlugin;
use autopilot_shared::projects::workflow::{default_project_workflow, ProjectWorkflow};
use autopilot_ui::{harness, harness_picker};
use serde_json::{json, Value};
use autopilot_ui::theme::{color, theme, UI_FONT};
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, IntoElement, Render, Window, WindowBounds,
    WindowOptions,
};

struct Preview {
    screen: gpui::Entity<WorkflowScreen>,
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div()
            .size_full()
            .bg(color(base.bg))
            .text_color(color(base.text))
            .font_family(UI_FONT)
            .child(self.screen.clone())
    }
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
    nodes.push(json!({ "id": "review", "title": "Review", "plugin": "autopilot.review", "agent": "autopilot.review/agent", "order": 5, "lead": false }));
    let links = workflow["links"].as_array_mut().expect("links");
    links.retain(|link| !(link["from"] == "planning" && link["to"] == "engineering"));
    links.push(json!({ "from": "planning", "to": "discovery", "trigger": "ticket.ready" }));
    links.push(json!({ "from": "discovery", "to": "engineering", "trigger": "ticket.ready" }));
    links.push(json!({ "from": "engineering", "to": "review", "trigger": "pr.opened" }));
    serde_json::from_value(workflow).expect("a workflow")
}

/// The default workflow with the CI plugin's triggers placed and linked on.
fn with_ci() -> ProjectWorkflow {
    let mut workflow = serde_json::to_value(default_project_workflow()).expect("workflow serialises");
    let nodes = workflow["nodes"].as_array_mut().expect("nodes");
    let at = |x: f64, y: f64| json!({ "x": x, "y": y });
    nodes.push(json!({ "id": "main", "title": "Main branch CI", "plugin": "autopilot.ci-responder", "agent": "autopilot.ci-responder/main", "order": 5, "lead": false, "position": at(36., 360.) }));
    nodes.push(json!({ "id": "fix", "title": "CI fix", "plugin": "autopilot.ci-responder", "agent": "autopilot.ci-responder/fix", "order": 6, "lead": false, "position": at(320., 360.) }));
    nodes.push(json!({ "id": "branch", "title": "Ticket branch CI", "plugin": "autopilot.ci-responder", "agent": "autopilot.ci-responder/branch", "order": 7, "lead": false, "position": at(320., 480.) }));
    let links = workflow["links"].as_array_mut().expect("links");
    links.push(json!({ "from": "main", "to": "fix", "trigger": "ci.status_changed" }));
    links.push(json!({ "from": "fix", "to": "engineering", "trigger": "ticket.ready" }));
    links.push(json!({ "from": "branch", "to": "engineering", "trigger": "ci.branch_failed" }));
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
    let mut fleet_harness = "fixture".to_owned();
    let mut discovery_harness = "unavailable".to_owned();
    let capture = harness::fixture_flags(|arg, value| match arg {
        "--steps" => steps = true,
        "--ci" => ci = true,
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
        let bounds = Bounds::centered(None, size(px(1100.), px(720.)), cx);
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
                Preview { screen }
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
