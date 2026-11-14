//! Task references in rendered text: the directory every chat surface
//! resolves `ptask_…` ids against, and where a click on one goes. A design
//! task opens on the Design screen; any other task on its project's board.

use super::EngineeringView;
use autopilot_shared::present::ProjectScope;
use autopilot_shared::surface::Screen;
use autopilot_shared::task_refs::TaskDirectory;
use autopilot_ui::markdown::LinkHandler;
use gpui::{App, Context, WeakEntity};
use std::cell::RefCell;
use std::rc::Rc;

pub(super) fn link_handler(
    tasks: Rc<RefCell<TaskDirectory>>,
    view: WeakEntity<EngineeringView>,
) -> LinkHandler {
    LinkHandler::new(|url: &str, cx: &mut App| cx.open_url(url)).with_tasks(
        tasks,
        move |id: &str, cx: &mut App| {
            let id = id.to_owned();
            let _ = view.update(cx, |this, cx| this.open_task(&id, cx));
        },
    )
}

impl EngineeringView {
    /// Re-read the tasks so references show current titles. A failed first
    /// read leaves references unavailable rather than loading forever; a
    /// failed later read keeps the titles already known.
    pub(super) fn load_tasks(&mut self, cx: &mut Context<Self>) {
        if !self.task_read.start() {
            return;
        }
        self.fetch(
            cx,
            |client| client.project_tasks(),
            move |this, result, cx| {
                if this.task_read.finish() {
                    this.load_tasks(cx);
                }
                match result {
                    Ok(tasks) => this.tasks.borrow_mut().set(&tasks),
                    Err(_) => this.tasks.borrow_mut().set_failed(),
                }
                cx.notify();
            },
        );
    }

    pub(super) fn open_task(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(task) = self.tasks.borrow().get(id).cloned() else {
            return;
        };
        self.set_scope(ProjectScope::Project(task.project_id.clone()), cx);
        if task.is_design() {
            self.navigate(Screen::Design, cx);
            if let Some(design) = &self.design {
                design.update(cx, |screen, cx| screen.focus_task(task.id, cx));
            }
        } else {
            self.navigate(Screen::Planning, cx);
            if let Some(planning) = &self.planning {
                planning.update(cx, |screen, cx| screen.focus_task(task.id, cx));
            }
        }
        self.save_state(cx);
        cx.notify();
    }
}
