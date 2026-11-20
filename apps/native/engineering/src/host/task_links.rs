//! Task references in rendered text: the directory every chat surface
//! resolves `ptask_…` ids against, and where a click on one goes: a design
//! task to the view that shows design tasks, any other to its project's board.

use super::data::Inbound;
use super::AppWindow;
use autopilot_plugin::{intents, Intent};
use autopilot_shared::task_refs::TaskDirectory;
use autopilot_ui::markdown::LinkHandler;
use futures::channel::mpsc::UnboundedSender;
use gpui::{App, Context, Window};
use std::cell::RefCell;
use std::rc::Rc;

pub(super) fn link_handler(
    tasks: Rc<RefCell<TaskDirectory>>,
    inbound: UnboundedSender<Inbound>,
) -> LinkHandler {
    LinkHandler::new(|url: &str, cx: &mut App| cx.open_url(url)).with_tasks(
        tasks,
        move |id: &str, _: &mut App| {
            let _ = inbound.unbounded_send(Inbound::OpenTask(id.to_owned()));
        },
    )
}

impl AppWindow {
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
                if let Some(id) = this.startup_task.take() {
                    if this.tasks.borrow().get(&id).is_some() {
                        let _ = this.inbound.unbounded_send(Inbound::OpenTaskDetail(id));
                    } else {
                        eprintln!("[native] --task {id}: no such task on this control plane");
                    }
                }
                cx.notify();
            },
        );
    }

    /// Show a task where its kind lives. `highlight` rides along for the
    /// view to mark what was meant; `detail` opens a board task's detail
    /// rather than focusing its card.
    pub(super) fn open_task(
        &mut self,
        id: &str,
        highlight: Option<serde_json::Value>,
        detail: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(task) = self.tasks.borrow().get(id).cloned() else {
            return;
        };
        let design = task.is_design();
        let name = if design { intents::DESIGN_TASK_OPEN } else { intents::TASK_OPEN };
        let mut intent = Intent::new(name).with("id", task.id).in_project(task.project_id);
        if detail && !design {
            intent = intent.with("detail", "open");
        }
        if let Some(highlight) = highlight {
            intent = intent.with(intents::HIGHLIGHT, highlight);
        }
        self.dispatch(intent, window, cx);
    }
}
