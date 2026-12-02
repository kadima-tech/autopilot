//! The Environments page of a project's settings, rendered from a fixture
//! ledger (the app's own capture cannot click the tab).
//!
//!   cargo run -p autopilot-plugin-projects --example project_environments -- \
//!     --scene before|after --capture out.png --capture-delay-ms 1500 \
//!     --exit-after-capture --capture-hidden
//!
//! `before` is a project nothing was detected for: Production is a derived
//! placeholder whose state is unknown and whose release is blocked. `after` is
//! the same project once detection read its CI and deployments.

use autopilot_plugin_projects::ProjectsScreen;
use autopilot_shared::api::{ApiClient, Project};
use autopilot_shared::environments::EnvironmentLedger;
use autopilot_ui::harness;
use autopilot_ui::theme::{color, theme};
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, Entity, TitlebarOptions, Window,
    WindowBounds, WindowOptions,
};
use serde_json::{json, Value};

struct Root {
    screen: Entity<ProjectsScreen>,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div()
            .size_full()
            .flex()
            .bg(color(base.bg))
            .text_color(color(base.text))
            .child(self.screen.clone())
    }
}

fn environment(id: &str, name: &str, kind: &str, extra: Value) -> Value {
    let mut value = json!({
        "id": id, "projectId": "proj_1", "name": name, "kind": kind,
        "protected": kind == "production", "provider": "none", "derived": true,
        "state": { "health": "unknown", "source": "unknown",
            "detail": "No state provider is connected for this environment." },
        "blockers": [], "createdAt": "2026-11-13T10:00:00.000Z", "updatedAt": "2026-11-13T10:00:00.000Z"
    });
    for (key, replacement) in extra.as_object().into_iter().flatten() {
        value[key] = replacement.clone();
    }
    value
}

fn ledger(scene: &str) -> EnvironmentLedger {
    let value = if scene == "after" {
        let production = environment(
            "env_prod",
            "Production",
            "production",
            json!({
                "derived": false, "provider": "repository", "url": "https://talebuddy.app",
                "repositoryId": "repo_1", "repositoryName": "talebuddy",
                "releaseFlow": { "readFrom": "deployment", "deployment": "production",
                    "workflow": "deploy.yml", "branch": "main" },
                "detection": { "confidence": "high", "source": "GitHub deployments",
                    "detectedAt": "2026-11-13T11:58:00.000Z",
                    "evidence": [
                        "GitHub environment “production” has 14 deployments, the latest on 2026-11-13.",
                        "Workflow “Deploy” (deploy.yml) deploys to the “production” environment."
                    ] },
                "state": { "health": "healthy", "source": "provider", "stale": false,
                    "commit": "d3d3d3d3d3d3d3d3", "deployedAt": "2026-11-13T11:00:00.000Z",
                    "checkedAt": "2026-11-13T11:59:00.000Z" },
            }),
        );
        json!({
            "projectId": "proj_1",
            "environments": [production, environment("env_prev", "Preview", "preview", json!({}))],
            "candidate": { "version": "e4e4e4e", "commit": "e4e4e4e4e4e4e4e4e4", "source": "repository",
                "detectedAt": "2026-11-13T11:30:00.000Z",
                "features": [{ "id": "ptask_2", "title": "Story sharing links", "status": "done" }] },
            "releases": []
        })
    } else {
        let production = environment(
            "env_prod",
            "Production",
            "production",
            json!({ "blockers": [
                { "kind": "state", "key": "unknown", "label": "Deployment state is unknown",
                  "detail": "No state provider is connected for this environment." },
                { "kind": "candidate", "key": "candidate", "label": "No merged change is ready to release",
                  "detail": "Merge a change first; the production candidate is the newest unreleased merge." }
            ] }),
        );
        json!({
            "projectId": "proj_1",
            "environments": [production, environment("env_prev", "Preview", "preview", json!({}))],
            "candidate": { "source": "unknown", "features": [] },
            "releases": []
        })
    };
    serde_json::from_value(value).unwrap_or_default()
}

fn main() {
    let mut scene = "after".to_owned();
    let capture = harness::fixture_flags(|flag, value| {
        if flag == "--scene" {
            if let Some(name) = value() {
                scene = name;
            }
        }
    });
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(1280.), px(900.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Project environments".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            cx.new(|cx| {
                if let Some(request) = capture.request() {
                    harness::capture_after(request, window, cx);
                }
                let project: Project = serde_json::from_value(json!({
                    "id": "proj_1", "name": "Talebuddy", "slug": "talebuddy", "stage": "active",
                    "description": "Bedtime stories.", "organization": "acme",
                    "repositories": [{ "id": "repo_1", "name": "talebuddy", "hasRemote": true,
                        "provider": "github", "defaultBranch": "main" }]
                }))
                .unwrap_or_default();
                let screen = cx.new(|cx| {
                    let mut screen = ProjectsScreen::settings(
                        ApiClient::new("http://127.0.0.1:1".to_owned()),
                        cx,
                    );
                    screen.set_data(vec![project], Vec::new(), Vec::new(), Vec::new(), cx);
                    screen.show_environments("proj_1".to_owned(), ledger(&scene), cx);
                    screen
                });
                Root { screen }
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
