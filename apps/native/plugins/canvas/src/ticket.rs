use super::agent::dock;
use super::inspector::{heading, muted, section};
use super::model::CanvasTab;
use super::tickets::{self, Ticket, TicketPage};
use super::{AgentChat, CanvasScreen};
use autopilot_chat::ChatSource;
use autopilot_kit::screen::{self, Coalesced, ScreenEvent};
use autopilot_shared::api::encode as path;
use autopilot_shared::viewport::Viewport;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Banner, Button, Chip, EmptyNote, Ring};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, Div, FontWeight, MouseButton,
    SharedString, Window,
};
use serde_json::json;

const BAR_H: f32 = 46.;

pub(crate) struct OpenTicket {
    pub id: String,
    pub page: Option<TicketPage>,
    pub agent: Option<AgentChat>,
    reads: Coalesced,
    confirm_reset: bool,
    resetting: bool,
    approving: bool,
    approve_error: Option<String>,
    app_view: (Viewport, bool),
}

impl CanvasScreen {
    pub fn reopen_ticket(&mut self, id: Option<String>) {
        self.reopen = id;
    }

    pub fn open_ticket_id(&self) -> Option<String> {
        self.ticket.as_ref().map(|ticket| ticket.id.clone())
    }

    pub(super) fn reopen_listed(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.reopen.take() else {
            return;
        };
        if self
            .tickets()
            .iter()
            .any(|ticket| ticket.id == id && ticket.picked)
        {
            self.open_ticket(id, None, cx);
        }
    }

    fn tickets(&self) -> Vec<Ticket> {
        self.page
            .as_ref()
            .map(|page| page.tickets.clone())
            .unwrap_or_default()
    }

    fn selected_view(&self) -> Option<(String, String)> {
        let canvas = self.canvas()?;
        let frame = self.selected_frame()?;
        canvas
            .room(&frame.room)
            .filter(|room| room.is_app())
            .map(|_| (frame.id.clone(), frame.name.clone()))
    }

    pub(super) fn open_ticket(&mut self, id: String, view: Option<String>, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let ticket = self
            .tickets()
            .into_iter()
            .find(|ticket| ticket.id == id)
            .unwrap_or_default();
        let start = tickets::start_request(&Ticket {
            view_name: view
                .as_deref()
                .and_then(|view| self.canvas()?.frame(view))
                .map(|frame| frame.name.clone())
                .unwrap_or(ticket.view_name.clone()),
            ..ticket.clone()
        });
        let title = ticket.title.clone();
        // Keeps the application canvas's view for the way back.
        let app_view = match self.ticket.take() {
            Some(open) => open.app_view,
            None => (self.viewport, self.fitted),
        };
        self.fitted = false;
        self.drag = None;
        // The isolated board is smaller (header and banner): fit to its own bounds once painted.
        self.bounds.set(None);
        self.ticket = Some(OpenTicket {
            id: id.clone(),
            page: None,
            agent: None,
            reads: Coalesced::default(),
            confirm_reset: false,
            resetting: false,
            approving: false,
            approve_error: None,
            app_view,
        });
        cx.emit(ScreenEvent::Changed);
        self.overlay = None;
        self.error = None;
        let body = tickets::pickup_body(view.as_deref());
        let url = format!(
            "/api/canvas/{}/tickets/{}/pickup",
            path(&project),
            path(&id)
        );
        screen::fetch(
            &self.client,
            cx,
            move |client| client.send_json("POST", &url, body),
            move |this, result, cx| {
                match result {
                    Ok(value) => {
                        let conversation = value["conversationId"].as_str().map(str::to_owned);
                        let first = value["firstPickup"].as_bool().unwrap_or(false);
                        if let Some(conversation) = conversation {
                            this.pair_agent(&id, conversation, &title, first.then_some(start), cx);
                        }
                    }
                    Err(error) => this.error = Some(error.message()),
                }
                this.load_ticket(cx);
            },
        );
        cx.notify();
    }

    fn pair_agent(
        &mut self,
        id: &str,
        conversation: String,
        title: &str,
        request: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if !self.ticket.as_ref().is_some_and(|ticket| ticket.id == id) {
            return;
        }
        let Some(agent) = self.agent_chat(
            conversation,
            &format!("Design: {title}"),
            Some(tickets::FEEDBACK_PLACEHOLDER),
            cx,
        ) else {
            return;
        };
        if let Some(text) = request {
            agent.chat.update(cx, |chat, cx| chat.send_text(text, cx));
        }
        if let Some(ticket) = self.ticket.as_mut() {
            ticket.agent = Some(agent);
        }
        self.show_transcript(cx);
        cx.notify();
    }

