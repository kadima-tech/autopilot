//! The General page's Virtual desktop panel: a switch that lets the
//! project's runs test apps in a throwaway sandbox instead of the user's
//! screen, and which kind of sandbox (Linux container, Linux micro VM or
//! macOS VM). Each change saves the project's configuration with
//! `project.update`; the wording and the payload are
//! `autopilot_shared::projects::virtual_desktop`.

use super::{panel, prose, ProjectsScreen};
use autopilot_kit::screen::{self, ScreenEvent};
use autopilot_shared::api::{run_command, Project};
use autopilot_shared::projects::harness::save_payload;
use autopilot_shared::projects::virtual_desktop as desktop;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Checkbox, ChoiceBuilder, Segmented};
use gpui::{div, prelude::*, px, AnyElement, Context};

impl ProjectsScreen {
    pub(super) fn virtual_desktop_panel(&mut self, project: &Project, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let on = desktop::enabled(&project.configuration);
        let kind = desktop::kind(&project.configuration);
        let (project_id, configuration) = (project.id.clone(), project.configuration.clone());
        let screen = cx.entity().downgrade();
        let busy = self.virtual_desktop.busy;
        let picker = {
            let (project_id, configuration, screen) = (project_id.clone(), configuration.clone(), screen.clone());
            Segmented::new("project-virtual-desktop-kind")
                .items(desktop::KINDS.map(desktop::kind_name))
                .selected(desktop::KINDS.iter().position(|k| *k == kind).unwrap_or(0))
                .on_select(move |ix, _, cx| {
                    let Some(next_kind) = desktop::KINDS.get(*ix).copied() else { return };
                    if busy {
                        return;
                    }
                    let next = desktop::with_kind(&configuration, next_kind);
                    let project_id = project_id.clone();
                    let _ = screen.update(cx, |this, cx| this.save_virtual_desktop(project_id, next, desktop::Saved::Kind(next_kind), cx));
                })
        };
        panel(desktop::TITLE, None, Vec::new())
            .child(prose(desktop::EXPLAIN))
            .child(
                Checkbox::new("project-virtual-desktop", desktop::TOGGLE_LABEL)
                    .checked(on)
                    .disabled(self.virtual_desktop.busy)
                    .on_toggle(move |checked, _, cx| {
                        let next = desktop::with_virtual_desktop(&configuration, *checked);
                        let (project_id, checked) = (project_id.clone(), *checked);
                        let _ = screen.update(cx, |this, cx| this.save_virtual_desktop(project_id, next, desktop::Saved::Switched(checked), cx));
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().text_size(text::small()).text_color(color(base.dim)).child(desktop::KIND_LABEL))
                    .child(picker),
            )
            .child(div().text_size(text::small()).text_color(color(base.dim)).child(desktop::kind_detail(kind)))
            .children(self.virtual_desktop.banners())
            .into_any_element()
    }

    fn save_virtual_desktop(
        &mut self,
        project_id: String,
        configuration: serde_json::Map<String, serde_json::Value>,
        saved: desktop::Saved,
        cx: &mut Context<Self>,
    ) {
        if self.virtual_desktop.busy {
            return;
        }
        self.virtual_desktop.start();
        let payload = save_payload(&project_id, configuration);
        screen::fetch(
            &self.client,
            cx,
            move |client| Ok(run_command(&client, "project.update", payload, "Could not save the virtual desktop setting.")),
            move |this, result, cx| {
                this.virtual_desktop.busy = false;
                match result {
                    Ok(Ok(_)) => {
                        this.virtual_desktop.note = Some(desktop::saved_note(saved));
                        cx.emit(ScreenEvent::Refresh)
                    }
                    Ok(Err(error)) => this.virtual_desktop.error = Some(error),
                    Err(error) => this.virtual_desktop.error = Some(error.message()),
                }
                cx.notify();
            },
        );
        cx.notify();
    }
}
