//! The Planning screen: a project's PM and breakout conversations, and the
//! selected one as the shared chat over `/api/chat/{planning|breakout}/:id`.
//! Sends, Stop and decisions use the routes the web's `PlanningWorkspace`
//! uses.

mod widgets;

use crate::screen::{self, header, list_column, list_note, ScreenEvent};
use crate::shell::sidebar::{Row, RowGroup};
use autopilot_chat::{
    chat_view, ApiChatSource, ChatBackend, ChatIntent, ChatView, Extras, Outcome, SendRequest,
    WidgetRegistry,
};
use autopilot_shared::api::{ApiClient, ApiResult};
use autopilot_shared::chat::{ChatRef, ChatView as ChatPage, ComposerSpec};
use autopilot_shared::planning::{
    message_body, open_decisions, PlanningConversation, PlanningOverview, PlanningTarget,
};
use autopilot_shared::present::relative_time;
use autopilot_shared::stream::StreamMessage;
use autopilot_ui::markdown::LinkHandler;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Button, DotTone, EmptyNote, Tag};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, Entity, EventEmitter, SharedString,
    Subscription, Window,
};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

pub struct PlanningBackend {
    conversation: PlanningConversation,
}

impl ChatBackend for PlanningBackend {
    fn chat(&self) -> ChatRef {
        ChatRef {
            surface: self.conversation.surface(),
            id: self.conversation.id.clone(),
        }
    }

    fn composer(&self) -> ComposerSpec {
        self.conversation.composer()
    }

    fn working(&self) -> &'static str {
        if self.conversation.is_breakout() {
            "Breakout agent is working…"
        } else {
            "Project manager is working…"
        }
    }

    fn extras(&self, _: &ApiClient, view: &ChatPage) -> ApiResult<Extras> {
        Ok(Extras {
            locked: self.conversation.is_external(),
            open_decisions: open_decisions(&view.entries),
            ..Default::default()
        })
    }

    fn send(&self, client: &ApiClient, request: &SendRequest) -> Outcome {
        let body = message_body(
            &request.text,
            &request.request_key,
            request.harness.as_deref(),
        );
        client
            .planning_message(&self.conversation.id, body)
            .map(|_| None)
            .map_err(|error| error.message())
    }

    fn stop(&self, client: &ApiClient) -> Outcome {
        client
            .planning_stop(&self.conversation.id)
            .map(|_| None)
            .map_err(|error| error.message())
    }

    fn decide(&self, client: &ApiClient, target: &str, decision: &str) -> Outcome {
        let result = match PlanningTarget::parse(target) {
            Some(PlanningTarget::Action {
                conversation_id,
                action_id,
            }) => client.planning_action(&conversation_id, &action_id, decision),
            Some(PlanningTarget::Refinement {
                session_id,
                action_id,
            }) => client.planning_refinement(
                &self.conversation.id,
                &session_id,
                decision,
                action_id.as_deref(),
            ),
            _ => return Err("This item can no longer be decided here.".to_owned()),
        };
        result.map(|_| None).map_err(|error| error.message())
    }

    fn changed(&self, message: &StreamMessage) -> bool {
        match message {
            StreamMessage::Chat { surface, id } => {
                *id == self.conversation.id && matches!(surface.as_str(), "planning" | "breakout")
            }
            StreamMessage::Planning {
                conversation_id, ..
            } => *conversation_id == self.conversation.id,
            _ => false,
        }
    }

    fn local(&self, target: &str, _: &str) -> bool {
        matches!(
            PlanningTarget::parse(target),
            Some(PlanningTarget::Breakout { .. })
        )
    }
}

type Chat = Entity<ChatView<ApiChatSource>>;

pub struct PlanningScreen {
    client: ApiClient,
    links: LinkHandler,
    registry: Rc<WidgetRegistry>,
    hosted: bool,
    /// `(id, name)` of every project, for the picker.
    projects: Vec<(String, String)>,
    project: Option<String>,
    overview: Option<PlanningOverview>,
    loading: bool,
    error: Option<String>,
    /// The conversation last open in each project.
    remembered: BTreeMap<String, String>,
    chat: Option<(PlanningConversation, Chat)>,
    groups: BTreeMap<&'static str, bool>,
    creating: bool,
    _intents: Option<Subscription>,
}

impl EventEmitter<ScreenEvent> for PlanningScreen {}

const PM: &str = "pm";
const BREAKOUTS: &str = "breakouts";

impl PlanningScreen {
    pub fn new(
        client: ApiClient,
        links: LinkHandler,
        hosted: bool,
        remembered: BTreeMap<String, String>,
    ) -> Self {
        Self {
            client,
            links,
            registry: widgets::registry(),
            hosted,
            projects: Vec::new(),
            project: None,
            overview: None,
            loading: false,
            error: None,
            remembered,
            chat: None,
            groups: BTreeMap::new(),
            creating: false,
            _intents: None,
        }
    }

