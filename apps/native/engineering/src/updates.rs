//! "Check for Updates…": the app's own updates. An hourly check (published
//! builds only) opens the dialog when a newer dev build exists; the Autopilot
//! menu runs the same check on demand and reports even when there is nothing
//! new. Accepting installs the build over this bundle and relaunches into it;
//! the rules, wording and the install itself are
//! `autopilot_shared::app_update`.

use autopilot_kit::screen;
use autopilot_shared::api::{ApiClient, API_TOKEN_ENV};
use autopilot_shared::app_update::{self as rules, BuildInfo, Check, Release};
use autopilot_shared::present::{now_seconds, relative_time};
use autopilot_ui::theme::{color, theme};
use autopilot_ui::{hint_text, Banner, Button, Dialog};
use gpui::{
    actions, div, prelude::*, px, AnyElement, ClickEvent, Context, FocusHandle, KeyBinding, Window,
};
use std::process::{Command, Stdio};

actions!(updates, [CheckForUpdates, CloseUpdates]);

const CONTEXT: &str = "Updates";

pub fn bindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new("escape", CloseUpdates, Some(CONTEXT))]
}

/// What this app is, as `scripts/native-release.mjs` compiled it in.
pub fn current() -> BuildInfo {
    BuildInfo::from_env(
        option_env!("AUTOPILOT_APP_VERSION"),
        option_env!("AUTOPILOT_APP_BUILD"),
        option_env!("AUTOPILOT_COMMIT"),
    )
}

#[derive(Debug, Clone, PartialEq)]
enum Phase {
    Closed,
    Checking,
    Found(Check),
    Installing(Release),
    Failed(String),
}

pub struct Updater {
    client: ApiClient,
    /// Handed to the relaunched build, which reads it from the environment.
    token: Option<String>,
    current: BuildInfo,
    host_focus: FocusHandle,
    focus: FocusHandle,
    phase: Phase,
    /// The build the user said "Not Now" to; the hourly check skips it.
    dismissed: Option<u64>,
}

impl Updater {
    pub fn new(
        client: ApiClient,
        token: Option<String>,
        host_focus: FocusHandle,
        automatic: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let current = current();
        // A local compile has nothing to install over, so it never polls.
        if automatic && current.is_published() {
            cx.spawn(async move |this, cx| {
                let mut wait = rules::FIRST_CHECK_DELAY;
                loop {
                    cx.background_executor().timer(wait).await;
                    if this.update(cx, |this, cx| this.check(false, cx)).is_err() {
                        break;
                    }
                    wait = rules::CHECK_INTERVAL;
                }
            })
            .detach();
        }
        Self {
            client,
            token,
            current,
            host_focus,
            focus: cx.focus_handle(),
            phase: Phase::Closed,
            dismissed: None,
        }
    }

    /// Development harness (`--open-updates STATE`): `check` runs a real
    /// check; the other states show `rules::preview`'s fixture.
    pub fn open_preview(&mut self, state: &str, window: &mut Window, cx: &mut Context<Self>) {
        match rules::preview(state) {
            Some((current, found)) => {
                self.current = current;
                self.phase = match found {
                    Ok(check) => Phase::Found(check),
                    Err(reason) => Phase::Failed(reason),
                };
                window.focus(&self.focus);
                cx.notify();
            }
            None => self.check(true, cx),
        }
    }

