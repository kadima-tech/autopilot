use autopilot_kit::screen::{fetch, tab_body, Coalesced};
use autopilot_kit::WriteStatus;
use autopilot_plugin::{intents, Host, Intent, ViewContext, Workspace};
use autopilot_shared::api::{ApiClient, Diff};
use autopilot_shared::chat::config::ConfigurationScope;
use autopilot_shared::design::DesignReview;
use autopilot_shared::investigate::InvestigationReach;
use autopilot_shared::pending::{Handled, PendingKind, Request};
use autopilot_shared::present::parse_patch;
use autopilot_shared::request_page::{condensed, remaining, Condensed, Form, Offer, Press, Shown, Weight, Write};
use autopilot_shared::shell::{AgentRef, Place};
use autopilot_ui::markdown::LinkHandler;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{icons, Banner, Button, TextInput};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, Entity, Focusable, Window};
use std::collections::HashMap;
use std::rc::Rc;

pub const COLUMN: f32 = 728.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Request,
    Handled,
}

/// What the person filled in on a page; it is there again when they come back. A secret is not kept.
#[derive(Debug, Clone, Default)]
pub struct Draft {
    pub words: String,
    pub form: Option<Form>,
    pub picked: Option<String>,
    pub reach: InvestigationReach,
    pub scope: Option<ConfigurationScope>,
}

pub struct ReadDiff {
    pub diff: Diff,
    pub preview: Condensed,
}

struct Change {
    workstream: String,
    head: Option<String>,
    read: Option<Result<ReadDiff, String>>,
}

pub struct RequestsScreen {
    client: ApiClient,
    host: Host,
    pub(crate) links: LinkHandler,
    pub(crate) page: Page,
    back: String,
    feed: Option<Rc<Vec<Request>>>,
    pub(crate) request: Option<Request>,
    /// The request no longer waits; with what came of it, if the person handled it.
    settled: Option<Option<Handled>>,
    drafts: HashMap<String, Draft>,
    words: Entity<TextInput>,
    secret: Entity<TextInput>,
    status: WriteStatus,
    change: Option<Change>,
    pub(crate) design: Option<(String, Result<DesignReview, String>)>,
    pub(crate) handled: Vec<Handled>,
    pub(crate) handled_next: Option<String>,
    pub(crate) handled_loaded: bool,
    pub(crate) handled_error: Option<String>,
    handled_read: Coalesced,
}

pub(crate) fn sync(screen: &mut RequestsScreen, app: &Workspace, cx: &mut Context<RequestsScreen>) {
    if let Some(feed) = app.pending.clone() {
        if screen.feed.as_ref().is_none_or(|known| !Rc::ptr_eq(known, &feed)) {
            screen.take_feed(feed, cx);
        }
    }
}

impl RequestsScreen {
    pub(crate) fn new(context: &ViewContext, cx: &mut Context<Self>) -> Self {
        let words = cx.new(|cx| TextInput::new("", cx).multiline(12).min_rows(3));
        let secret = cx.new(|cx| TextInput::new("", cx).secret());
        cx.observe(&words, |this, words, cx| {
            let text = words.read(cx).text().to_owned();
            if let Some(draft) = this.draft_mut() {
                draft.words = text;
            }
            cx.notify();
        })
        .detach();
        cx.observe(&secret, |_, _, cx| cx.notify()).detach();
        Self {
            client: context.client.clone(),
            host: context.host.clone(),
            links: context.links.clone(),
            page: Page::Handled,
            back: String::new(),
            feed: None,
            request: None,
            settled: None,
            drafts: HashMap::new(),
            words,
            secret,
            status: WriteStatus::default(),
            change: None,
            design: None,
            handled: Vec::new(),
            handled_next: None,
            handled_loaded: false,
            handled_error: None,
            handled_read: Coalesced::default(),
        }
    }

    pub(crate) fn set_back(&mut self, from: Option<&str>) {
        if let Some(from) = from {
            self.back = from.to_owned();
        }
    }

