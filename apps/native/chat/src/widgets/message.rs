//! Text entries: the user's prompt, the agent's answer, system lines and
//! reasoning.

use super::images::{attachment_row, mention_chip};
use super::tone_line;
use crate::registry::{kinds, ChatWidget, WidgetCx};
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
        let layout = prompt_layout(entry.text(), &images);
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
            .flex_none()
            .w_full()
            .min_w_0()
            .px(px(12.))
            .py(px(8.))
            .rounded(theme().radius())
            .bg(gpui::rgb(0xff0000))
            .border_1()
            .border_color(color(base.line))
            .flex()
            .flex_col()
            .gap(px(6.))
            .line_height(px(19.))
            .on_children_prepainted(|frames, _, _| {
                eprintln!("[prompt-blocks] {:?}", frames);
            })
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
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(6.))
        .children(label.map(role_label))
        .on_children_prepainted(|frames, _, _| {
            eprintln!("[labelled] {:?}", frames);
        })
}

/// The agent's prose, as Markdown.
pub struct Answer;

impl ChatWidget for Answer {
    fn kind(&self) -> &'static str {
        kinds::ANSWER
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let prose = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .line_height(px(19.))
            .children(markdown::render_message(
                entry.text(),
                &entry.markdown_id(),
                &entry.key,
                ctx.links,
                ctx.selection,
            ));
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
        use autopilot_shared::task_refs::TaskDirectory;
        use autopilot_ui::markdown::LinkHandler;
        use std::cell::RefCell;
        use std::rc::Rc;

        let opened = Rc::new(RefCell::new(Vec::new()));
        let mut tasks = TaskDirectory::default();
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
