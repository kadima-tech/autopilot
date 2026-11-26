//! Text entries: the user's prompt, the agent's answer, system lines and
//! reasoning.

use super::images::{attachment_row, mention_chip};
use super::tone_line;
use crate::registry::{kinds, ChatWidget, WidgetCx};
use autopilot_shared::chat::a2ui::{self, Piece};
use autopilot_shared::chat::{latest_thinking_line, ChatEntry};
use autopilot_shared::images::{attachment_refs, prompt_layout, Inline, PromptBlock};
use autopilot_shared::present::Tone;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{markdown, role_label};
use gpui::{div, prelude::*, px, AnyElement, App, Window};

/// The user's message (or the opening objective) in a panel, as Markdown,
/// with its images: mentioned ones inline as chips, the rest as thumbnails.
pub struct Prompt;

impl ChatWidget for Prompt {
    fn kind(&self) -> &'static str {
        kinds::PROMPT
    }

    fn render(
        &self,
        entry: &ChatEntry,
        ctx: &WidgetCx,
        _: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let base = theme().base;
        let images = attachment_refs(&entry.attachments);
        // An A2UI reply reads as what the user did, not as protocol JSON.
        let shown = a2ui::transport::visible_user_text(entry.text());
        let layout = prompt_layout(shown.as_deref().unwrap_or(entry.text()), &images);
        let id = entry.markdown_id();
        let mut blocks: Vec<AnyElement> = Vec::new();
        for (block_ix, block) in layout.blocks.iter().enumerate() {
            match block {
                PromptBlock::Markdown(text) => blocks.extend(markdown::render_message(
                    text,
                    &format!("{id}-{block_ix}"),
                    &entry.key,
                    ctx.links,
                    ctx.selection,
                )),
                PromptBlock::Inline(parts) => {
                    let mut row = Vec::new();
                    for (part_ix, part) in parts.iter().enumerate() {
                        let part_id = format!("{id}-{block_ix}-{part_ix}");
                        match part {
                            Inline::Text(text) => row.extend(markdown::render_message(
                                text,
                                &part_id,
                                &entry.key,
                                ctx.links,
                                ctx.selection,
                            )),
                            Inline::Mention { name, image } => {
                                row.push(mention_chip(&part_id, name, *image, &images, ctx, cx))
                            }
                        }
                    }
                    blocks.push(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_x(px(4.))
                            .gap_y(px(2.))
                            .children(row)
                            .into_any_element(),
                    );
                }
            }
        }
        let row = attachment_row(&entry.key, &images, &layout.rest, ctx, cx);
        // A message that waited behind a running turn says so, steer and
        // queue in different words, with when it was sent and delivered.
        let delivery = entry.delivery.as_ref().map(|delivery| {
            div()
                .text_size(text::small())
                .text_color(color(base.faint))
                .child(delivery.line(&entry.created_at))
        });
        let panel = div()
            .w_full()
            .min_w_0()
            .px(px(12.))
            .py(px(8.))
            .rounded(theme().radius())
            .bg(color(base.panel_2))
            .border_1()
            .border_color(color(base.line))
            .flex()
            .flex_col()
            .gap(px(6.))
            .line_height(px(19.))
            .children(blocks)
            .children(row)
            .children(delivery);
        labelled(entry, ctx).child(panel).into_any_element()
    }
}

/// The column a message sits in, under its speaker label when it has one.
fn labelled(entry: &ChatEntry, ctx: &WidgetCx) -> gpui::Div {
    let label = ctx.labels.label(entry).filter(|_| !ctx.nested);
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        // Start-aligned, with the panel's `w_full` keeping it the full width.
        // This is the horizontal axis only; the transcript row clips what
        // the panel paints to the row (see `timeline::row`).
        .items_start()
        .gap(px(6.))
        .children(label.map(role_label))
}

/// The agent's prose, as Markdown.
pub struct Answer;