    pub(crate) fn place(&self) -> Place {
        let request = self.request.as_ref().filter(|_| self.page == Page::Request);
        Place {
            agent: request.and_then(|request| request.links.workstream_id.clone()).map(AgentRef::Workstream),
            title: request.map(|request| request.title.clone()),
            ..Place::default()
        }
    }

    pub(crate) fn open(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(request) = self.feed.iter().flat_map(|feed| feed.iter()).find(|request| request.id == id).cloned() else {
            return;
        };
        self.page = Page::Request;
        if self.request.as_ref().is_some_and(|open| open.id == id) && self.settled.is_none() {
            cx.notify();
            return;
        }
        self.settled = None;
        self.status = WriteStatus::default();
        self.change = None;
        self.design = None;
        self.secret.update(cx, |input, cx| input.clear(cx));
        self.request = Some(request.clone());
        self.fill_words(cx);
        if request.choice().is_some_and(|choice| choice.options.is_empty()) {
            window.focus(&self.words.focus_handle(cx));
        }
        self.read_subject(true, cx);
        cx.notify();
    }

    fn fill_words(&mut self, cx: &mut Context<Self>) {
        let Some(request) = &self.request else { return };
        let choice = request.choice();
        let draft = self.drafts.get(&request.id).cloned().unwrap_or_default();
        let placeholder = match (draft.form, choice) {
            (Some(form), _) => form.placeholder().to_owned(),
            (None, Some(choice)) if choice.options.is_empty() => choice.own_hint.to_owned(),
            (None, Some(_)) => "Add a note, or answer in your own words".to_owned(),
            _ => String::new(),
        };
        self.words.update(cx, |input, cx| {
            input.set_placeholder(placeholder);
            input.set_text(draft.words, cx);
        });
    }

    fn take_feed(&mut self, feed: Rc<Vec<Request>>, cx: &mut Context<Self>) {
        self.feed = Some(feed.clone());
        if self.page == Page::Handled {
            self.read_handled(cx);
            return;
        }
        let Some(open) = &self.request else { return };
        match feed.iter().find(|request| request.id == open.id) {
            Some(request) => {
                let back = self.settled.take().is_some();
                if request != open || back {
                    self.request = Some(request.clone());
                    self.read_subject(false, cx);
                }
            }
            None if self.settled.is_none() => {
                self.settled = Some(None);
                self.drafts.remove(&open.id);
                self.read_outcome(open.id.clone(), cx);
            }
            None => {}
        }
        cx.notify();
    }

    fn read_outcome(&mut self, id: String, cx: &mut Context<Self>) {
        fetch(&self.client, cx, |client| client.handled(None), move |this, result, _| {
            let found = result.ok().and_then(|page| page.items.into_iter().find(|item| item.id == id));
            if this.settled.is_some() && this.request.as_ref().is_some_and(|open| open.id == id) && found.is_some() {
                this.settled = Some(found);
            }
        });
    }

    /// Reads the change or the design that a page is about, when it is not the one on it.
    fn read_subject(&mut self, opened: bool, cx: &mut Context<Self>) {
        let Some(request) = &self.request else { return };
        if let Some(workstream) = request.links.workstream_id.clone().filter(|_| request.is_change()) {
            let head = request.head.clone();
            if self.change.as_ref().is_some_and(|change| change.workstream == workstream && change.head == head) {
                return;
            }
            self.change = Some(Change { workstream: workstream.clone(), head: head.clone(), read: None });
            let id = workstream.clone();
            fetch(
                &self.client,
                cx,
                move |client| {
                    if opened {
                        let _ = client.change_request(&id);
                    }
                    client.workstream_diff(&id)
                },
                move |this, result, _| {
                    let current = this.change.as_mut().filter(|change| change.workstream == workstream && change.head == head);
                    if let Some(change) = current {
                        change.read = Some(result.map_err(|error| error.panel_message("diff")).map(|diff| ReadDiff { preview: condensed(&parse_patch(&diff.patch)), diff }));
                    }
                },
            );
        }
        if let Some(review) = request.links.design_review_id.clone().filter(|_| request.kind == Some(PendingKind::Design)) {
            fetch(&self.client, cx, {
                let review = review.clone();
                move |client| client.design_review(&review)
            }, move |this, result, _| {
                if this.request.as_ref().is_some_and(|open| open.links.design_review_id.as_ref() == Some(&review)) {
                    this.design = Some((review, result.map_err(|error| error.panel_message("design"))));
                }
            });
        }
    }