    /// The menu's check: opens the dialog at once, focused so Escape closes it.
    pub fn check_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.check(true, cx);
        window.focus(&self.focus);
    }

    /// Ask the control plane for the newest dev build. A `manual` check
    /// opens the dialog at once and reports whatever it finds; an automatic
    /// one opens it only for a newer build not already turned down.
    pub fn check(&mut self, manual: bool, cx: &mut Context<Self>) {
        if matches!(self.phase, Phase::Checking | Phase::Installing(_)) {
            return;
        }
        if !manual && self.phase != Phase::Closed {
            return;
        }
        if manual {
            self.phase = Phase::Checking;
            cx.notify();
        }
        let current = self.current.clone();
        screen::fetch(
            &self.client,
            cx,
            |client| rules::fetch(&client),
            move |this, outcome, _| {
                // A manual check's dialog may have been closed meanwhile, and
                // an automatic one never replaces a dialog already open.
                let waiting = if manual {
                    Phase::Checking
                } else {
                    Phase::Closed
                };
                if this.phase != waiting {
                    return;
                }
                match outcome {
                    Ok(answer) => {
                        let check = rules::assess(&current, answer);
                        if manual || rules::should_prompt(&check, this.dismissed) {
                            this.phase = Phase::Found(check);
                        }
                    }
                    Err(error) if manual => {
                        this.phase = Phase::Failed(rules::failure(&error.to_string()))
                    }
                    Err(error) => eprintln!("[native] update check failed: {error}"),
                }
            },
        );
    }

    fn install(&mut self, release: Release, cx: &mut Context<Self>) {
        self.phase = Phase::Installing(release.clone());
        cx.notify();
        let current = self.current.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| Ok(install(&client, &current, &release)),
            |this, outcome, cx| match outcome {
                Ok(Ok(bundle)) => match this.relaunch(&bundle) {
                    Ok(()) => cx.quit(),
                    Err(reason) => this.phase = Phase::Failed(rules::failure(&reason)),
                },
                Ok(Err(reason)) => this.phase = Phase::Failed(rules::failure(&reason)),
                Err(error) => this.phase = Phase::Failed(rules::failure(&error.to_string())),
            },
        );
    }

    /// Start the installed build once this process has exited, against the
    /// same control plane.
    fn relaunch(&self, bundle: &std::path::Path) -> Result<(), String> {
        let executable = std::env::current_exe()
            .ok()
            .and_then(|exe| {
                exe.file_name()
                    .map(|name| bundle.join("Contents/MacOS").join(name))
            })
            .ok_or_else(|| {
                "The new build is installed, but its program could not be found to relaunch it"
                    .to_owned()
            })?;
        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg(rules::relaunch_script())
            .arg("sh")
            .arg(std::process::id().to_string())
            .arg(&executable)
            .arg("--api")
            .arg(self.client.base())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(token) = &self.token {
            command.env(API_TOKEN_ENV, token);
        }
        command.spawn().map(|_| ()).map_err(|e| {
            format!("The new build is installed; open Autopilot again to start it ({e})")
        })
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.phase {
            Phase::Installing(_) | Phase::Closed => return,
            Phase::Found(Check::Available { release, .. }) => self.dismissed = Some(release.build),
            _ => {}
        }
        self.phase = Phase::Closed;
        window.focus(&self.host_focus);
        cx.notify();
    }

    fn on_close(&mut self, _: &CloseUpdates, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
    }

    fn render_available(
        &self,
        release: &Release,
        blocked: Option<&str>,
        installing: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let base = theme().base;
        let published = relative_time(&release.published_at, now_seconds());
        let url = release.url.clone();
        let mut details = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .text_color(color(base.dim));
        if !published.is_empty() {
            details = details.child(format!("Published {published}"));
        }
        if !url.is_empty() {
            details = details.child(
                div()
                    .id("updates-notes")
                    .cursor_pointer()
                    .text_color(color(base.accent))
                    .hover(|el| el.underline())
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.open_url(&url)))
                    .child("Release notes"),
            );
        }
        let mut body = vec![
            div()
                .child(rules::summary(
                    &self.current,
                    &Check::Available {
                        release: release.clone(),
                        blocked: None,
                    },
                ))
                .into_any_element(),
            details.into_any_element(),
        ];
        if let Some(reason) = blocked {
            body.push(Banner::warning(reason.to_owned()).into_any_element());
        }
        if installing {
            body.push(hint_text("Downloading and verifying the new build. Autopilot relaunches when it is in place.").into_any_element());
        }
        body
    }
}

/// Re-check the guard, then install over the bundle this app runs from.
fn install(
    client: &ApiClient,
    current: &BuildInfo,
    release: &Release,
) -> Result<std::path::PathBuf, String> {
    // Runs may have started since the dialog opened.
    let answer =
        rules::fetch(client).map_err(|e| format!("Could not check for active runs: {e}"))?;
    if let Some(reason) = answer.blocked_reason.filter(|r| !r.trim().is_empty()) {
        return Err(reason);
    }
    if !current.is_published() {
        return Err("This is a local build, so there is nothing to update in place".to_owned());
    }
    let bundle = std::env::current_exe()
        .ok()
        .and_then(|exe| rules::bundle_of(&exe))
        .ok_or_else(|| {
            "Autopilot is not running from an app bundle, so it cannot replace itself".to_owned()
        })?;
    let work = autopilot_shared::local_plugins::support_dir()
        .ok_or_else(|| "There is no Application Support folder to download into".to_owned())?
        .join("updates");
    rules::install(client, release, &bundle, &work)?;
    Ok(bundle)
}

impl Render for Updater {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let close = cx.listener(|this, _: &ClickEvent, window, cx| this.close(window, cx));
        let mut dialog = Dialog::new("updates", rules::TITLE).width(520.);
        match self.phase.clone() {
            Phase::Closed => return div().into_any_element(),
            Phase::Checking => {
                dialog = dialog
                    .on_close(close)
                    .child(hint_text(rules::CHECKING))
                    .child(hint_text(format!("You have {}.", self.current.label())));
            }
            Phase::Found(Check::Available { release, blocked }) => {
                let install = release.clone();
                dialog = dialog
                    .on_close(close)
                    .children(self.render_available(&release, blocked.as_deref(), false, cx))
                    .footer(div().flex_1())
                    .footer(Button::new("updates-later", rules::LATER).on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| this.close(window, cx)),
                    ))
                    .footer(
                        Button::new("updates-install", rules::INSTALL)
                            .primary()
                            .disabled(blocked.is_some())
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.install(install.clone(), cx)
                            })),
                    );
            }
            Phase::Installing(release) => {
                dialog = dialog
                    .children(self.render_available(&release, None, true, cx))
                    .footer(div().flex_1())
                    .footer(Button::new("updates-later", rules::LATER).disabled(true))
                    .footer(
                        Button::new("updates-install", rules::INSTALL)
                            .primary()
                            .pending(true)
                            .pending_label(rules::INSTALLING),
                    );
            }
            Phase::Found(check) => {
                dialog = dialog
                    .on_close(close)
                    .child(div().child(rules::summary(&self.current, &check)))
                    .footer(div().flex_1())
                    .footer(Button::new("updates-done", rules::DONE).primary().on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| this.close(window, cx)),
                    ));
            }
            Phase::Failed(reason) => {
                dialog = dialog
                    .on_close(close)
                    .child(Banner::error(reason))
                    .child(hint_text(format!("You have {}.", self.current.label())))
                    .footer(div().flex_1())
                    .footer(Button::new("updates-done", rules::DONE).primary().on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| this.close(window, cx)),
                    ));
            }
        }
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::on_close))
            .child(dialog)
            .into_any_element()
    }
}
