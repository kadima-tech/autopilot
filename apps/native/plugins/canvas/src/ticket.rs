//! Design tickets in the Canvas view. On the application canvas the open
//! tickets are listed in the inspector to pick up (for the selected view),
//! and the views they are about glow with what waits there. Opening one shows
//! its isolated canvas instead of the application canvas: a banner saying the
//! application canvas is unchanged, the rounds of proposals as columns (the
//! newest at the right, proposals stacked in each), and the ticket's design
//! sub-agent's composer docked under them, as the application canvas docks
//! its agent's. Wording and rules are in `tickets`.

use super::inspector::{heading, muted, section};
use super::model::CanvasTab;
use super::sheet::Mode;
use super::tickets::{self, Ticket, TicketPage};
use super::agent::dock;
use super::{AgentChat, CanvasScreen};
use autopilot_chat::ChatSource;
use autopilot_kit::screen::{self, Coalesced, ScreenEvent};
use autopilot_shared::api::encode as path;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Banner, Button, Chip, EmptyNote, Ring};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, Div, FontWeight, ScrollHandle,
    SharedString, Window,
};
use serde_json::json;

/// A proposal card's width in a round's column.
const CARD_W: f32 = 220.;
const BAR_H: f32 = 46.;

/// The design ticket open on its isolated canvas.
pub(crate) struct OpenTicket {
    pub id: String,
    pub page: Option<TicketPage>,
    /// The ticket's design sub-agent, once its conversation is open.
    pub agent: Option<AgentChat>,
    reads: Coalesced,
    columns: ScrollHandle,
}

impl OpenTicket {
    fn new(id: String) -> Self {
        Self {
            id,
            page: None,
            agent: None,
            reads: Coalesced::default(),
            columns: ScrollHandle::new(),
        }
    }
}

impl CanvasScreen {
    /// Reopen the ticket the window had open, once the canvas lists it.
    pub fn reopen_ticket(&mut self, id: Option<String>) {
        self.reopen = id;
    }

    /// The ticket open on its isolated canvas, for the window to remember.
    pub fn open_ticket_id(&self) -> Option<String> {
        self.ticket.as_ref().map(|ticket| ticket.id.clone())
    }

    /// After a canvas read: reopen the remembered ticket if it is still open.
    pub(super) fn reopen_listed(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.reopen.take() else {
            return;
        };
        if self.tickets().iter().any(|ticket| ticket.id == id && ticket.picked) {
            self.open_ticket(id, None, cx);
        }
    }

    fn tickets(&self) -> Vec<Ticket> {
        self.page
            .as_ref()
            .map(|page| page.tickets.clone())
            .unwrap_or_default()
    }

    /// The selected frame when it is a view of the app room: what a ticket is picked up for.
    fn selected_view(&self) -> Option<(String, String)> {
        let canvas = self.canvas()?;
        let frame = self.selected_frame()?;
        canvas
            .room(&frame.room)
            .filter(|room| room.is_app())
            .map(|_| (frame.id.clone(), frame.name.clone()))
    }

    /// Pick a ticket up (for `view` when given) and open its isolated canvas
    /// with its design sub-agent. The first pick-up asks the agent for round 1.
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
        self.ticket = Some(OpenTicket::new(id.clone()));
        cx.emit(ScreenEvent::Changed);
        self.overlay = None;
        self.error = None;
        let body = tickets::pickup_body(view.as_deref());
        let url = format!("/api/canvas/{}/tickets/{}/pickup", path(&project), path(&id));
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

