//! Reordering projects (`ProjectTabs.tsx`): drag a portfolio card onto
//! another card of the same stage, or press ⌥← / ⌥→ on a project page. Both
//! post `project.reorder` with the full order; nothing moves until the
//! refreshed snapshot arrives.

use super::ProjectsScreen;
use autopilot_kit::screen::{self, ScreenEvent};
use autopilot_shared::api::{run_command, Project};
use autopilot_shared::projects::{form, Stage};
use autopilot_ui::theme::{color, theme};
use autopilot_ui::StageBadge;
use gpui::{actions, div, prelude::*, px, Context, Div, FontWeight, KeyBinding, Stateful, Window};

actions!(projects, [MoveProjectEarlier, MoveProjectLater]);

pub const CONTEXT: &str = "ProjectsScreen";

pub fn bindings() -> Vec<KeyBinding> {
    let context = Some("ProjectsScreen && !TextInput");
    vec![
        KeyBinding::new("alt-left", MoveProjectEarlier, context),
        KeyBinding::new("alt-right", MoveProjectLater, context),
    ]
}

/// What a dragged card carries, and the preview under the pointer.
#[derive(Debug, Clone)]
pub struct ProjectDrag {
    id: String,
    name: String,
    stage: Stage,
}

impl Render for ProjectDrag {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div()
            .w(px(240.))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(13.))
            .py(px(10.))
            .rounded(px(9.))
            .border_1()
            .border_color(color(base.accent))
            .bg(color(base.panel_3))
            .opacity(0.92)
            .text_color(color(base.text))
            .child(StageBadge::new(self.stage.key(), self.stage.label()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.name.clone()),
            )
    }
}

impl ProjectsScreen {
    /// Make a portfolio card draggable and a drop target for its stage.
    pub(super) fn reorderable(
        &self,
        card: Stateful<Div>,
        project: &Project,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let base = theme().base;
        let stage = Stage::of(project);
        let drag = ProjectDrag {
            id: project.id.clone(),
            name: project.name.clone(),
            stage,
        };
        let (accepts_id, drop_id) = (project.id.clone(), project.id.clone());
        let accepts = move |drag: &ProjectDrag| drag.id != accepts_id && drag.stage == stage;
        let can_drop = accepts.clone();
        let screen = cx.entity().downgrade();
        card.when(
            self.dragging.as_deref() == Some(project.id.as_str()),
            |el| el.opacity(0.4),
        )
        .on_drag(drag, move |drag, _, _, cx| {
            let id = drag.id.clone();
            let _ = screen.update(cx, |this, cx| {
                this.dragging = Some(id);
                cx.notify();
            });
            cx.new(|_| drag.clone())
        })
        .drag_over::<ProjectDrag>(move |style, drag, _, _| {
            if accepts(drag) {
                style
                    .border_color(color(base.accent))
                    .bg(color(base.panel_3))
            } else {
                style
            }
        })
        .can_drop(move |value, _, _| value.downcast_ref::<ProjectDrag>().is_some_and(&can_drop))
        .on_drop(cx.listener(move |this, drag: &ProjectDrag, _, cx| {
            this.dragging = None;
            let ids = this.order();
            if let Some(next) = form::drop_on(&ids, &drag.id, &drop_id) {
                this.send_order(next, cx);
            }
        }))
    }

    fn order(&self) -> Vec<String> {
        self.projects.iter().map(|p| p.id.clone()).collect()
    }

    /// Move a project one place left (`-1`) or right (`1`).
    pub(super) fn move_project(&mut self, id: String, direction: isize, cx: &mut Context<Self>) {
        let ids = self.order();
        if let Some(next) = form::step(&ids, &ids, &id, direction) {
            self.send_order(next, cx);
        }
    }

    pub(super) fn move_earlier(
        &mut self,
        _: &MoveProjectEarlier,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.open.clone() {
            self.move_project(id, -1, cx);
        }
    }

    pub(super) fn move_later(
        &mut self,
        _: &MoveProjectLater,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.open.clone() {
            self.move_project(id, 1, cx);
        }
    }

    fn send_order(&mut self, next: Vec<String>, cx: &mut Context<Self>) {
        if self.reorder.busy {
            return;
        }
        self.reorder.start();
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                Ok(run_command(
                    &client,
                    "project.reorder",
                    form::reorder_payload(&next),
                    "Could not reorder the projects.",
                ))
            },
            |this, result, cx| {
                this.reorder.busy = false;
                match result {
                    Ok(Ok(_)) => cx.emit(ScreenEvent::Refresh),
                    Ok(Err(error)) => this.reorder.error = Some(error),
                    Err(error) => this.reorder.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }
}