    pub(crate) fn change(&self) -> Option<&Result<ReadDiff, String>> {
        self.change.as_ref()?.read.as_ref()
    }

    pub(crate) fn show_handled(&mut self, cx: &mut Context<Self>) {
        self.page = Page::Handled;
        self.read_handled(cx);
        cx.notify();
    }

    fn read_handled(&mut self, cx: &mut Context<Self>) {
        if !self.handled_read.start() {
            return;
        }
        fetch(&self.client, cx, |client| client.handled(None), |this, result, cx| {
            this.handled_loaded = true;
            match result {
                Ok(page) => {
                    this.handled = page.items;
                    this.handled_next = page.next_cursor;
                    this.handled_error = None;
                }
                Err(error) => this.handled_error = Some(error.panel_message("history")),
            }
            if this.handled_read.finish() {
                this.read_handled(cx);
            }
        });
    }

    pub(crate) fn read_older(&mut self, cx: &mut Context<Self>) {
        let Some(cursor) = self.handled_next.take() else { return };
        fetch(&self.client, cx, {
            let cursor = cursor.clone();
            move |client| client.handled(Some(&cursor))
        }, move |this, result, _| match result {
            Ok(page) => {
                this.handled.extend(page.items);
                this.handled_next = page.next_cursor;
            }
            Err(error) => {
                this.handled_next = Some(cursor);
                this.handled_error = Some(error.panel_message("history"));
            }
        });
    }

    pub(crate) fn draft(&self) -> Draft {
        self.request.as_ref().and_then(|request| self.drafts.get(&request.id)).cloned().unwrap_or_default()
    }

    fn draft_mut(&mut self) -> Option<&mut Draft> {
        let id = self.request.as_ref()?.id.clone();
        Some(self.drafts.entry(id).or_default())
    }

    pub(crate) fn edit_draft(&mut self, edit: impl FnOnce(&mut Draft), cx: &mut Context<Self>) {
        if let Some(draft) = self.draft_mut() {
            edit(draft);
        }
        cx.notify();
    }

    fn set_form(&mut self, form: Option<Form>, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_draft(|draft| draft.form = form, cx);
        self.fill_words(cx);
        if form.is_some() {
            window.focus(&self.words.focus_handle(cx));
        }
    }

    pub(crate) fn value_field(&self) -> Entity<TextInput> {
        self.secret.clone()
    }

    pub(crate) fn words_field(&self) -> Entity<TextInput> {
        self.words.clone()
    }

    fn with_shown<R>(&self, cx: &Context<Self>, read: impl FnOnce(&Request, &Shown) -> R) -> Option<R> {
        let request = self.request.as_ref()?;
        let draft = self.draft();
        let field = if request.kind == Some(PendingKind::Setting) { &self.secret } else { &self.words };
        let shown = Shown {
            picked: draft.picked.as_deref(),
            words: field.read(cx).text(),
            reach: draft.reach,
            scope: draft.scope,
            reading_change: request.is_change() && self.change().is_none(),
            design: self.design.as_ref().and_then(|(_, design)| design.as_ref().ok()),
        };
        Some(read(request, &shown))
    }