    /// Pair the open ticket with its design sub-agent's chat.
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
        // Like the application canvas: the whole conversation on the Agent
        // tab, only the composer under the rounds on the Canvas tab.
        self.show_transcript(cx);
        cx.notify();
    }

    /// Read the open ticket's isolated canvas.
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
                    Ok(page) => ticket.page = Some(page),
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
        self.ticket = None;
        cx.emit(ScreenEvent::Changed);
        self.error = None;
        self.load(cx);
        cx.notify();
    }

    /// Choose a proposal; approval continues in the ticket's design gate.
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

    /* The application canvas ---------------------------------------------- */

    /// The header chip on the application canvas.
    pub(super) fn render_tickets_chip(&self) -> Option<AnyElement> {
        let label = tickets::chip(&self.tickets())?;
        Some(
            Chip::new(label)
                .dot(theme().base.amber)
                .small()
                .into_any_element(),
        )
    }

    /// The inspector's list of open design tickets, each to pick up or open.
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
            let label = tickets::pickup_label(&ticket, selected.as_ref().map(|(_, name)| name.as_str()));
            let view = if ticket.picked {
                None
            } else {
                selected.as_ref().map(|(id, _)| id.clone()).or(ticket.view.clone())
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
                            Button::new(SharedString::from(format!("canvas-ticket-{}", ticket.id)), label)
                                .when(!ticket.picked, Button::primary)
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.open_ticket(id.clone(), view.clone(), cx)
                                })),
                        ),
                    ),
            );
        }
        list
    }

    /// Under a highlighted view: what waits there; a click opens its ticket.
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

    /* The isolated canvas -------------------------------------------------- */

    /// The open ticket's isolated canvas, in place of the application canvas.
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
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.set_tab(CanvasTab::Canvas, window, cx);
                                if let Some(open) = this.ticket.as_ref() {
                                    open.columns.scroll_to_item(rounds.saturating_sub(1));
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .text_size(text::control())
                            .text_color(color(base.dim))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.project_name.clone()),
                    )
                    .child(
                        Button::new("canvas-ticket-back", tickets::BACK).on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.close_ticket(cx)),
                        ),
                    ),
            );
        let banner = div()
            .px(px(15.))
            .py(px(6.))
            .child(Banner::warning(tickets::isolated_banner(&ticket)));
        let root = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .child(banner)
            .children(error);
        if !canvas_tab {
            return root.child(self.render_ticket_conversation()).into_any_element();
        }
        root.children(progress.line.map(render_log_line))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.render_rounds(&ticket, window, cx)),
            )
            .child(self.render_ticket_dock())
            .into_any_element()
    }

    /// Where the ticket's sub-agent stands, from its chat.
    fn ticket_progress(&self, cx: &Context<Self>) -> tickets::Progress {
        let Some(agent) = self.ticket.as_ref().and_then(|open| open.agent.as_ref()) else {
            return tickets::progress(false, None, &[]);
        };
        let source = agent.chat.read(cx).source().read(cx);
        let view = source.view();
        tickets::progress(view.running(), view.status.as_deref(), &view.entries)
    }

    /// The Agent tab: the sub-agent's whole conversation, composer at the bottom.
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

    /// The rounds as columns, newest at the right, proposals stacked in each.
    fn render_rounds(&self, ticket: &Ticket, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let Some(open) = self.ticket.as_ref() else {
            return div().into_any_element();
        };
        let scroller = div()
            .id("canvas-ticket-rounds")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_x_scroll()
            .track_scroll(&open.columns)
            .p(px(16.))
            .flex()
            .items_start()
            .gap(px(16.));
        let Some(page) = open.page.as_ref() else {
            return scroller
                .child(muted("Opening the ticket's canvas…"))
                .into_any_element();
        };
        let rounds = tickets::rounds(&page.canvas);
        if rounds.is_empty() {
            return scroller
                .child(div().w(px(360.)).child(EmptyNote::new(tickets::NO_ROUNDS)))
                .into_any_element();
        }
        let newest = rounds.len();
        let mut columns = scroller;
        for round in &rounds {
            let mut column = div()
                .flex_none()
                .w(px(CARD_W))
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(
                    div()
                        .text_size(text::small())
                        .text_color(color(base.faint))
                        .child(tickets::round_heading(round.number, round.number == newest)),
                );
            for (ix, proposal) in round.proposals.iter().enumerate() {
                let chosen = ticket.chosen.as_deref() == Some(proposal.id.as_str());
                let laid = self.laid_out(proposal, window);
                let page_size = laid.as_ref().map(|laid| (laid.w, laid.h));
                let scale = CARD_W / super::model::FRAME_W as f32;
                let height = (proposal.height_for(page_size) - super::model::TAG_H) as f32 * scale;
                let sheet = self.sheet_with(
                    &page.canvas,
                    proposal,
                    (CARD_W, height),
                    Mode::Focus,
                    &format!("ticket-{}", proposal.id),
                    None,
                    window,
                );
                let frame = proposal.id.clone();
                column = column.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(5.))
                        .child(
                            div()
                                .text_size(text::control())
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(proposal.name.clone()),
                        )
                        .child(
                            div()
                                .when(chosen, |el| {
                                    el.border_2().border_color(color(base.accent)).m(px(-2.))
                                })
                                .child(sheet),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(muted(tickets::proposal_label(ix, round.number)))
                                .child(div().flex_1())
                                .child(
                                    Button::new(
                                        SharedString::from(format!("canvas-use-{}", proposal.id)),
                                        if chosen { tickets::CHOSEN } else { tickets::USE_THIS },
                                    )
                                    .when(chosen, Button::primary)
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        this.choose(frame.clone(), cx)
                                    })),
                                ),
                        ),
                );
            }
            columns = columns.child(column);
        }
        columns.into_any_element()
    }

    /// The ticket's sub-agent composer, docked under the rounds as the
    /// application canvas docks its agent's.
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

/// On the canvas, while the sub-agent works: one line of what it did last.
/// The whole of it is on the Agent tab.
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
