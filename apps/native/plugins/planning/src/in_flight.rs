//! The "In flight" side panel beside the PM conversation: every initiative
//! the PM keeps, with what is moving, what needs a check and what is still
//! open. A row opens the initiative's linked work, owners and evidence; a
//! signed-off one shows what proved it complete. It renders the server's
//! read model (`autopilot_shared::initiatives`) and changes nothing itself:
//! "Ask PM" puts the outcome in the composer and "Sign off" is the one
//! `initiative.edit` a person sends.

use autopilot_kit::cards::{dim, hint, title};
use autopilot_shared::initiatives::{
    self as model, Initiative, InitiativeEvidence, InitiativeItem, ALL_IN_FLIGHT,
    IN_FLIGHT_EMPTY, IN_FLIGHT_EMPTY_HINT, IN_FLIGHT_ERROR, IN_FLIGHT_HEADING, IN_FLIGHT_HINT,
    IN_FLIGHT_LOADING, LATEST_PM_UPDATE, RECENTLY_SIGNED_OFF,
};
use autopilot_shared::present::now_seconds;
use autopilot_ui::theme::{color, text, theme};
use autopilot_shared::panel_sizes::{panels, Edge};
use autopilot_ui::{Banner, Button, Resizable};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, Context, EventEmitter, FontWeight,
    KeyDownEvent, SharedString, Window,
};
use std::rc::Rc;

/// What the panel asks its host to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InFlightEvent {
    SignOff(String),
    OpenTask(String),
    Retry,
}

/// Starts the PM composer with the outcome in context; it needs the window
/// to focus the composer, which an event does not carry.
pub type AskPm = Rc<dyn Fn(String, &mut Window, &mut App)>;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Load {
    Loading,
    Failed,
    Ready,
}

pub struct InFlightPanel {
    initiatives: Vec<Initiative>,
    load: Load,
    /// The initiative whose details are open.
    open: Option<String>,
    show_signed_off: bool,
    /// Finished items of the open initiative are collapsed until asked for.
    show_done_items: bool,
    signing: Option<String>,
    refusal: Option<String>,
    ask: Option<AskPm>,
}

impl EventEmitter<InFlightEvent> for InFlightPanel {}

impl Default for InFlightPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl InFlightPanel {
    pub fn new() -> Self {
        Self {
            initiatives: Vec::new(),
            load: Load::Loading,
            open: None,
            show_signed_off: false,
            show_done_items: false,
            signing: None,
            refusal: None,
            ask: None,
        }
    }

    /// What "Ask PM" does; without one the button is not shown.
    pub fn on_ask(&mut self, ask: AskPm) {
        self.ask = Some(ask);
    }

    /// The overview's initiatives arrived.
    pub fn set_initiatives(&mut self, initiatives: Vec<Initiative>, cx: &mut Context<Self>) {
        if self
            .open
            .as_ref()
            .is_some_and(|id| !initiatives.iter().any(|initiative| &initiative.id == id))
        {
            self.open = None;
        }
        self.initiatives = initiatives;
        self.load = Load::Ready;
        cx.notify();
    }

    /// The overview could not be read; kept data stays on screen.
    pub fn set_failed(&mut self, cx: &mut Context<Self>) {
        if self.load != Load::Ready {
            self.load = Load::Failed;
            cx.notify();
        }
    }

    pub fn set_loading(&mut self, cx: &mut Context<Self>) {
        self.load = Load::Loading;
        self.initiatives.clear();
        self.open = None;
        cx.notify();
    }

    /// Open one initiative's details (a fixture or an intent).
    pub fn open(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.open = id;
        cx.notify();
    }

    pub fn set_show_signed_off(&mut self, show: bool, cx: &mut Context<Self>) {
        self.show_signed_off = show;
        cx.notify();
    }

    pub fn set_show_done_items(&mut self, show: bool, cx: &mut Context<Self>) {
        self.show_done_items = show;
        cx.notify();
    }

    /// How a sign-off ended: a refusal is shown with the server's reason.
    pub fn signed(&mut self, refusal: Option<String>, cx: &mut Context<Self>) {
        self.signing = None;
        self.refusal = refusal;
        cx.notify();
    }

    fn opened(&self) -> Option<&Initiative> {
        let id = self.open.as_ref()?;
        self.initiatives.iter().find(|initiative| &initiative.id == id)
    }