impl ChatWidget for Answer {
    fn kind(&self) -> &'static str {
        kinds::ANSWER
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, cx: &mut App) -> AnyElement {
        // An answer without an A2UI block is one Markdown piece, rendered
        // exactly as before; a surface its message created is drawn where the
        // block was, between the prose.
        let pieces = a2ui::layout(entry.text());
        let id = entry.markdown_id();
        let mut parts: Vec<AnyElement> = Vec::new();
        for (ix, piece) in pieces.iter().enumerate() {
            let markdown_id = if ix == 0 { id.clone() } else { format!("{id}-{ix}") };
            match piece {
                Piece::Markdown(text) => parts.extend(markdown::render_message(
                    text,
                    &markdown_id,
                    &entry.key,
                    ctx.links,
                    ctx.selection,
                )),
                // A block this renderer could not read stays visible as code.
                Piece::Unrendered(body) => parts.extend(markdown::render_message(
                    &format!("```json\n{body}```\n"),
                    &markdown_id,
                    &entry.key,
                    ctx.links,
                    ctx.selection,
                )),
                Piece::Surface(surface) => parts.push(
                    ctx.actions
                        .a2ui
                        .view(surface, &ctx.actions.reply, ctx.links, cx)
                        .into_any_element(),
                ),
            }
        }
        let prose = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .line_height(px(19.))
            .children(parts);
        labelled(entry, ctx).child(prose).into_any_element()
    }
}

/// A system line: lifecycle events, routing, merges.
pub struct Line;

impl Line {
    fn tone(event_type: Option<&str>) -> Tone {
        match event_type {
            Some("workstream.integrated") => Tone::Green,
            Some("run.queued" | "run.leased" | "attention.resolved" | "workstream.archived") => {
                Tone::Faint
            }
            _ => Tone::Normal,
        }
    }
}

impl ChatWidget for Line {
    fn kind(&self) -> &'static str {
        kinds::LINE
    }

    fn render(&self, entry: &ChatEntry, _: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        tone_line(Self::tone(entry.event_type.as_deref()))
            // One row of text is one shrinking column, like every other body:
            // a long system sentence wraps instead of painting past the edge.
            .child(div().flex_1().min_w_0().child(entry.text().to_owned()))
            .into_any_element()
    }
}

/// Reasoning: its latest line, or the whole chain clamped when expanded.
pub struct Thinking;

impl ChatWidget for Thinking {
    fn kind(&self) -> &'static str {
        kinds::THINKING
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let text = if ctx.nested {
            entry.text().trim().to_owned()
        } else {
            latest_thinking_line(entry.text())
        };
        autopilot_ui::clamped(&text, 4)
            .flex_1()
            .min_w_0()
            .text_size(text::control())
            .italic()
            .text_color(color(theme().base.dim))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{ChatActions, ChatWidget, WidgetCx, WidgetRegistry};
    use crate::widgets::Fallback;
    use crate::write::WriteState;
    use autopilot_shared::chat::{ChatEntryKind, ChatRole, RoleLabels};
    use gpui::{px, Bounds, Pixels, TestAppContext};
    use std::cell::RefCell;
    use std::collections::{HashMap, HashSet};
    use std::rc::Rc;

    struct Probe {
        bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    }