    fn press(&mut self, press: Press, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.request.as_ref().map(|request| request.project_id.clone()).unwrap_or_default();
        match press {
            Press::Write(write) => self.send(write, cx),
            Press::Form(form) => self.set_form(Some(form), window, cx),
            Press::Open(destination) => self.host.intent(Intent::from(destination).in_project(project)),
            Press::Log(id) => {
                self.host.intent(Intent::new(intents::WORKSTREAM_OPEN).with("id", id).with("tab", intents::WORKSTREAM_RUN_TAB).in_project(project))
            }
            Press::ForgeAccounts => self.host.intent(Intent::new(intents::SETTINGS_SECTION_OPEN).with("section", autopilot_kit::widgets::FORGE_SETTINGS)),
        }
    }

    fn send(&mut self, write: Write, cx: &mut Context<Self>) {
        let Some(id) = self.request.as_ref().map(|request| request.id.clone()).filter(|_| !self.status.busy) else { return };
        self.status.start();
        fetch(
            &self.client,
            cx,
            move |client| {
                let outcome = write.run(&client);
                Ok((outcome, client.pending().ok()))
            },
            move |this, result, cx| {
                let Ok((outcome, feed)) = result else { return };
                if outcome.is_ok() {
                    this.drafts.remove(&id);
                }
                if this.request.as_ref().is_some_and(|open| open.id == id) {
                    this.status = WriteStatus { error: outcome.as_ref().err().cloned(), ..Default::default() };
                    if outcome.is_ok() {
                        this.secret.update(cx, |input, cx| input.clear(cx));
                        this.fill_words(cx);
                    }
                }
                if let Some(feed) = feed {
                    this.take_feed(Rc::new(feed), cx);
                }
                this.host.refresh();
            },
        );
        cx.notify();
    }

