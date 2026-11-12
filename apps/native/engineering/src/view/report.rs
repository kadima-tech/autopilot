//! "Report bug": what the window shows, gathered for the report.

use super::EngineeringView;
use autopilot_shared::bug_report::{self as rules, Environment, Snapshot, TaskOnShow};
use autopilot_shared::surface::{Route, Screen};
use gpui::{Context, Window};

impl EngineeringView {
    pub(super) fn report_bug(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.current_state(cx);
        let screen = state.screen.unwrap_or(Screen::Engineering);
        let route = match (screen, &state.workstream_id) {
            (Screen::Engineering, Some(id)) => Route::workstream(id.clone()),
            _ => Route::screen(screen),
        };
        let task = self.design.as_ref().and_then(|design| {
            design.read(cx).selected_task().map(|task| TaskOnShow {
                id: task.id.clone(),
                title: task.title.clone(),
                status: task.status.clone(),
                project_id: task.project_id.clone(),
            })
        });
        let workstreams: Vec<_> = self
            .workstreams
            .iter()
            .chain(self.archived.iter().flatten())
            .cloned()
            .collect();
        let size = window.viewport_size();
        let report = rules::context(Snapshot {
            state: &state,
            workstreams: &workstreams,
            projects: &self.project_order,
            task,
            runtimes: &self.runtimes,
            harnesses: &self.harnesses,
            connection: self.connection.label(),
            url: route.web_url(&self.web),
            version: None,
            environment: Environment {
                user_agent: user_agent(),
                platform: os_name(),
                language: language(),
                viewport: format!(
                    "{}x{}",
                    f32::from(size.width).round(),
                    f32::from(size.height).round()
                ),
                pixel_ratio: window.scale_factor(),
                time_zone: time_zone(),
            },
            errors: rules::recent_errors(),
            now: rules::now_iso(),
        });
        self.bug_report
            .update(cx, |reporter, cx| reporter.open(report, window, cx));
    }
}

fn user_agent() -> String {
    format!(
        "Autopilot native/{} (GPUI; {})",
        env!("CARGO_PKG_VERSION"),
        os_name()
    )
}

fn os_name() -> String {
    #[cfg(target_os = "macos")]
    {
        let version = std::process::Command::new("sw_vers")
            .arg("-productVersion")
            .output()
            .ok()
            .and_then(|out| String::from_utf8(out.stdout).ok())
            .map(|v| v.trim().to_owned())
            .unwrap_or_default();
        format!("macOS {version} {}", std::env::consts::ARCH)
    }
    #[cfg(not(target_os = "macos"))]
    {
        format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
    }
}

/// `en_GB.UTF-8` → `en-GB`, as `navigator.language` spells it.
fn language() -> String {
    std::env::var("LANG")
        .ok()
        .and_then(|lang| lang.split('.').next().map(|tag| tag.replace('_', "-")))
        .filter(|tag| !tag.is_empty() && tag != "C" && tag != "POSIX")
        .unwrap_or_else(|| "en".to_owned())
}

fn time_zone() -> String {
    if let Ok(tz) = std::env::var("TZ") {
        if !tz.is_empty() {
            return tz;
        }
    }
    std::fs::read_link("/etc/localtime")
        .ok()
        .and_then(|path| {
            let path = path.to_string_lossy().into_owned();
            path.split("zoneinfo/").nth(1).map(str::to_owned)
        })
        .unwrap_or_default()
}
