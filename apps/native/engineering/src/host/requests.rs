use super::{AppWindow, OpenView};
use autopilot_plugin::{intents, Intent, View};
use autopilot_shared::navigation::ALL_PROJECTS;
use autopilot_shared::pending::{self, Request, RequestPlace};
use autopilot_shared::request_page::VIEW;
use autopilot_shared::shell;
use gpui::{actions, App, Context, Window};
use std::rc::Rc;

actions!(host, [NextRequest, ShowHandled]);

/// The page of a request, or the history of the handled ones. It covers the view it was opened from, which stays open.
#[derive(Default)]
pub(super) struct Requests {
    page: Option<OpenView>,
    shown: bool,
    opened: Option<RequestPlace>,
}

impl AppWindow {
    pub(super) fn request_page(&self) -> Option<&dyn View> {
        self.requests.page.as_ref().filter(|_| self.requests.shown).map(|open| open.view.as_ref())
    }

    /// The request whose page is open.
    pub(super) fn open_request_id(&self) -> Option<&str> {
        self.requests.opened.as_ref().filter(|_| self.requests.shown).map(|place| place.id.as_str())
    }

    pub(super) fn leave_requests(&mut self) {
        self.requests.shown = false;
    }

    /// Runs what may switch views by itself, and leaves the page where it is.
    pub(super) fn under_requests(&mut self, act: impl FnOnce(&mut Self)) {
        let shown = self.requests.shown;
        act(self);
        self.requests.shown = shown;
    }

    pub(super) fn feed(&self, cx: &App) -> Option<Rc<Vec<Request>>> {
        self.app(cx).pending.clone()
    }

    pub(super) fn load_pending(&mut self, cx: &mut Context<Self>) {
        if !self.tree.pending_read.start() {
            return;
        }
        self.fetch(
            cx,
            |client| client.pending(),
            |this, result, cx| {
                if let Ok(pending) = result {
                    this.workspace.update(cx, |app, cx| {
                        app.pending = Some(Rc::new(pending));
                        cx.notify();
                    });
                }
                if this.tree.pending_read.finish() {
                    this.load_pending(cx);
                }
            },
        );
    }

    /// Where Back leads: the project and the tab under the page.
    fn back_label(&self, cx: &App) -> String {
        let Some(project) = self.app(cx).scope_project() else { return ALL_PROJECTS.to_owned() };
        let tabs = self.shell_tabs(cx);
        let place = self.under(cx);
        let tab = shell::selected_tab(&tabs, &self.active, &place).map(|ix| tabs[ix].title.clone());
        [Some(project.name.clone()), place.title.or(tab)].into_iter().flatten().collect::<Vec<_>>().join(" \u{b7} ")
    }

    fn show_requests(&mut self, intent: Intent, window: &mut Window, cx: &mut Context<Self>) {
        let intent = intent.with("from", self.back_label(cx));
        if self.requests.page.is_none() {
            let context = self.view_context();
            self.requests.page = self.registry.create_view(VIEW, context, window, cx).map(|view| OpenView { contribution: VIEW.to_owned(), view });
        }
        let Some(open) = &self.requests.page else { return };
        open.view.handle(&intent, window, cx);
        self.requests.shown = true;
        self.note = None;
        cx.notify();
    }

    pub(super) fn open_request(&mut self, request: &Request, window: &mut Window, cx: &mut Context<Self>) {
        self.requests.opened = Some(request.place());
        if self.is_tree() {
            self.show_requests(Intent::new(intents::REQUEST_OPEN).with("id", request.id.clone()), window, cx);
        } else {
            self.dispatch(Intent::from(request.destination()).in_project(&request.project_id), window, cx);
        }
    }

    pub(super) fn next_request(&mut self, _: &NextRequest, window: &mut Window, cx: &mut Context<Self>) {
        let feed = self.feed(cx).unwrap_or_default();
        match pending::next(&feed, self.requests.opened.as_ref()) {
            Some(request) => self.open_request(request, window, cx),
            None => self.show_handled(&ShowHandled, window, cx),
        }
    }

    pub(super) fn show_handled(&mut self, _: &ShowHandled, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_tree() {
            self.requests.opened = None;
            self.show_requests(Intent::new(intents::REQUESTS_HANDLED), window, cx);
        }
    }

    /// Handles what the page asks of the window; `false` for any other intent.
    pub(super) fn on_request_intent(&mut self, intent: &Intent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match intent.name.as_str() {
            intents::REQUEST_OPEN => {
                let feed = self.feed(cx).unwrap_or_default();
                if let Some(request) = feed.iter().find(|request| Some(request.id.as_str()) == intent.text("id")) {
                    self.open_request(request, window, cx);
                }
            }
            intents::REQUEST_NEXT => self.next_request(&NextRequest, window, cx),
            intents::REQUESTS_HANDLED => self.show_handled(&ShowHandled, window, cx),
            intents::REQUEST_LEAVE => {
                self.leave_requests();
                window.focus(&self.focus);
                cx.notify();
            }
            _ => return false,
        }
        true
    }
}