    pub(super) fn load_ticket(&mut self, cx: &mut Context<Self>) {
        let (Some(project), Some(ticket)) = (self.project.clone(), self.ticket.as_mut()) else {
            return;
        };
        if !ticket.reads.start() {
            return;
        }
        let id = ticket.id.clone();
        let url = format!("/api/canvas/{}/tickets/{}", path(&project), path(&id));
        screen::fetch(
            &self.client,
            cx,
            move |client| client.get_json::<TicketPage>(&url),
            move |this, result, cx| {
                let Some(ticket) = this.ticket.as_mut().filter(|ticket| ticket.id == id) else {
                    return;
                };
                let again = ticket.reads.finish();
                match result {
                    Ok(page) => {
                        let dragged = this.dragged_at();
                        if let Some(ticket) = this.ticket.as_mut() {
                            ticket.page = Some(page);
                        }
                        this.keep_dragged(dragged);
                    }
                    Err(error) => this.error = Some(error.panel_message("design ticket")),
                }
                this.load_images(cx);
                if again {
                    this.load_ticket(cx);
                }
                cx.notify();
            },
        );
    }

    fn close_ticket(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.ticket.take() {
            (self.viewport, self.fitted) = open.app_view;
        }
        self.drag = None;
        self.bounds.set(None);
        cx.emit(ScreenEvent::Changed);
        self.error = None;
        self.load(cx);
        cx.notify();
    }

    /// Never reaches the application canvas.
    pub(super) fn move_on_ticket(
        &mut self,
        ops: Vec<serde_json::Value>,
        title: String,
        cx: &mut Context<Self>,
    ) {
        let (Some(project), Some(ticket)) = (self.project.clone(), self.ticket.as_ref()) else {
            return;
        };
        let url = format!(
            "/api/canvas/{}/tickets/{}/ops",
            path(&project),
            path(&ticket.id)
        );
        let body = super::model::ops_body(ops, Some(&title), false);
        screen::fetch(
            &self.client,
            cx,
            move |client| client.send_json("POST", &url, body),
            |this, result, cx| {
                if let Err(error) = result {
                    this.error = Some(error.message());
                }
                this.load_ticket(cx);
            },
        );
    }

    pub(super) fn approving(&self) -> bool {
        self.ticket.as_ref().is_some_and(|open| open.approving)
    }

    fn choose(&mut self, frame: String, cx: &mut Context<Self>) {
        let (Some(project), Some(ticket)) = (self.project.clone(), self.ticket.as_ref()) else {
            return;
        };
        let url = format!(
            "/api/canvas/{}/tickets/{}/choose",
            path(&project),
            path(&ticket.id)
        );
        screen::fetch(
            &self.client,
            cx,
            move |client| client.send_json("POST", &url, json!({ "frame": frame })),
            |this, result, cx| {
                if let Err(error) = result {
                    this.error = Some(error.message());
                }
                this.load_ticket(cx);
            },
        );
    }

