//! The Head of Product, on the Projects screen: its conversation first, with
//! Project overview and Delegations as detail tabs. The chat entity,
//! inspected source and dispatch binding survive all three tabs and project
//! drill-downs.
mod backend;

use autopilot_kit::cards::{card, dim, hint, row, title, tone_badge};
use autopilot_kit::screen::{self, show, ScreenEvent};
use std::rc::Rc;

use autopilot_chat::{
    chat_view, ApiChatSource, ChatIntent, ChatSource, ChatView, Transcript, WidgetRegistry,
};
use autopilot_shared::api::ApiClient;
use autopilot_shared::de::text_at;
use autopilot_shared::stream::StreamMessage;
use autopilot_shared::supervisor::{self, Destination, Overview, Project, Routing};
use autopilot_ui::markdown::LinkHandler;
use autopilot_ui::prelude::*;
use autopilot_ui::{Banner, Button, EmptyNote, Pill, Tabs};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, Entity, EventEmitter, SharedString,
    Window,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct SupervisorScreen {
    client: ApiClient,
    chat: Entity<ChatView<ApiChatSource>>,
    routing: Arc<Mutex<Routing>>,
    overview: Option<Overview>,
    tab: usize,
    tab_focus: [gpui::FocusHandle; supervisor::TABS.len()],
    selected: Option<String>,
    loading: bool,
    error: Option<String>,
}
impl EventEmitter<ScreenEvent> for SupervisorScreen {}
impl SupervisorScreen {
    pub fn new(
        client: ApiClient,
        links: LinkHandler,
        widgets: Rc<WidgetRegistry>,
        cx: &mut Context<Self>,
    ) -> Self {
        let routing = Arc::new(Mutex::new(Routing::default()));
        let backend = Arc::new(backend::Backend(routing.clone()));
        let source = cx.new(|cx| ApiChatSource::new(client.clone(), backend, cx));
        cx.subscribe(&source, |this, _, intent: &ChatIntent, cx| {
            if let Some((project_id, seq)) = supervisor::parse_reply_target(&intent.target) {
                let destination = this
                    .overview
                    .as_ref()
                    .and_then(|o| o.projects.iter().find(|p| p.id == project_id))
                    .filter(|p| p.reports.iter().any(|r| r.seq == seq && r.unresolved))
                    .map(|p| Destination {
                        project_id: p.id.clone(),
                        project_name: p.name.clone(),
                        source_seq: Some(seq),
                    });
                if let Some(destination) = destination {
                    this.bind(Some(destination), cx);
                } else {
                    this.error = Some(
                        "This escalation has changed. Refresh its source report before replying."
                            .into(),
                    );
                    cx.notify();
                }
            }
        })
        .detach();
        let chat = chat_view(source, widgets, links, cx);
        // Conversation first; a detail tab replaces it only when chosen.
        chat.update(cx, |chat, cx| {
            chat.set_transcript(Transcript::Full, cx);
        });
        cx.observe(&chat, |_, _, cx| cx.notify()).detach();
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_secs(15))
                .await;
            if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                break;
            }
        })
        .detach();
        let mut this = Self {
            client,
            chat,
            routing,
            overview: None,
            tab: 0,
            tab_focus: std::array::from_fn(|_| cx.focus_handle()),
            selected: None,
            loading: false,
            error: None,
        };
        this.refresh(cx);
        this
    }
    pub fn turn(&self, cx: &gpui::App) -> Option<autopilot_shared::chat::ChatTurnState> {
        self.chat.read(cx).source().read(cx).view().turn.clone()
    }
    pub fn on_stream(&mut self, message: &StreamMessage, cx: &mut Context<Self>) {
        let source = self.chat.read(cx).source().clone();
        source.update(cx, |source, cx| source.on_stream(message, cx));
        if matches!(
            message,
            StreamMessage::Planning { .. } | StreamMessage::Chat { .. } | StreamMessage::Other(_)
        ) {
            self.refresh(cx);
        }
    }
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.loading = true;
        screen::fetch(
            &self.client,
            cx,
            |client| client.supervisor(),
            |this, result, cx| {
                this.loading = false;
                match result {
                    Ok(overview) => {
                        if let Ok(mut routing) = this.routing.lock() {
                            routing.access_changed(&overview.projects);
                        }
                        if this
                            .selected
                            .as_ref()
                            .is_some_and(|id| !overview.projects.iter().any(|p| &p.id == id))
                        {
                            this.selected = None;
                        }
                        this.overview = Some(overview);
                        this.error = None;
                        // Re-read persisted transcript to remove revoked/deleted project context.
                        let source = this.chat.read(cx).source().clone();
                        source.update(cx, |source, cx| source.refresh(cx));
                    }
                    Err(error) => {
                        this.error = Some(error.message());
                        this.overview = None;
                    }
                }
            },
        );
    }
    /// Show one of [`supervisor::TABS`]; the conversation is the first.
    pub fn set_tab(&mut self, tab: usize, cx: &mut Context<Self>) {
        self.tab = tab;
        self.chat.update(cx, |chat, cx| {
            chat.set_transcript(
                if tab == 0 {
                    Transcript::Full
                } else {
                    Transcript::Hidden
                },
                cx,
            )
        });
        cx.notify();
    }
    fn bind(&mut self, target: Option<Destination>, cx: &mut Context<Self>) {
        if let Ok(mut routing) = self.routing.lock() {
            self.error = routing.bind(target).err();
        }
        self.set_tab(0, cx);
    }
    fn project_actions(
        &self,
        project: &Project,
        conversation: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = project.id.clone();
        let pm = id.clone();
        let conversation = conversation.map(str::to_owned);
        let board = id.clone();
        let destination = Destination {
            project_id: id.clone(),
            project_name: project.name.clone(),
            source_seq: None,
        };
        row()
            .child(
                Button::new(SharedString::from(format!("project-{id}")), "Project").on_click(
                    cx.listener(move |_, _: &ClickEvent, _, cx| {
                        cx.emit(ScreenEvent::Open {
                            handles: show::PROJECTS,
                            project: Some(id.clone()),
                            workstream: None,
                        });
                    }),
                ),
            )
            .child(
                Button::new(SharedString::from(format!("pm-{pm}")), "PM conversation").on_click(
                    cx.listener(move |_, _: &ClickEvent, _, cx| {
                        cx.emit(ScreenEvent::OpenPm {
                            project: pm.clone(),
                            conversation: conversation.clone(),
                        });
                    }),
                ),
            )
            .child(
                Button::new(SharedString::from(format!("board-{board}")), "Board").on_click(
                    cx.listener(move |_, _: &ClickEvent, _, cx| {
                        cx.emit(ScreenEvent::OpenBoard(board.clone()));
                    }),
                ),
            )
            .child(
                Button::new(
                    SharedString::from(format!("delegate-{}", project.id)),
                    "Delegate to PM",
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.bind(Some(destination.clone()), cx)
                })),
            )
            .into_any_element()
    }
    /// What a tab shows while there is no portfolio to read.
    fn unavailable(&self) -> EmptyNote {
        EmptyNote::new(if self.loading {
            "Loading PM reports…"
        } else {
            "Portfolio unavailable. Refresh to try again."
        })
    }
    /// Each project's major initiatives, one level above its PM's account:
    /// the outcome and where it stands, never the items or evidence.
    fn render_initiatives(&self, cx: &mut Context<Self>) -> AnyElement {
        let body = screen::tab_body("supervisor-initiatives");
        let Some(overview) = &self.overview else {
            return body.child(self.unavailable()).into_any_element();
        };
        let (tracked, open) = supervisor::with_initiatives(&overview.projects);
        let mut body = body
            .child(title(format!(
                "{open} open initiative{} across {} project{}",
                if open == 1 { "" } else { "s" },
                tracked.len(),
                if tracked.len() == 1 { "" } else { "s" }
            )))
            .child(hint("The outcomes each PM tracks. Tickets and technical detail stay with the project."));
        if tracked.is_empty() {
            body = body.child(EmptyNote::new(
                "No project tracks an initiative yet. Ask me to have a PM set out its project's major initiatives.",
            ));
        }
        for project in tracked {
            let mut group = card()
                .child(title(project.name.clone()))
                .child(hint(supervisor::initiatives_summary(project)));
            for initiative in &project.initiatives {
                group = group.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .py(px(6.))
                        .child(
                            row()
                                .child(div().flex_1().min_w_0().child(dim(initiative.title.clone())))
                                .child(tone_badge(&initiative.status_label, &initiative.tone)),
                        )
                        .when(!initiative.headline.is_empty(), |el| el.child(hint(initiative.headline.clone())))
                        // Without open items the headline is the summary; say it once.
                        .when(!initiative.summary.is_empty() && initiative.summary != initiative.headline, |el| {
                            el.child(hint(initiative.summary.clone()))
                        }),
                );
            }
            body = body.child(group.child(self.project_actions(project, project.conversation_id.as_deref(), cx)));
        }
        body.into_any_element()
    }
    fn render_overview(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut body = screen::tab_body("supervisor-overview");
        let Some(overview) = &self.overview else {
            return body.child(self.unavailable()).into_any_element();
        };
        body = body
            .child(title(format!(
                "{} projects · {} need attention",
                overview.projects.len(),
                overview.attention_count
            )))
            .child(hint(format!(
                "Supervisor read: {} · PM source times are shown separately",
                overview.read_at
            )));
        if overview.projects.is_empty() {
            body = body.child(EmptyNote::new(
                "No projects yet. Create a project from Projects to begin.",
            ));
        }
        if !overview.projects.is_empty() {
            body = body.child(
                div()
                    .flex()
                    .gap(px(12.))
                    .py(px(6.))
                    .child(div().flex_1().child(hint("PROJECT / PM SOURCE")))
                    .child(div().w(px(100.)).child(hint("STAGE")))
                    .child(div().w(px(220.)).child(hint("CONDITION")))
                    .child(div().w(px(60.)).child(hint("ACTIVE"))),
            );
        }
        for project in &overview.projects {
            let id = project.id.clone();
            let selected = self.selected.as_deref() == Some(id.as_str());
            let mut conditions = row();
            for condition in &project.conditions {
                conditions = conditions.child(Pill::new(
                    supervisor::condition_status(condition),
                    supervisor::condition_label(condition).to_owned(),
                ));
            }
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .py(px(10.))
                    .border_b_1()
                    .border_color(autopilot_ui::theme::color(
                        autopilot_ui::theme::theme().base.line,
                    ))
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(title(project.name.clone()))
                                    .child(hint(format!(
                                        "PM source: {} · {} coverage",
                                        project.source_at.as_deref().unwrap_or("No report yet"),
                                        project.coverage
                                    ))),
                            )
                            .child(
                                div()
                                    .w(px(100.))
                                    .child(Pill::new("neutral", project.stage.clone())),
                            )
                            .child(div().w(px(220.)).child(conditions))
                            .child(div().w(px(60.)).child(dim(project.active_work.to_string()))),
                    )
                    .child(
                        row()
                            .child(self.project_actions(
                                project,
                                project.conversation_id.as_deref(),
                                cx,
                            ))
                            .child(
                                Button::new(
                                    SharedString::from(format!("source-{id}")),
                                    if selected {
                                        "Hide sources"
                                    } else {
                                        "Source reports"
                                    },
                                )
                                .on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| {
                                        this.selected =
                                            if this.selected.as_deref() == Some(id.as_str()) {
                                                None
                                            } else {
                                                Some(id.clone())
                                            };
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            );
        }
        if let Some(project) = overview
            .projects
            .iter()
            .find(|p| Some(&p.id) == self.selected.as_ref())
        {
            body = body.child(title(format!(
                "Source reports · {} · Project manager",
                project.name
            )));
            if project.reports.is_empty() {
                body = body.child(EmptyNote::new("This PM has not reported an outcome yet. Missing coverage does not mean healthy."));
            }
            for source in &project.reports {
                let destination = Destination {
                    project_id: project.id.clone(),
                    project_name: project.name.clone(),
                    source_seq: Some(source.seq),
                };
                let text = text_at(&source.report, "text");
                let discuss_project = project.id.clone();
                let discuss = format!(
                    "Discuss the PM report for {} (source {}):\n{}",
                    project.name, source.seq, text
                );
                body = body.child(card()
                    .child(hint(format!("PM source {} · {}", source.seq, text_at(&source.report, "occurredAt"))))
                    .child(dim(text))
                    .child(self.project_actions(project, Some(&source.conversation_id), cx))
                    .child(row()
                        .child(Button::new(SharedString::from(format!("discuss-{}", source.seq)), "Discuss").on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            // Never copy this project's report into an instruction
                            // bound to a different PM, or overwrite an uncertain send.
                            if !this.routing.lock().is_ok_and(|r| r.can_discuss(&discuss_project)) {
                                this.error = Some("The composer is bound to another project or an unconfirmed delivery. Choose Portfolio report before discussing this source.".into());
                                cx.notify();
                                return;
                            }
                            this.set_tab(0, cx);
                            this.chat.update(cx, |chat, cx| chat.append_context(&discuss, window, cx));
                        })))
                        .when(source.unresolved, |el| el.child(Button::new(SharedString::from(format!("reply-{}", source.seq)), "Reply to PM").on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.bind(Some(destination.clone()), cx)))))));
            }
        }
        body.into_any_element()
    }
    fn render_delegations(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut body = screen::tab_body("supervisor-delegations");
        if let Some(overview) = &self.overview {
            if overview.delegations.is_empty() {
                body = body.child(EmptyNote::new("No instructions delegated yet. Choose a project or reply to a PM source report."));
            }
            for delegation in &overview.delegations {
                body = body.child(
                    card()
                        .child(title(delegation.project_name.clone()))
                        .child(Pill::new(
                            delegation.state.clone(),
                            supervisor::delivery_label(&delegation.state).to_owned(),
                        ))
                        .child(dim(delegation.text.clone()))
                        .child(hint(delegation.created_at.clone()))
                        .when_some(delegation.response.clone(), |el, response| {
                            el.child(dim(response))
                        })
                        .when_some(
                            overview
                                .projects
                                .iter()
                                .find(|p| p.id == delegation.project_id),
                            |el, project| {
                                el.child(self.project_actions(
                                    project,
                                    Some(&delegation.conversation_id),
                                    cx,
                                ))
                            },
                        ),
                );
            }
        }
        body.into_any_element()
    }
}
impl Render for SupervisorScreen {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let routing = self.routing.lock().ok();
        let label = routing.as_ref().map(|r| r.label()).unwrap_or_default();
        let uncertain = routing.as_ref().is_some_and(|r| r.uncertain());
        drop(routing);
        let body = match self.tab {
            1 => Some(self.render_overview(cx)),
            2 => Some(self.render_initiatives(cx)),
            3 => Some(self.render_delegations(cx)),
            _ => None,
        };
        div().flex_1().min_h_0().min_w_0().h_full().flex().flex_col()
            .child(screen::header("Head of Product", row().child("Across your projects"),
                vec![Button::new("supervisor-refresh", "Refresh").pending(self.loading).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.refresh(cx))).into_any_element()],
                Some(Tabs::new("supervisor-tabs").items(supervisor::TABS).keyboard_focus(self.tab_focus.to_vec()).selected(self.tab).on_select(cx.listener(|this, ix: &usize, _, cx| this.set_tab(*ix, cx))).into_any_element())))
            .when_some(self.error.clone(), |el, error| el.child(Banner::error(error)))
            .child(div().px(px(20.)).py(px(8.)).child(hint(self.overview.as_ref().map(|o| o.limits.clone()).unwrap_or_else(|| "I summarize reports and route instructions. Project permissions still apply.".into()))))
            .children(body)
            .child(div().px(px(20.)).py(px(6.)).child(row().child(hint(label))
                .child(Button::new("supervisor-portfolio", "Portfolio report").disabled(uncertain).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.bind(None, cx))))))
            .when(uncertain, |el| el.child(hint("Delivery not confirmed: retry the original message before changing its text or destination.")))
            .child(self.chat.clone())
    }
}
