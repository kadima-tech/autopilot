use super::data::Inbound;
use super::AppWindow;
use autopilot_plugin::{intents, Intent};
use autopilot_shared::refs::{Kind, RefDirectory, Reference, LOOKUP_BATCH};
use autopilot_ui::markdown::{LinkHandler, WorkstreamTarget};
use futures::channel::mpsc::UnboundedSender;
use gpui::{App, Context, Window};
use std::cell::RefCell;
use std::rc::Rc;

pub(super) fn link_handler(
    tasks: Rc<RefCell<RefDirectory>>,
    inbound: UnboundedSender<Inbound>,
) -> LinkHandler {
    let tasks_target = inbound.clone();
    let board_target = inbound.clone();
    let workstream_target = inbound.clone();
    let wake_target = inbound.clone();
    let reference_target = inbound.clone();
    let settings_target = inbound.clone();
    let report_target = inbound;
    LinkHandler::new(|url: &str, cx: &mut App| cx.open_url(url))
        .with_tasks(tasks, move |id: &str, _: &mut App| {
            let _ = tasks_target.unbounded_send(Inbound::OpenTask(id.to_owned()));
        })
        .with_destinations(
            move |_| {
                let _ = board_target.unbounded_send(Inbound::OpenBoard);
            },
            move |target: &WorkstreamTarget, _| {
                let _ = workstream_target.unbounded_send(Inbound::OpenWorkstream(target.clone()));
            },
        )
        .with_settings(move |section: &str, _| {
            let _ = settings_target.unbounded_send(Inbound::OpenSettings(section.to_owned()));
        })
        .with_references(
            move || {
                let _ = wake_target.unbounded_send(Inbound::LookUpReferences);
            },
            move |reference: Reference, _| {
                let _ = reference_target.unbounded_send(Inbound::OpenReference(Box::new(reference)));
            },
        )
        .with_report(move |call, _| {
            let _ = report_target.unbounded_send(Inbound::ReportCall(Box::new(call)));
        })
}

impl AppWindow {
    /// A failed first read leaves references unavailable; a failed later read keeps the known titles.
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
                // Whatever changed the board may have renamed the rest too.
                let known = this.tasks.borrow().known();
                this.look_up(known, cx);
                cx.notify();
            },
        );
    }

    pub(super) fn look_up_references(&mut self, cx: &mut Context<Self>) {
        let wanted = self.tasks.borrow_mut().take_wanted();
        self.look_up(wanted, cx);
    }

    fn look_up(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        for batch in ids.chunks(LOOKUP_BATCH) {
            let batch = batch.to_vec();
            let asked = batch.clone();
            self.fetch(
                cx,
                move |client| client.references(&batch),
                move |this, result, cx| {
                    match result {
                        Ok(found) => this.tasks.borrow_mut().answer(&asked, found),
                        Err(_) => this.tasks.borrow_mut().answer_failed(&asked),
                    }
                    cx.notify();
                },
            );
        }
    }

    pub(super) fn open_reference(
        &mut self,
        reference: &Reference,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = reference.project_id.clone();
        let intent = match reference.kind() {
            Some(Kind::Workstream) => Intent::new(intents::WORKSTREAM_OPEN).with("id", reference.id.clone()),
            Some(Kind::Run) => match &reference.workstream_id {
                Some(workstream) => Intent::new(intents::WORKSTREAM_OPEN).with("id", workstream.clone()),
                None => return,
            },
            Some(Kind::Action) => {
                let intent = Intent::new(intents::PM_OPEN).in_project(project);
                match &reference.conversation_id {
                    Some(conversation) => intent.with("conversation", conversation.clone()),
                    None => intent,
                }
            }
            Some(Kind::Note) => Intent::new(intents::NOTES_OPEN)
                .with("id", reference.id.clone())
                .in_project(project),
            Some(Kind::Task) | None => return,
        };
        self.dispatch(intent, window, cx);
    }

    pub(super) fn open_task(
        &mut self,
        id: &str,
        highlight: Option<serde_json::Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(task) = self.tasks.borrow().get(id).cloned() else {
            return;
        };
        let intent = if task.is_design() {
            intents::DESIGN_TASK_OPEN
        } else {
            intents::TASK_OPEN
        };
        let mut intent = Intent::new(intent)
            .with("id", task.id)
            .in_project(task.project_id);
        if let Some(highlight) = highlight {
            intent = intent.with(intents::HIGHLIGHT, highlight);
        }
        self.dispatch(intent, window, cx);
    }

    /// For the development harness's `--open-task ID`.
    pub(crate) fn open_task_page(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task) = self.tasks.borrow().get(id).cloned() else {
            return;
        };
        let intent = Intent::new(intents::TASK_OPEN)
            .with("id", task.id)
            .with(intents::TASK_PAGE, true)
            .in_project(task.project_id);
        self.dispatch(intent, window, cx);
    }
}