    /// The server pins it as the design ticket's spec on its feature ticket; on refusal the reason stays with a retry and the choice is kept.
    fn approve(&mut self, cx: &mut Context<Self>) {
        let (Some(project), Some(open)) = (self.project.clone(), self.ticket.as_mut()) else {
            return;
        };
        if open.approving {
            return;
        }
        open.approving = true;
        open.approve_error = None;
        let id = open.id.clone();
        let url = format!(
            "/api/canvas/{}/tickets/{}/approve",
            path(&project),
            path(&id)
        );
        cx.notify();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.send_json("POST", &url, json!({})),
            move |this, result, cx| {
                let Some(open) = this.ticket.as_mut().filter(|open| open.id == id) else {
                    return;
                };
                open.approving = false;
                if let Err(error) = result {
                    open.approve_error = Some(tickets::approve_failed(&error.message()));
                }
                this.load_ticket(cx);
                cx.notify();
            },
        );
    }

    fn ask_reset(&mut self, asking: bool, cx: &mut Context<Self>) {
        if let Some(ticket) = self.ticket.as_mut() {
            ticket.confirm_reset = asking;
        }
        cx.notify();
    }

    /// The server stops the sub-agent, gives it a fresh conversation and empties the isolated canvas.
    fn reset_ticket(&mut self, cx: &mut Context<Self>) {
        let (Some(project), Some(open)) = (self.project.clone(), self.ticket.as_mut()) else {
            return;
        };
        if open.resetting {
            return;
        }
        open.resetting = true;
        let id = open.id.clone();
        let ticket = open
            .page
            .as_ref()
            .map(|page| page.ticket.clone())
            .unwrap_or_else(|| {
                self.tickets()
                    .into_iter()
                    .find(|ticket| ticket.id == id)
                    .unwrap_or_default()
            });
        let url = format!("/api/canvas/{}/tickets/{}/reset", path(&project), path(&id));
        self.error = None;
        cx.notify();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.send_json("POST", &url, json!({})),
            move |this, result, cx| {
                let Some(open) = this.ticket.as_mut().filter(|open| open.id == id) else {
                    return;
                };
                open.resetting = false;
                match result {
                    Ok(value) => {
                        open.confirm_reset = false;
                        open.agent = None;
                        this.selected = None;
                        this.fitted = false;
                        if let Some(conversation) = value["conversationId"].as_str() {
                            let start = tickets::start_request(&ticket);
                            this.pair_agent(
                                &id,
                                conversation.to_owned(),
                                &ticket.title,
                                Some(start),
                                cx,
                            );
                        }
                    }
                    Err(error) => this.error = Some(error.message()),
                }
                this.load_ticket(cx);
                cx.notify();
            },
        );
    }

    fn render_ticket_banner(&self, ticket: &Ticket, cx: &mut Context<Self>) -> AnyElement {
        let open = self.ticket.as_ref();
        if !open.is_some_and(|open| open.confirm_reset) {
            if let Some(error) = open.and_then(|open| open.approve_error.clone()) {
                let approving = open.is_some_and(|open| open.approving);
                return Banner::error(error)
                    .action(
                        Button::new("canvas-ticket-approve-again", tickets::TRY_AGAIN)
                            .pending(approving)
                            .pending_label(tickets::APPROVING)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.approve(cx))),
                    )
                    .into_any_element();
            }
            let approved = open
                .and_then(|open| open.page.as_ref())
                .and_then(|page| tickets::approved_banner(&page.canvas, ticket));
            return match approved {
                Some(message) => Banner::neutral(message).into_any_element(),
                None => Banner::warning(tickets::isolated_banner(ticket)).into_any_element(),
            };
        }
        let resetting = open.is_some_and(|open| open.resetting);
        let question = open
            .and_then(|open| open.page.as_ref())
            .map(|page| tickets::reset_question(&page.canvas))
            .unwrap_or_else(|| tickets::reset_question(&Default::default()));
        Banner::warning(question)
            .action(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(
                        Button::new("canvas-ticket-reset-yes", tickets::RESET_CONFIRM)
                            .danger()
                            .pending(resetting)
                            .pending_label(tickets::RESETTING)
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.reset_ticket(cx)),
                            ),
                    )
                    .child(
                        Button::new("canvas-ticket-reset-no", tickets::RESET_KEEP)
                            .disabled(resetting)
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.ask_reset(false, cx)
                                }),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_tickets_chip(&self) -> Option<AnyElement> {
        let label = tickets::chip(&self.tickets())?;
        Some(
            Chip::new(label)
                .dot(theme().base.amber)
                .small()
                .into_any_element(),
        )
    }

    pub(super) fn render_tickets_section(&self, cx: &mut Context<Self>) -> Div {
        let open = self.tickets();
        let selected = self.selected_view();
        let mut list = section().child(heading(tickets::TICKETS_HEADING));
        if open.is_empty() {
            return list.child(EmptyNote::new(tickets::NO_TICKETS).compact());
        }
        if open.iter().any(|ticket| ticket.view.is_some()) {
            list = list.child(muted(tickets::TICKETS_HINT));
        }
        for ticket in open {
            let label =
                tickets::pickup_label(&ticket, selected.as_ref().map(|(_, name)| name.as_str()));
            let view = if ticket.picked {
                None
            } else {
                selected
                    .as_ref()
                    .map(|(id, _)| id.clone())
                    .or(ticket.view.clone())
            };
            let id = ticket.id.clone();
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(text::control())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(ticket.title.clone()),
                    )
                    .child(muted(tickets::ticket_line(&ticket)))
                    .child(
                        div().child(
                            Button::new(
                                SharedString::from(format!("canvas-ticket-{}", ticket.id)),
                                label,
                            )
                            .when(!ticket.picked, Button::primary)
                            .on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| {
                                    this.open_ticket(id.clone(), view.clone(), cx)
                                },
                            )),
                        ),
                    ),
            );
        }
        list
    }

    /// The board lends the page out while it draws, so it passes the tickets.
    pub(super) fn render_view_label(
        here: &[&Ticket],
        frame: &str,
        zoom: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let first = here.first()?;
        let id = first.id.clone();
        let view = (!first.picked).then(|| frame.to_owned());
        let label_zoom = zoom.min(1.4);
        Some(
            div()
                .id(SharedString::from(format!("canvas-view-ticket-{frame}")))
                .mt(px(6. * label_zoom))
                .text_size(px(12. * label_zoom))
                .text_color(color(theme().base.amber))
                .cursor_pointer()
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open_ticket(id.clone(), view.clone(), cx)
                }))
                .child(tickets::view_label(here))
                .into_any_element(),
        )
    }

    pub(super) fn render_isolated(
        &mut self,
        error: Option<Div>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let ticket = self
            .ticket
            .as_ref()
            .and_then(|open| open.page.as_ref())
            .map(|page| page.ticket.clone())
            .or_else(|| {
                let id = self.ticket.as_ref()?.id.clone();
                self.tickets().into_iter().find(|ticket| ticket.id == id)
            })
            .unwrap_or_default();
        let page = self.ticket.as_ref().and_then(|open| open.page.as_ref());
        let note = page
            .map(|page| tickets::chosen_note(&page.canvas, &ticket))
            .unwrap_or_else(|| tickets::NOTHING_CHOSEN.to_owned());
        let rounds = page.map_or(0, |page| tickets::rounds(&page.canvas).len());
        let progress = self.ticket_progress(cx);
        let canvas_tab = self.tab == CanvasTab::Canvas;
        let bar = || div().h_full().flex().items_center().gap(px(10.));
        let header = div()
            .h(px(BAR_H))
            .flex_none()
            .flex()
            .items_end()
            .gap(px(10.))
            .px(px(15.))
            .bg(color(base.panel))
            .border_b_1()
            .border_color(color(base.line))
            .child(self.render_tabs(cx))
            .child(
                bar()
                    .min_w_0()
                    .child(div().text_color(color(base.faint)).child("|"))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(text::body())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tickets::isolated_title(&ticket)),
                    )
                    .child(
                        div()
                            .id("canvas-ticket-progress")
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(Ring::new(progress.running))
                            .child(muted(progress.label)),
                    ),
            )
            .child(div().flex_1())
            .child(
                bar()
                    .child(muted(note))
                    .child(
                        Button::new("canvas-ticket-newest", tickets::NEWEST)
                            .disabled(rounds == 0)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.set_tab(CanvasTab::Canvas, window, cx);
                                this.show_newest(cx);
                            })),
                    )
                    .child(
                        Button::new("canvas-ticket-reset", tickets::RESET)
                            .tooltip_text(tickets::RESET_HINT)
                            .disabled(
                                self.ticket
                                    .as_ref()
                                    .is_none_or(|open| open.page.is_none() || open.resetting)
                                    || ticket.approved.is_some(),
                            )
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.ask_reset(true, cx)),
                            ),
                    )
                    .child(
                        div()
                            .text_size(text::control())
                            .text_color(color(base.dim))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.project_name.clone()),
                    )
                    .child(Button::new("canvas-ticket-back", tickets::BACK).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.close_ticket(cx)),
                    )),
            );
        let banner = div()
            .px(px(15.))
            .py(px(6.))
            .child(self.render_ticket_banner(&ticket, cx));
        let root = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .child(banner)
            .children(error);
        if !canvas_tab {
            return root
                .child(self.render_ticket_conversation())
                .into_any_element();
        }
        root.children(progress.line.map(render_log_line))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.render_board(window, cx)),
            )
            .child(self.render_ticket_dock())
            .into_any_element()
    }

    fn ticket_progress(&self, cx: &Context<Self>) -> tickets::Progress {
        let Some(agent) = self.ticket.as_ref().and_then(|open| open.agent.as_ref()) else {
            return tickets::progress(false, None, &[]);
        };
        let source = agent.chat.read(cx).source().read(cx);
        let view = source.view();
        tickets::progress(view.running(), view.status.as_deref(), &view.entries)
    }

    fn render_ticket_conversation(&self) -> AnyElement {
        match self.ticket.as_ref().and_then(|open| open.agent.as_ref()) {
            Some(agent) => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(agent.chat.clone())
                .into_any_element(),
            None => div()
                .flex_1()
                .p(px(16.))
                .child(muted(tickets::OPENING_AGENT))
                .into_any_element(),
        }
    }

    pub(super) fn render_proposal_choice(
        frame: &str,
        slot: Option<tickets::Slot>,
        choice: tickets::Choice,
        approving: bool,
        zoom: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Canvas chrome: it stays legible rather than growing with the screens.
        let chrome = zoom.clamp(0.6, 1.25);
        let id = frame.to_owned();
        let choose_id = id.clone();
        let step = choice.step;
        let leads = slot.as_ref().is_none_or(|slot| slot.leads);
        let proposal_label = slot.as_ref().map(|slot| slot.label.clone());
        let label = slot.map(|slot| match slot.part {
            Some(part) => format!("{} · {part}", slot.label),
            None => slot.label,
        });
        let row = div()
            .mt(px(6. * chrome))
            .flex()
            .items_center()
            .gap(px(6. * chrome))
            .text_size(px(12. * chrome))
            .children(label.map(muted))
            .child(div().flex_1())
            .when(leads, |row| {
                row.child(
                    div()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            Button::new(
                                SharedString::from(format!("canvas-use-{frame}")),
                                choice.label,
                            )
                            .when(choice.primary, Button::primary)
                            .disabled(step == tickets::ChoiceStep::Closed)
                            .when(step == tickets::ChoiceStep::Approve, |button| {
                                button.pending(approving).pending_label(tickets::APPROVING)
                            })
                            .on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| match step {
                                    tickets::ChoiceStep::Choose => {
                                        this.choose(choose_id.clone(), cx)
                                    }
                                    tickets::ChoiceStep::Approve => this.approve(cx),
                                    tickets::ChoiceStep::Closed => {}
                                },
                            )),
                        ),
                )
            });
        let iterate = (leads && step != tickets::ChoiceStep::Closed)
            .then(|| proposal_label.unwrap_or_else(|| id.clone()))
            .map(|name| {
                div()
                    .mt(px(4. * chrome))
                    .flex()
                    .flex_wrap()
                    .gap(px(4. * chrome))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .children(tickets::IterationMode::ALL.iter().map(|mode| {
                        let mode = *mode;
                        let name = name.clone();
                        Button::new(
                            SharedString::from(format!("canvas-iterate-{}-{id}", mode.key())),
                            mode.label(),
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, window, cx| {
                                this.iterate(mode, &name, window, cx)
                            },
                        ))
                    }))
            });
        div().child(row).children(iterate).into_any_element()
    }

    fn iterate(
        &mut self,
        mode: tickets::IterationMode,
        proposal: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(agent) = self.ticket.as_ref().and_then(|open| open.agent.as_ref()) else {
            return;
        };
        let text = mode.draft(proposal);
        agent
            .chat
            .update(cx, |chat, cx| chat.set_draft(text, window, cx));
    }

    fn show_newest(&mut self, cx: &mut Context<Self>) {
        let rect = self.board_canvas().and_then(|canvas| {
            let newest = tickets::rounds(canvas).pop()?;
            canvas.room_rect(&newest.room.id)
        });
        if let Some(rect) = rect {
            self.fit_to(rect, cx);
        }
    }

    fn render_ticket_dock(&self) -> AnyElement {
        let composer: AnyElement = match self.ticket.as_ref().and_then(|open| open.agent.as_ref()) {
            Some(agent) => agent.chat.clone().into_any_element(),
            None => div()
                .p(px(13.))
                .child(muted(tickets::OPENING_AGENT))
                .into_any_element(),
        };
        dock().child(composer).into_any_element()
    }
}

fn render_log_line(line: String) -> AnyElement {
    let base = theme().base;
    div()
        .id("canvas-ticket-log")
        .flex_none()
        .mx(px(15.))
        .mt(px(4.))
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(10.))
        .py(px(6.))
        .rounded(px(6.))
        .border_1()
        .border_color(color(base.line))
        .bg(color(base.panel))
        .child(Ring::new(true))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .text_size(text::control())
                .text_color(color(base.dim))
                .child(line),
        )
        .into_any_element()
}
