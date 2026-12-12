//! The Services panel of a project's Repositories tab, rendered from a
//! fixture read model: what the committed compose file declares, with the
//! state the computers that run the services reported.
//!
//!   cargo run -p autopilot-plugin-projects --example project_services -- \
//!     --capture out.png --capture-delay-ms 1500 --exit-after-capture --capture-hidden
//!
//! `db` is shared: one running container, a database for each of two
//! workstreams. `search` gives each workstream a container of its own,
//! `legacy` failed to start, and `cache` has no `x-autopilot` key. The Mac
//! Studio has working Docker; the laptop's Docker is not running, so it is
//! not given this project's workstreams.

use autopilot_contracts::project_services::declaration;
use autopilot_plugin_projects::services::services_body;
use autopilot_contracts::project_services::{DOCKER_START_FIX, DOCKER_INSTALL_FIX};
use autopilot_shared::projects::services::{ProjectServicesView, ServiceComputerView, ServiceState};
use autopilot_ui::harness;
use autopilot_ui::theme::{color, theme};
use gpui::{div, prelude::*, px, size, App, Application, Bounds, Context, TitlebarOptions, Window, WindowBounds, WindowOptions};

const COMPOSE: &str = "services:
  db:
    image: postgres:17-alpine
    environment:
      POSTGRES_PASSWORD: dev
    ports: ['5432:5432']
    x-autopilot: true
  search:
    image: getmeili/meilisearch:v1.11
    ports: ['7700:7700']
    x-autopilot:
      share: false
  legacy:
    image: mariadb:11
    x-autopilot:
      env: LEGACY_DATABASE_URL
  cache:
    image: redis:7
";

fn fixture() -> ProjectServicesView {
    let (mut view, _) = declaration("proj_1", "docker-compose.yml", COMPOSE, None);
    for service in &mut view.services {
        match service.name.as_str() {
            "db" => {
                service.state = ServiceState::Running;
                service.workstreams = vec!["ws_checkout_flow".into(), "ws_search_filters".into()];
                service.containers = 1;
                service.runtimes = vec!["Mac Studio".into()];
            }
            "search" => {
                service.state = ServiceState::Running;
                service.workstreams = vec!["ws_search_filters".into()];
                service.containers = 1;
                service.runtimes = vec!["Mac Studio".into()];
            }
            "legacy" => {
                service.state = ServiceState::Failed;
                service.detail = Some("legacy did not become ready: it did not answer within 120 seconds: mariadb-admin: connect to server at '127.0.0.1' failed".into());
            }
            _ => {}
        }
    }
    view.computers = vec![
        ServiceComputerView { name: "Mac Studio".into(), online: true, ready: true, problem: None },
        ServiceComputerView {
            name: "MacBook Air".into(),
            online: true,
            ready: false,
            problem: Some(format!("Docker is installed but not running (Cannot connect to the Docker daemon at unix:///Users/dev/.docker/run/docker.sock). {DOCKER_START_FIX}")),
        },
        ServiceComputerView { name: "build-box".into(), online: false, ready: false, problem: Some(format!("Docker is not installed on this computer. {DOCKER_INSTALL_FIX}")) },
    ];
    view
}

struct Root {
    view: ProjectServicesView,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div()
            .size_full()
            .p(px(24.))
            .bg(color(base.bg))
            .text_color(color(base.text))
            .child(div().w(px(620.)).child(services_body(Some(&self.view), None)))
    }
}

fn main() {
    let capture = harness::fixture_flags(|_, _| {});
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(1000.), px(1100.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some("Project services".into()), ..Default::default() }),
            ..Default::default()
        };
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            cx.new(|cx| {
                if let Some(request) = capture.request() {
                    harness::capture_after(request, window, cx);
                }
                Root { view: fixture() }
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