    fn render_row(&self, ix: usize, initiative: &Initiative, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let id = initiative.id.clone();
        let open = {
            let id = id.clone();
            move |this: &mut Self, cx: &mut Context<Self>| {
                this.open = Some(id.clone());
                this.show_done_items = false;
                this.refusal = None;
                cx.notify();
            }
        };
        let on_key = open.clone();
        div()
            .id(SharedString::from(format!("in-flight-{id}")))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(4.))
            .p(px(12.))
            .rounded(px(4.))
            .border_1()
            .border_color(color(base.line))
            .bg(color(base.panel))
            .cursor_pointer()
            .hover(move |el| el.bg(color(base.panel_3)))
            .tab_index(ix as isize)
            .focus(move |el| el.border_color(color(base.accent)).bg(color(base.panel_3)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| open(this, cx)))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "enter" {
                    on_key(this, cx);
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(subheading(initiative.title.clone()).flex_1().min_w_0().truncate())
                    .child(badge(&initiative.status_label, &initiative.tone)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(dim(initiative.headline.clone()).flex_1().min_w_0().truncate())
                    .child(hint(initiative.owner_label().to_owned())),
            )
            .into_any_element()
    }

    fn render_list(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (open, signed) = model::split(&self.initiatives);
        let mut rows: Vec<AnyElement> = open
            .iter()
            .enumerate()
            .map(|(ix, initiative)| self.render_row(ix, initiative, cx))
            .collect();
        if open.is_empty() {
            rows.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .py(px(8.))
                    .child(subheading(IN_FLIGHT_EMPTY))
                    .child(dim(IN_FLIGHT_EMPTY_HINT))
                    .into_any_element(),
            );
        }
        if !signed.is_empty() {
            let showing = self.show_signed_off;
            rows.push(
                link("in-flight-signed-off", RECENTLY_SIGNED_OFF)
                    .tab_index(open.len() as isize)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.show_signed_off = !showing;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
            if showing {
                let start = open.len() + 1;
                rows.extend(
                    signed
                        .iter()
                        .enumerate()
                        .map(|(ix, initiative)| self.render_row(start + ix, initiative, cx)),
                );
            }
        }
        rows
    }

    fn render_item(&self, item: &InitiativeItem, cx: &mut Context<Self>) -> AnyElement {
        let task = item.task_id.clone();
        let name = link(SharedString::from(format!("in-flight-item-{}", item.id)), item.title.clone())
            .when_some(task, |el, task| {
                el.tab_index(0).on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    cx.emit(InFlightEvent::OpenTask(task.clone()));
                }))
            });
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(name)
                    .child(hint(item.caption())),
            )
            .child(badge(&item.state_label, &item.tone))
            .into_any_element()
    }

    fn render_detail(&self, initiative: &Initiative, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let base = theme().base;
        let now = now_seconds();
        let back = Button::new("in-flight-back", ALL_IN_FLIGHT).on_click(cx.listener(
            |this, _: &ClickEvent, _, cx| {
                this.open = None;
                this.refusal = None;
                cx.notify();
            },
        ));
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(16.))
            .rounded(px(8.))
            .border_1()
            .border_color(color(base.line))
            .bg(color(base.panel))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(heading(initiative.title.clone()))
                    .child(badge(&initiative.status_label, &initiative.tone)),
            );
        if initiative.is_signed_off() {
            body = body
                .children(initiative.proof.iter().map(evidence_link))
                .children(initiative.sign_off_line(now).map(dim))
                .children(
                    initiative
                        .previous_change()
                        .map(|event| hint(format!("{} · {}", day_caption(&event.at, now), event.summary))),
                );
        } else {
            let (finished, active): (Vec<&InitiativeItem>, Vec<&InitiativeItem>) =
                initiative.items.iter().partition(|item| item.is_closed());
            body = body
                .child(dim(initiative.headline.clone()))
                .children(active.iter().map(|item| self.render_item(item, cx)));
            if !finished.is_empty() {
                let showing = self.show_done_items;
                let marker = if showing { "▾" } else { "▸" };
                body = body.child(
                    link(
                        "in-flight-done-items",
                        format!("{marker} {}", model::done_items_label(finished.len())),
                    )
                    .tab_index(0)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.show_done_items = !showing;
                        cx.notify();
                    })),
                );
                if showing {
                    body = body.children(finished.iter().map(|item| self.render_item(item, cx)));
                }
            }
            if let Some(latest) = &initiative.latest {
                body = body
                    .child(hint(LATEST_PM_UPDATE))
                    .child(match latest.evidence.first() {
                        Some(evidence) => evidence_link(evidence),
                        None => dim(latest.headline()).into_any_element(),
                    })
                    .child(hint(latest.caption(now)));
            }
            let draft = initiative.ask_pm_draft();
            let id = initiative.id.clone();
            let signing = self.signing.as_deref() == Some(id.as_str());
            body = body.child(
                div()
                    .flex()
                    .gap(px(8.))
                    .pt(px(4.))
                    .when(initiative.ready_for_sign_off(), |el| {
                        el.child(
                            Button::new("in-flight-sign-off", "Sign off")
                                .primary()
                                .pending(signing)
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.signing = Some(id.clone());
                                    this.refusal = None;
                                    cx.emit(InFlightEvent::SignOff(id.clone()));
                                    cx.notify();
                                })),
                        )
                    })
                    .when_some(self.ask.clone(), |el, ask| {
                        el.child(Button::new("in-flight-ask", "Ask PM").on_click(
                            move |_: &ClickEvent, window, cx| ask(draft.clone(), window, cx),
                        ))
                    }),
            );
        }
        let mut out = vec![div().flex().child(back).into_any_element()];
        if let Some(refusal) = &self.refusal {
            out.push(Banner::error(refusal.clone()).into_any_element());
        }
        out.push(body.into_any_element());
        out
    }
}

