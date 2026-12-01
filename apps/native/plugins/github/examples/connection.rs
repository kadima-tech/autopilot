//! A project's GitHub Issues panel, rendered from a fixture connection.
//! Nothing is fetched: the API client points at a closed port, so the shared
//! account status reads as unavailable.
//!
//!   cargo run -p autopilot-plugin-github --example connection [-- --state missing-scopes] [--capture out.png]
//!
//! `--state` is one of missing-scopes (default: authorized before Autopilot
//! asked for `read:packages`), connected, or needs-reauth. `--width` sets the
//! window width (default 1180). `--capture-hidden` captures without ever
//! showing the window.

use autopilot_plugin::{Host, PanelSubject, Registry, ViewContext, Workspace};
use autopilot_plugin_github::GithubPlugin;
use autopilot_shared::api::{ApiClient, Project};
use autopilot_shared::layout::WorkspaceConfig;
use autopilot_shared::present::ProjectScope;
use autopilot_ui::harness;
use autopilot_ui::markdown::LinkHandler;
use autopilot_ui::theme::{color, theme, UI_FONT};
use gpui::{
    div, prelude::*, px, size, AnyView, App, Application, Bounds, Context, TitlebarOptions,
    Window, WindowBounds, WindowOptions,
};
use serde_json::json;
use std::rc::Rc;

fn project(state: &str) -> Project {
    let scopes = if state == "missing-scopes" {
        json!(["repo", "workflow"])
    } else {
        json!(["repo", "workflow", "read:packages"])
    };
    let missing = if state == "missing-scopes" {
        json!(["read:packages"])
    } else {
        json!([])
    };
    let auth = if state == "needs-reauth" {
        json!({ "state": "needs_reauth", "message": "GitHub rejected the saved credential (Bad credentials). Reconnect GitHub to resume issue sync and delivery." })
    } else {
        json!({ "state": "connected", "message": null })
    };
    serde_json::from_value(json!({
        "id": "proj_fixture",
        "name": "VEED",
        "integrations": [{
            "id": "int_github",
            "provider": "github",
            "name": "GitHub Issues",
            "enabled": true,
            "configured": true,
            "config": {
                "hasToken": true,
                "tokenSource": "oauth",
                "oauthLogin": "sjaakiejj",
                "oauthScopes": scopes,
                "oauthMissingScopes": missing,
                "oauthAvailable": true,
                "sharedCredential": true,
                "repository": "veed/app",
                "owner": "veed",
                "repo": "app",
                "importIssues": true,
                "exportTasks": true,
                "autoStart": true,
                "excludeLabels": []
            },
            "auth": auth,
            "status": { "state": "ok", "message": null },
            "lastSyncedAt": null
        }]
    }))
    .expect("the fixture project parses")
}

struct Root(AnyView);

impl Render for Root {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div()
            .size_full()
            .flex()
            .flex_col()
            .p(px(24.))
            .bg(color(base.bg))
            .text_color(color(base.text))
            .font_family(UI_FONT)
            .child(self.0.clone())
    }
}

fn main() {
    let mut state = "missing-scopes".to_owned();
    let mut width = 1180.;
    let capture = harness::fixture_flags(|arg, value| match arg {
        "--state" => state = value().unwrap_or_default(),
        "--width" => width = value().and_then(|w| w.parse().ok()).unwrap_or(width),
        _ => {}
    });
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(width), px(900.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("GitHub Issues".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            let project = project(&state);
            let id = project.id.clone();
            let mut workspace =
                Workspace::new(ProjectScope::Project(id.clone()), WorkspaceConfig::default());
            workspace.projects = vec![project];
            workspace.loaded = true;
            let mut registry = Registry::default();
            registry.install(&GithubPlugin);
            let registry = Rc::new(registry);
            let context = ViewContext::new(
                ApiClient::new("http://127.0.0.1:9"),
                LinkHandler::new(|_, _| {}),
                cx.new(|_| workspace),
                Host::new(|_| {}),
                cx.focus_handle(),
                registry.clone(),
            );
            let panel = registry
                .create_panel(
                    "autopilot.github/connection",
                    context,
                    PanelSubject::project(id),
                    window,
                    cx,
                )
                .expect("the GitHub plugin registers its connection panel");
            cx.new(|cx| {
                if let Some(request) = capture.request() {
                    harness::capture_after(request, window, cx);
                }
                Root(panel.element())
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