    impl Render for Probe {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let registry = WidgetRegistry::new(Fallback);
            let links = autopilot_ui::markdown::LinkHandler::new(|_, _| {});
            let write = WriteState::default();
            let open_decisions = HashSet::new();
            let expanded = HashSet::new();
            let actions = ChatActions {
                decide: Rc::new(|_, _, _, _| {}),
                toggle: Rc::new(|_, _, _| {}),
                answer: Rc::new(|_, _, _| {}),
                open_images: Rc::new(|_, _, _, _| {}),
                begin_config: Rc::new(|_, _, _| {}),
                reply: Rc::new(|_, _, _| {}),
                a2ui: Default::default(),
                chat: None,
            };
            let clocks = HashMap::new();
            let labels = RoleLabels::default();
            let ctx = WidgetCx {
                registry: &registry,
                links: &links,
                write: &write,
                open_decisions: &open_decisions,
                expanded: &expanded,
                actions: &actions,
                nested: false,
                pinned: false,
                clocks: &clocks,
                labels: &labels,
                selection: None,
            };
            // A fenced block with one long, space-separated line. The line must
            // wrap inside the prose column instead of running off the transcript.
            let body = format!("# Discovery\n\n```\n{}\n```\n\nTail.", "word ".repeat(300));
            let entry = ChatEntry {
                role: ChatRole::Agent,
                kind: ChatEntryKind::Text,
                text: Some(body),
                ..Default::default()
            };
            let bounds = self.bounds.clone();
            div()
                .w(px(360.))
                .flex()
                .flex_col()
                .child(Answer.render(&entry, &ctx, window, cx))
                .on_children_prepainted(move |frames, _, _| {
                    *bounds.borrow_mut() = frames.first().copied();
                })
        }
    }

    struct LineProbe {
        bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    }

    impl Render for LineProbe {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let entry = ChatEntry {
                role: ChatRole::System,
                kind: ChatEntryKind::Text,
                event_type: Some("routing.decided".into()),
                text: Some(
                    "Routed to scripted / scripted/deterministic — the scripted adapter is \
                     deterministic and does not use a model"
                        .to_owned(),
                ),
                ..Default::default()
            };
            let bounds = self.bounds.clone();
            let registry = WidgetRegistry::new(Fallback);
            let links = autopilot_ui::markdown::LinkHandler::new(|_, _| {});
            let write = WriteState::default();
            let open_decisions = HashSet::new();
            let expanded = HashSet::new();
            let actions = ChatActions {
                decide: Rc::new(|_, _, _, _| {}),
                toggle: Rc::new(|_, _, _| {}),
                answer: Rc::new(|_, _, _| {}),
                open_images: Rc::new(|_, _, _, _| {}),
                begin_config: Rc::new(|_, _, _| {}),
                reply: Rc::new(|_, _, _| {}),
                a2ui: Default::default(),
                chat: None,
            };
            let clocks = HashMap::new();
            let labels = RoleLabels::default();
            let ctx = WidgetCx {
                registry: &registry,
                links: &links,
                write: &write,
                open_decisions: &open_decisions,
                expanded: &expanded,
                actions: &actions,
                nested: false,
                pinned: false,
                clocks: &clocks,
                labels: &labels,
                selection: None,
            };
            div()
                .w(px(360.))
                .child(Line.render(&entry, &ctx, window, cx))
                .on_children_prepainted(move |frames, _, _| {
                    *bounds.borrow_mut() = frames.first().copied();
                })
        }
    }

    #[gpui::test]
    fn a_long_system_line_wraps_inside_the_transcript_column(cx: &mut TestAppContext) {
        cx.update(autopilot_ui::init);
        let bounds = Rc::new(RefCell::new(None));
        let (_, cx) = cx.add_window_view(|_, _| LineProbe {
            bounds: bounds.clone(),
        });
        cx.run_until_parked();
        let bounds = bounds.borrow().expect("the system line was laid out");
        assert!(
            bounds.size.width <= px(360.),
            "the system line grew past its column: {} wide",
            bounds.size.width
        );
        assert!(
            bounds.size.height > px(20.),
            "the system line did not wrap: {} high",
            bounds.size.height
        );
    }

    #[gpui::test]
    fn link_callbacks_receive_only_real_targets(cx: &mut TestAppContext) {
        use autopilot_shared::design::ProjectTask;
        use autopilot_shared::refs::RefDirectory;
        use autopilot_ui::markdown::LinkHandler;
        use std::cell::RefCell;
        use std::rc::Rc;

        let opened = Rc::new(RefCell::new(Vec::new()));
        let mut tasks = RefDirectory::default();
        tasks.set(&[ProjectTask {
            id: "ptask_known".into(),
            title: "Ship it".into(),
            ..Default::default()
        }]);
        let seen = opened.clone();
        let task_seen = opened.clone();
        let board_seen = opened.clone();
        let workstream_seen = opened.clone();
        let links = LinkHandler::new(move |url, _| seen.borrow_mut().push(format!("url:{url}")))
            .with_tasks(Rc::new(RefCell::new(tasks)), move |id, _| {
                task_seen.borrow_mut().push(format!("task:{id}"));
            })
            .with_destinations(
                move |_| board_seen.borrow_mut().push("board".to_owned()),
                move |id, _| workstream_seen.borrow_mut().push(format!("ws:{id}")),
            );
        cx.update(|cx| {
            links.open_url("file:///etc/passwd", cx);
            links.open_url("https://example.com/pull/4", cx);
            links.open_task("ptask_missing", cx);
            links.open_task("ptask_known", cx);
            links.open_board(cx);
            links.open_workstream("ws_1", cx);
        });
        assert_eq!(
            opened.borrow().as_slice(),
            [
                "url:https://example.com/pull/4",
                "task:ptask_known",
                "board",
                "ws:ws_1",
            ]
        );
    }

    /// The bug this guards: ids an agent writes (in code spans, bold and
    /// lists, of every kind) must resolve like ids the user sends. Laying out
    /// the answer queues the ids it cannot name and wakes the host once; the
    /// answer to that lookup names them.
    #[gpui::test]
    fn an_agent_answer_looks_up_the_ids_it_mentions(cx: &mut TestAppContext) {
        use autopilot_shared::refs::{RefDirectory, Reference};
        use autopilot_ui::markdown::LinkHandler;

        struct AnswerProbe {
            links: LinkHandler,
        }

        impl Render for AnswerProbe {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let mut fixture = Fixture::new();
                fixture.links = self.links.clone();
                let entry = ChatEntry {
                    key: "a1".into(),
                    role: ChatRole::Agent,
                    kind: ChatEntryKind::Text,
                    text: Some(
                        concat!(
                            "Delegated `ptask_e6b7833df3` as **ws_40d8bfa532**.\n\n",
                            "- run `run_00000000b2`\n- proposal paction_0a1b2c3d4e\n",
                            "- note `pnote_3580a4c83a`\n",
                        )
                        .into(),
                    ),
                    ..Default::default()
                };
                div().w(px(600.)).child(Answer.render(&entry, &fixture.ctx(), window, cx))
            }
        }

        cx.update(autopilot_ui::init);
        let directory = Rc::new(RefCell::new(RefDirectory::default()));
        directory.borrow_mut().set(&[autopilot_shared::design::ProjectTask {
            id: "ptask_e6b7833df3".into(),
            title: "Ids in chat show as names".into(),
            ..Default::default()
        }]);
        let wakes = Rc::new(RefCell::new(0));
        let woke = wakes.clone();
        let links = LinkHandler::new(|_, _| {})
            .with_tasks(directory.clone(), |_, _| {})
            .with_references(move || *woke.borrow_mut() += 1, |_, _| {});
        let (_, cx) = cx.add_window_view(|_, _| AnswerProbe { links });
        cx.run_until_parked();

        assert_eq!(*wakes.borrow(), 1, "one wake for the whole message");
        let asked = directory.borrow_mut().take_wanted();
        assert_eq!(
            asked,
            ["ws_40d8bfa532", "run_00000000b2", "paction_0a1b2c3d4e", "pnote_3580a4c83a"]
        );
        assert_eq!(directory.borrow().label("ws_40d8bfa532"), "loading workstream…");
        directory.borrow_mut().answer(
            &asked,
            vec![Reference {
                id: "ws_40d8bfa532".into(),
                kind: "workstream".into(),
                title: "Readable ids".into(),
                ..Default::default()
            }],
        );
        assert_eq!(directory.borrow().label("ws_40d8bfa532"), "Readable ids");
        assert_eq!(directory.borrow().label("pnote_3580a4c83a"), "unavailable note");
        assert_eq!(
            directory.borrow().label("ptask_e6b7833df3"),
            "Ids in chat show as names"
        );
    }

    /// One render context for the message tests: the built-in registry, no
    /// links, no writes and the default role labels.
    struct Fixture {
        registry: WidgetRegistry,
        links: autopilot_ui::markdown::LinkHandler,
        write: WriteState,
        open_decisions: HashSet<String>,
        expanded: HashSet<String>,
        actions: ChatActions,
        clocks: HashMap<String, gpui::Entity<crate::clock::ActivityClock>>,
        labels: RoleLabels,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                registry: WidgetRegistry::new(Fallback),
                links: autopilot_ui::markdown::LinkHandler::new(|_, _| {}),
                write: WriteState::default(),
                open_decisions: HashSet::new(),
                expanded: HashSet::new(),
                actions: ChatActions {
                    decide: Rc::new(|_, _, _, _| {}),
                    toggle: Rc::new(|_, _, _| {}),
                    answer: Rc::new(|_, _, _| {}),
                    open_images: Rc::new(|_, _, _, _| {}),
                    begin_config: Rc::new(|_, _, _| {}),
                    reply: Rc::new(|_, _, _| {}),
                    a2ui: Default::default(),
                    chat: None,
                },
                clocks: HashMap::new(),
                labels: RoleLabels::default(),
            }
        }

        fn ctx(&self) -> WidgetCx<'_> {
            WidgetCx {
                registry: &self.registry,
                links: &self.links,
                write: &self.write,
                open_decisions: &self.open_decisions,
                expanded: &self.expanded,
                actions: &self.actions,
                nested: false,
                pinned: false,
                clocks: &self.clocks,
                labels: &self.labels,
                selection: None,
            }
        }
    }

    /// The message column start-aligns the panel. That keeps the panel's
    /// width its own; keeping its gray inside its row is the transcript row's
    /// job (`timeline::tests`).
    #[test]
    fn a_message_column_start_aligns_its_panel() {
        let fixture = Fixture::new();
        let entry = ChatEntry {
            key: "u1".into(),
            role: ChatRole::User,
            kind: ChatEntryKind::Text,
            text: Some("A long request.\n\n```\ncode\n```".into()),
            ..Default::default()
        };
        let mut column = labelled(&entry, &fixture.ctx());
        assert_eq!(
            column.style().align_items,
            Some(gpui::AlignItems::FlexStart),
            "a message column must not stretch its panel"
        );
    }

    /// A user message followed by agent Markdown and fenced code: the prompt
    /// panel stays inside its message and the answer starts below it.
    #[gpui::test]
    fn a_prompt_panel_stays_on_its_own_message(cx: &mut TestAppContext) {
        struct PanelProbe {
            fixture: Fixture,
            frames: Rc<RefCell<Vec<Bounds<Pixels>>>>,
        }

        impl Render for PanelProbe {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let ctx = self.fixture.ctx();
                let prompt = ChatEntry {
                    key: "u1".into(),
                    role: ChatRole::User,
                    kind: ChatEntryKind::Text,
                    text: Some(
                        concat!(
                            "Make ongoing work clear.\n\n",
                            "### Original objective\n\n",
                            "Deliver [the pull request](https://example.com/pr/436) from the ",
                            "transcript: every reference works and Markdown stays inside its own ",
                            "message.\n\n",
                            "### What the agent reported\n\n",
                            "- The previous run left the branch `agent/gh-436` targeting main.\n",
                            "- The fenced code in this request belongs to the user.\n\n",
                            "```\ncode that belongs to the user\n```",
                        )
                        .into(),
                    ),
                    ..Default::default()
                };
                let answer = ChatEntry {
                    key: "a1".into(),
                    role: ChatRole::Agent,
                    kind: ChatEntryKind::Text,
                    text: Some(
                        concat!(
                            "I'll start with discovery: reading the guide and the chat code.\n\n",
                            "### Findings\n\n",
                            "1. The transcript is one row per entry.\n",
                            "2. Each message owns its background.\n\n",
                            "```rust\nfn main() {\n",
                            "    println!(\"the code stays in the answer\");\n}\n```\n\n",
                            "Next I'll write the regression test.",
                        )
                        .into(),
                    ),
                    ..Default::default()
                };
                let frames = self.frames.clone();
                div()
                    .w(px(800.))
                    .flex()
                    .flex_col()
                    .child(Prompt.render(&prompt, &ctx, window, cx))
                    .child(Answer.render(&answer, &ctx, window, cx))
                    .on_children_prepainted(move |bounds, _, _| {
                        *frames.borrow_mut() = bounds.to_vec();
                    })
            }
        }

        cx.update(autopilot_ui::init);
        let frames = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view(|_, _| PanelProbe {
            fixture: Fixture::new(),
            frames: frames.clone(),
        });
        cx.run_until_parked();
        let frames = frames.borrow();
        let [prompt, answer] = frames.as_slice() else {
            panic!("expected the prompt and the answer, got {frames:?}");
        };
        assert!(
            prompt.size.height < px(400.),
            "the prompt panel took more than its message: {} high",
            prompt.size.height
        );
        assert!(
            answer.origin.y >= prompt.origin.y + prompt.size.height,
            "the answer starts inside the prompt panel: prompt ends at {}, answer starts at {}",
            prompt.origin.y + prompt.size.height,
            answer.origin.y
        );
    }

    /// A code block in an agent message is part of the transcript column: a
    /// long line wraps inside it, so the block grows in height instead of
    /// painting past the right edge.
    #[gpui::test]
    fn a_long_code_line_wraps_inside_the_message(cx: &mut TestAppContext) {
        cx.update(autopilot_ui::init);
        let bounds = Rc::new(RefCell::new(None));
        let (_, cx) = cx.add_window_view(|_, _| Probe {
            bounds: bounds.clone(),
        });
        cx.run_until_parked();
        let bounds = bounds.borrow().expect("the answer was laid out");
        assert!(
            bounds.size.width <= px(360.),
            "the message grew past its column: {} wide",
            bounds.size.width
        );
        assert!(
            bounds.size.height > px(120.),
            "the long code line did not wrap: the message is {} high",
            bounds.size.height
        );
    }
}