impl Render for InFlightPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        let open_count = model::split(&self.initiatives).0.len();
        let head = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(heading(IN_FLIGHT_HEADING).flex_1())
                    .when(self.load == Load::Ready && open_count > 0, |el| {
                        el.child(badge(&model::open_label(&self.initiatives), "info"))
                    }),
            )
            .when(self.load == Load::Ready && open_count > 0, |el| el.child(dim(IN_FLIGHT_HINT)));
        let body: Vec<AnyElement> = match (&self.load, self.opened().cloned()) {
            (Load::Loading, _) => vec![dim(IN_FLIGHT_LOADING).into_any_element()],
            (Load::Failed, _) => vec![
                subheading(IN_FLIGHT_ERROR).into_any_element(),
                div()
                    .flex()
                    .child(Button::new("in-flight-retry", "Retry").on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.load = Load::Loading;
                            cx.emit(InFlightEvent::Retry);
                            cx.notify();
                        },
                    )))
                    .into_any_element(),
            ],
            (Load::Ready, Some(initiative)) => self.render_detail(&initiative, cx),
            (Load::Ready, None) => self.render_list(cx),
        };
        div()
            .id("in-flight")
            .key_context("InFlight")
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(16.))
            .bg(color(base.panel))
            .text_size(text::control())
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                // Escape leaves the details for the list it came from.
                if event.keystroke.key == "escape" && this.open.is_some() {
                    this.open = None;
                    cx.notify();
                }
            }))
            .child(head)
            .child(
                // The heading stays put while the list scrolls under it.
                div()
                    .id("in-flight-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .children(body),
            )
    }
}

fn heading(text_: impl Into<SharedString>) -> gpui::Div {
    title(text_).text_size(text::title())
}

fn subheading(text_: impl Into<SharedString>) -> gpui::Div {
    title(text_).text_size(text::body())
}

/// A status in its tone: `attention` waits on someone, `good` is settled.
fn badge(label: &str, tone: &str) -> AnyElement {
    let base = theme().base;
    let fg = match tone {
        "attention" => base.amber,
        "good" => base.green,
        _ => base.accent,
    };
    div()
        .flex_none()
        .px(px(8.))
        .py(px(2.))
        .rounded(px(4.))
        .bg(color(base.panel_3))
        .text_size(text::small())
        .font_weight(FontWeight::MEDIUM)
        .text_color(color(fg))
        .child(label.to_owned())
        .into_any_element()
}

fn link(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>) -> gpui::Stateful<gpui::Div> {
    let base = theme().base;
    div()
        .id(id)
        .py(px(2.))
        .text_color(color(base.accent))
        .cursor_pointer()
        .hover(move |el| el.underline())
        .child(label.into())
}

fn evidence_link(evidence: &InitiativeEvidence) -> AnyElement {
    let url = evidence.url.clone();
    link(
        SharedString::from(format!("in-flight-evidence-{}-{}", evidence.kind, evidence.label)),
        evidence.label.clone(),
    )
    .when_some(url, |el, url| el.on_click(move |_: &ClickEvent, _, cx| cx.open_url(&url)))
    .into_any_element()
}

fn day_caption(at: &str, now: i64) -> String {
    model::day_label(at, now)
}

impl super::PlanningScreen {
    /// The PM conversation with the In flight panel beside it, so the whole
    /// project stays in view while talking to the PM.
    pub(super) fn render_with_in_flight(&self, chat: super::Chat) -> AnyElement {
        let base = theme().base;
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .child(div().flex_1().min_w_0().min_h_0().flex().flex_col().child(chat))
            .child(
                Resizable::new(
                    panels::PLANNING_IN_FLIGHT,
                    Edge::Left,
                    div()
                        .size_full()
                        .min_h_0()
                        .border_l_1()
                        .border_color(color(base.line))
                        .child(self.in_flight.clone()),
                )
                .default_fraction(0.4),
            )
            .into_any_element()
    }
}