    fn offer(&self, offer: Offer, cx: &mut Context<Self>) -> AnyElement {
        let press = offer.press;
        let button = Button::new(offer.key, offer.label)
            .disabled(self.status.busy || offer.blocked.is_some())
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.press(press.clone(), window, cx)));
        let button = match offer.blocked {
            Some(why) => button.explains_when_disabled().tooltip_text(why),
            None => button,
        };
        match offer.weight {
            Weight::Primary => button.primary(),
            Weight::Danger => button.danger(),
            Weight::Plain => button,
        }
        .into_any_element()
    }

    fn intent_button(&self, key: &'static str, label: &str, intent: &'static str, cx: &mut Context<Self>) -> Button {
        Button::new(key, label.to_owned()).on_click(cx.listener(move |this, _: &ClickEvent, _, _| this.host.intent(Intent::new(intent))))
    }

    fn actions(&self, cx: &mut Context<Self>) -> AnyElement {
        let row = || div().flex().flex_wrap().items_center().gap(px(8.));
        let form = self.draft().form;
        if let Some(form) = form {
            let write = self.with_shown(cx, |request, shown| request.form_write(form, shown)).flatten();
            let ready = write.is_some();
            let send = Button::new("send", form.send_label()).primary().pending(self.status.busy).disabled(!ready || self.status.busy);
            return div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(self.words.clone())
                .child(
                    row()
                        .child(send.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(write) = write.clone() {
                                this.send(write, cx);
                            }
                        })))
                        .child(Button::new("cancel", "Cancel").on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.set_form(None, window, cx)))),
                )
                .into_any_element();
        }
        let offers = self.with_shown(cx, Request::offers).unwrap_or_default();
        let buttons: Vec<AnyElement> = offers.into_iter().map(|offer| self.offer(offer, cx)).collect();
        row()
            .children(buttons)
            .child(div().flex_1())
            .child(self.intent_button("leave", "Leave pending", intents::REQUEST_LEAVE, cx))
            .into_any_element()
    }

    fn head(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let waiting = self.feed.as_ref().map_or(0, |feed| feed.len());
        let alone = self.page == Page::Request && self.settled.is_none() && waiting == 1;
        let back = div()
            .id("request-back")
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(6.))
            .py(px(4.))
            .rounded(px(5.))
            .cursor_pointer()
            .text_size(text::control())
            .text_color(color(base.accent))
            .hover(move |el| el.bg(color(base.panel_2)))
            .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.host.intent(Intent::new(intents::REQUEST_LEAVE))))
            .child(icons::line("arrow-left", 13., base.accent))
            .child(div().truncate().child(if self.back.is_empty() { "Back".to_owned() } else { format!("Back to {}", self.back) }));
        div()
            .flex_none()
            .h(px(44.))
            .px(px(14.))
            .flex()
            .items_center()
            .gap(px(10.))
            .border_b_1()
            .border_color(color(base.line_soft))
            .child(back)
            .child(div().flex_1())
            .child(div().flex_none().text_size(text::small()).text_color(color(base.dim)).child(remaining(waiting)))
            .when(waiting > 0 && !alone, |el| {
                let next = self.intent_button("next", "Next", intents::REQUEST_NEXT, cx);
                el.child(next.trailing(icons::line("arrow-right", 12., base.dim)).tooltip_text("The next request, oldest first (\u{2318}\u{21e7}N)"))
            })
            .into_any_element()
    }

    fn settled_banner(&self, outcome: Option<&Handled>, cx: &mut Context<Self>) -> AnyElement {
        let waiting = self.feed.as_ref().is_some_and(|feed| !feed.is_empty());
        let said = match outcome {
            Some(handled) => match &handled.note {
                Some(note) => format!("{} \u{b7} \u{201c}{note}\u{201d}", handled.outcome),
                None => handled.outcome.clone(),
            },
            None => "This no longer waits for you.".to_owned(),
        };
        let action = if waiting {
            self.intent_button("settled-next", "Next request", intents::REQUEST_NEXT, cx).primary()
        } else {
            self.intent_button("settled-handled", "Handled requests", intents::REQUESTS_HANDLED, cx)
        };
        Banner::neutral(said).action(action).into_any_element()
    }

    fn column(children: Vec<AnyElement>) -> AnyElement {
        tab_body("request-page")
            .items_center()
            .child(div().w_full().max_w(px(COLUMN)).flex().flex_col().gap(px(16.)).pb(px(24.)).children(children))
            .into_any_element()
    }

    fn render_request(&self, request: &Request, cx: &mut Context<Self>) -> AnyElement {
        let mut children = vec![self.identity(request), self.introduction(request)];
        match &self.settled {
            Some(outcome) => children.push(self.settled_banner(outcome.as_ref(), cx)),
            None => {
                children.extend(self.proof(request, cx));
                children.extend(self.status.banners());
                if let Some(note) = request.after_note().filter(|_| self.draft().form.is_none()) {
                    children.push(autopilot_kit::cards::hint(note).into_any_element());
                }
                children.push(self.actions(cx));
            }
        }
        children.push(self.foot(request, cx));
        Self::column(children)
    }

    fn foot(&self, request: &Request, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let open = request.open_offer();
        div()
            .pt(px(12.))
            .border_t_1()
            .border_color(color(base.line_soft))
            .flex()
            .items_center()
            .gap(px(10.))
            .child(div().flex_1().min_w_0().truncate().text_size(text::small()).text_color(color(base.dim)).child(request.subject.clone().unwrap_or_default()))
            .child(
                Button::new("foot-open", open.label)
                    .trailing(icons::line("arrow-right", 12., base.dim))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.press(open.press.clone(), window, cx))),
            )
            .into_any_element()
    }

    pub(crate) fn open_changes(&self, workstream: &str) {
        let project = self.request.as_ref().map(|request| request.project_id.clone()).unwrap_or_default();
        self.host.intent(Intent::new(intents::WORKSTREAM_OPEN).with("id", workstream).with("tab", "changes").in_project(project));
    }

    pub(crate) fn go(&self, handled: &Handled) {
        self.host.intent(Intent::from(handled.destination()).in_project(handled.project_id.clone()));
    }
}

impl Render for RequestsScreen {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let request = self.request.clone().filter(|_| self.page == Page::Request);
        let body = match &request {
            Some(request) => self.render_request(request, cx),
            None => Self::column(self.render_handled(cx)),
        };
        div().size_full().flex().flex_col().text_size(text::body()).child(self.head(cx)).child(body)
    }
}