    pub fn remembered(&self) -> &BTreeMap<String, String> {
        &self.remembered
    }

    /// The projects for the picker and the selected project tab (`None` is
    /// All Work, where the web asks for a project).
    pub fn set_projects(
        &mut self,
        projects: Vec<(String, String)>,
        project: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.projects = projects;
        if project != self.project {
            self.project = project;
            self.overview = None;
            self.chat = None;
            self._intents = None;
            self.error = None;
            self.load(cx);
        }
        cx.notify();
    }

    pub fn on_stream(&mut self, message: &StreamMessage, cx: &mut Context<Self>) {
        if let Some((_, chat)) = &self.chat {
            let source = chat.read(cx).source().clone();
            source.update(cx, |source, cx| source.on_stream(message, cx));
        }
        if let StreamMessage::Planning { project_id, .. } = message {
            if Some(project_id) == self.project.as_ref() {
                self.load(cx);
            }
        }
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.loading {
            return;
        }
        self.loading = true;
        let id = project.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.planning(&id),
            move |this, result, cx| {
                this.loading = false;
                if this.project.as_deref() != Some(project.as_str()) {
                    return;
                }
                match result {
                    Ok(overview) => {
                        this.error = None;
                        this.overview = Some(overview);
                        let open = this.chat.as_ref().map(|(c, _)| c.id.clone());
                        let wanted = open
                            .or_else(|| this.remembered.get(&project).cloned())
                            .filter(|id| this.conversation(id).is_some())
                            .or_else(|| this.default_conversation());
                        match wanted {
                            Some(id) => this.select(id, cx),
                            None => {
                                this.chat = None;
                            }
                        }
                    }
                    Err(error) => this.error = Some(error.to_string()),
                }
            },
        );
    }

    fn conversations(&self) -> &[PlanningConversation] {
        self.overview
            .as_ref()
            .map(|o| o.conversations.as_slice())
            .unwrap_or(&[])
    }

    fn conversation(&self, id: &str) -> Option<&PlanningConversation> {
        self.conversations().iter().find(|c| c.id == id)
    }

    /// The newest PM thread, else the newest conversation, as the web picks.
    fn default_conversation(&self) -> Option<String> {
        let list = self.conversations();
        list.iter()
            .find(|c| !c.is_breakout() && !c.is_external())
            .or_else(|| list.first())
            .map(|c| c.id.clone())
    }

    fn select(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(conversation) = self.conversation(&id).cloned() else {
            return;
        };
        if let Some((current, _)) = &mut self.chat {
            if current.id == conversation.id {
                *current = conversation;
                return;
            }
        }
        let backend = Arc::new(PlanningBackend {
            conversation: conversation.clone(),
        });
        let client = self.client.clone();
        let source = cx.new(|cx| ApiChatSource::new(client, backend, cx));
        self._intents = Some(cx.subscribe(&source, |this, _, intent: &ChatIntent, cx| {
            if let Some(PlanningTarget::Breakout { conversation_id }) =
                PlanningTarget::parse(&intent.target)
            {
                this.select(conversation_id, cx);
            }
        }));
        let chat = chat_view(source, self.registry.clone(), self.links.clone(), cx);
        if let Some(project) = &self.project {
            self.remembered.insert(project.clone(), id);
        }
        self.chat = Some((conversation, chat));
        cx.emit(ScreenEvent::Changed);
        cx.notify();
    }

    fn create(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.creating {
            return;
        }
        self.creating = true;
        self.error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.planning_create(&project, "Project manager"),
            |this, result, cx| {
                this.creating = false;
                match result {
                    Ok(conversation) => {
                        let id = conversation.id.clone();
                        if let Some(overview) = this.overview.as_mut() {
                            overview.conversations.insert(0, conversation);
                        }
                        this.select(id, cx);
                    }
                    Err(error) => this.error = Some(error.message()),
                }
            },
        );
    }

    fn render_list(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let selected = self.chat.as_ref().map(|(c, _)| c.id.clone());
        let mut out = Vec::new();
        for (ix, (key, label, breakout)) in
            [(PM, "Conversations", false), (BREAKOUTS, "Breakouts", true)]
                .into_iter()
                .enumerate()
        {
            let items: Vec<&PlanningConversation> = self
                .conversations()
                .iter()
                .filter(|c| c.is_breakout() == breakout)
                .collect();
            let ids: Vec<String> = items.iter().map(|c| c.id.clone()).collect();
            let rows: Vec<Row> = items.iter().map(|c| self.row(c)).collect();
            let open = self.groups.get(key).copied().unwrap_or(true);
            let selected_ix = selected
                .as_ref()
                .and_then(|id| ids.iter().position(|row| row == id));
            let (toggle, pick) = (cx.entity().downgrade(), cx.entity().downgrade());
            out.push(
                RowGroup {
                    key: format!("planning-{key}").into(),
                    label: label.into(),
                    rows: Rc::new(rows),
                    open,
                    first: ix == 0,
                    attention: false,
                    selected: selected_ix,
                    empty: if breakout {
                        "No breakouts yet."
                    } else {
                        "Your first message starts a conversation."
                    }
                    .into(),
                }
                .render(
                    move |open, _, cx| {
                        let _ = toggle.update(cx, |this, cx| {
                            this.groups.insert(key, open);
                            cx.notify();
                        });
                    },
                    move |row, _, cx| {
                        if let Some(id) = ids.get(row).cloned() {
                            let _ = pick.update(cx, |this, cx| this.select(id, cx));
                        }
                    },
                ),
            );
        }
        out
    }

    fn row(&self, conversation: &PlanningConversation) -> Row {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let kind = match conversation.kind.as_str() {
            "breakout" => {
                let returned = self
                    .overview
                    .iter()
                    .flat_map(|o| &o.breakouts)
                    .any(|b| b.conversation_id == conversation.id && b.status == "returned");
                if returned {
                    "Returned to PM"
                } else {
                    "Breakout"
                }
            }
            "mcp" => "External agents",
            _ => "Project manager",
        };
        Row {
            title: conversation.title.clone().into(),
            sub: format!("{kind} · {}", relative_time(&conversation.updated_at, now)).into(),
            dot: Some(if conversation.is_breakout() {
                DotTone::Accent
            } else {
                DotTone::Idle
            }),
        }
    }

    fn render_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(16.))
                    .text_color(color(base.text))
                    .child("Plan with your project manager"),
            )
            .child(div().text_color(color(base.dim)).child(
                "Choose a project to discuss priorities, organize tasks, and coordinate workers.",
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .gap(px(6.))
                    .children(self.projects.iter().map(|(id, name)| {
                        let id = id.clone();
                        Button::new(
                            SharedString::from(format!("pick-{id}")),
                            format!("{name} ›"),
                        )
                        .on_click(cx.listener(
                            move |_, _: &ClickEvent, _, cx| {
                                cx.emit(ScreenEvent::PickProject(id.clone()))
                            },
                        ))
                    })),
            )
            .into_any_element()
    }

    fn render_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some((conversation, chat)) = &self.chat else {
            let text = if self.loading || self.overview.is_none() {
                "Loading conversations…".to_owned()
            } else {
                "No PM conversation in this project yet.".to_owned()
            };
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .child(EmptyNote::new(text))
                .when(self.overview.is_some(), |el| {
                    el.child(
                        Button::new("planning-new", "Start a PM conversation")
                            .primary()
                            .pending(self.creating)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.create(cx))),
                    )
                })
                .into_any_element();
        };
        let project_name = self
            .projects
            .iter()
            .find(|(id, _)| Some(id) == self.project.as_ref())
            .map(|(_, name)| name.clone())
            .unwrap_or_default();
        let breakout = self
            .overview
            .iter()
            .flat_map(|o| &o.breakouts)
            .find(|b| b.conversation_id == conversation.id)
            .cloned();
        let kind = match conversation.kind.as_str() {
            "breakout" => "Breakout",
            "mcp" => "External agents",
            _ => "Project manager",
        };
        let autonomy = self
            .overview
            .as_ref()
            .map(|o| o.autonomy_label())
            .unwrap_or("Project settings");
        let mut actions = Vec::new();
        if let Some(parent) = breakout.as_ref().map(|b| b.parent_conversation_id.clone()) {
            actions.push(
                Button::new("planning-back", "← PM thread")
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.select(parent.clone(), cx)
                    }))
                    .into_any_element(),
            );
        }
        actions.push(screen::open_in_web(self.hosted, cx));
        let below = breakout.as_ref().map(|b| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .text_size(text::control())
                .text_color(color(theme().base.dim))
                .child(format!("Problem: {}", b.problem))
                .when(b.status == "returned", |el| {
                    el.child(
                        div()
                            .text_color(color(theme().base.green))
                            .child("Findings returned to the PM thread"),
                    )
                })
                .into_any_element()
        });
        let sub = div()
            .child(Tag::new(kind))
            .child(project_name)
            .when(!conversation.is_breakout(), |el| el.child(autonomy))
            .when_some(breakout.as_ref(), |el, b| {
                el.child(format!(
                    "Linked from {}",
                    if b.parent_conversation_title.is_empty() {
                        "the PM thread"
                    } else {
                        &b.parent_conversation_title
                    }
                ))
            });
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(header(conversation.title.clone(), sub, actions, below))
            .child(chat.clone())
            .into_any_element()
    }
}

impl Render for PlanningScreen {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = if self.project.is_none() {
            self.render_picker(cx)
        } else {
            let mut list = vec![list_note(match &self.error {
                Some(error) => format!("Could not load conversations: {error}"),
                None => "PM and breakout conversations".to_owned(),
            })];
            list.extend(self.render_list(cx));
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(list_column(list))
                .child(self.render_detail(cx))
                .into_any_element()
        };
        div().flex_1().min_h_0().min_w_0().flex().child(body)
    }
}
