//! What opens over the canvas: a room full screen, a room's flow played
//! frame by frame, two versions compared (and the earlier one restored),
//! and the agent's pending change against the canvas.

use super::model::{advance, Canvas, Frame, Representation, NO_LINK};
use super::sheet::{self, Mode, Pick, SheetArt, SheetSpec};
use super::{CanvasScreen, Overlay};
use autopilot_ui::theme::{color, text, theme, MONO_FONT};
use autopilot_ui::{Banner, Button, Dialog, Select};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, Div, FontWeight, SharedString, Window,
};
use std::rc::Rc;

const FOCUS_W: f32 = 320.;
const FOCUS_H: f32 = 240.;
const PLAY_W: f32 = 640.;
const PLAY_H: f32 = 480.;

fn muted(body: impl Into<SharedString>) -> Div {
    div()
        .text_size(text::control())
        .text_color(color(theme().base.dim))
        .child(body.into())
}

impl CanvasScreen {
    pub(super) fn render_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let overlay = self.overlay.clone()?;
        let close = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.overlay = None;
            cx.notify();
        });
        Some(match overlay {
            Overlay::Focus(room) => self.render_focus(&room, close, window, cx),
            Overlay::Play {
                room,
                frame,
                dead_end,
            } => self.render_play(&room, &frame, dead_end, close, window, cx),
            Overlay::History { before, after } => {
                self.render_history(before, after, close, window, cx)
            }
            Overlay::Compare => self.render_compare(close, window, cx),
        })
    }

    /// A sheet at a fixed size, for the overlays.
    #[allow(clippy::too_many_arguments)]
    fn sheet_at(
        &self,
        canvas: &Canvas,
        frame: &Frame,
        (width, height): (f32, f32),
        mode: Mode,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = frame.id.clone();
        let entity = cx.entity();
        // Playing, an action or an element a pointer acts on (a button, a
        // link, or anything inside one) follows the frame's link.
        let acts: Vec<String> = frame
            .design
            .as_ref()
            .map(|design| {
                design
                    .root
                    .outline()
                    .into_iter()
                    .filter(|(_, node)| {
                        design
                            .root
                            .path(&node.id)
                            .is_some_and(|path| path.iter().any(|n| n.is_interactive()))
                    })
                    .map(|(_, node)| node.id.clone())
                    .collect()
            })
            .unwrap_or_default();
        let on_element: sheet::OnElement = match mode {
            Mode::Play => Rc::new(move |pick, _, cx| {
                let follows = match &pick {
                    Pick::Layer(layer) => *layer == super::model::Layer::Action,
                    Pick::Node(node) => acts.contains(node),
                };
                if follows {
                    let id = id.clone();
                    entity.update(cx, |this, cx| this.advance(&id, cx));
                }
            }),
            _ => Rc::new(move |_, _, cx| {
                let id = id.clone();
                entity.update(cx, |this, cx| this.locate(id, cx));
            }),
        };
        self.sheet_with(canvas, frame, (width, height), mode, key, Some(on_element), window)
    }

    /// A frame's sheet at a size, drawn read-only unless `on_element` acts on a click.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn sheet_with(
        &self,
        canvas: &Canvas,
        frame: &Frame,
        (width, height): (f32, f32),
        mode: Mode,
        key: &str,
        on_element: Option<sheet::OnElement>,
        window: &mut Window,
    ) -> Div {
        let alternative = canvas
            .room(&frame.room)
            .is_some_and(|room| !room.is_app() && room.stamp != "A");
        let laid = self.laid_out(frame, window);
        sheet::render(
            SheetSpec {
                frame,
                repr: self.repr,
                alternative,
                scale: width / super::model::FRAME_W as f32,
                width,
                height,
                mode,
                picked: None,
                picture: self.images.get(&frame.image),
                art: laid.as_ref().map(|laid| SheetArt {
                    laid,
                    tokens: &self.tokens,
                    images: &self.images,
                    selected: None,
                }),
                key,
            },
            on_element,
        )
    }

    fn render_focus(
        &mut self,
        room_id: &str,
        close: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(canvas) = self.canvas().cloned() else {
            return div().into_any_element();
        };
        let Some(room) = canvas.room(room_id).cloned() else {
            return div().into_any_element();
        };
        let frames: Vec<Frame> = canvas.members(&room.id).cloned().collect();
        let repr = match self.repr {
            Representation::Design => "Design",
            Representation::Wireframe => "Wireframe",
        };
        let mut grid = div().flex().flex_wrap().gap(px(14.)).p(px(6.));
        for frame in &frames {
            let id = frame.id.clone();
            grid = grid.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        Button::new(
                            SharedString::from(format!("canvas-locate-{}", frame.id)),
                            frame.name.clone(),
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| this.locate(id.clone(), cx),
                        )),
                    )
                    .child(self.sheet_at(
                        &canvas,
                        frame,
                        (FOCUS_W, FOCUS_H),
                        Mode::Focus,
                        &format!("focus-{}", frame.id),
                        window,
                        cx,
                    )),
            );
        }
        let play_room = room.id.clone();
        let current_room = room.id.clone();
        let merge_room = room.id.clone();
        let actions = div()
            .flex()
            .gap(px(6.))
            .child(
                Button::new("canvas-play-room", "▶ Play this proposal")
                    .primary()
                    .disabled(frames.is_empty())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.play(Some(play_room.clone()), cx))),
            )
            .when(!room.is_app() && !room.current, |el| {
                el.child(
                    Button::new("canvas-make-current", "Make current")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.make_current(current_room.clone(), cx))),
                )
            })
            .when(!room.is_app() && !room.merged && !frames.is_empty(), |el| {
                el.child(
                    Button::new("canvas-merge", "Add to the app")
                        .tooltip_text("Copy this direction's frames into the app room, so the canvas keeps the whole app.")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.merge_room(merge_room.clone(), cx))),
                )
            });
        Dialog::new(
            "canvas-focus",
            format!("{} · {} · Full screen", room.stamp, room.title),
        )
        .wide()
        .on_close(close)
        .child(muted(format!(
            "{repr} · Select a frame to return to its position on the canvas."
        )))
        .when(!room.brief.is_empty(), |el| {
            el.child(muted(room.brief.clone()))
        })
        .child(grid)
        .footer(actions)
        .into_any_element()
    }

    /// Start playing a room's flow: the given room, else the selection's,
    /// else the first room with frames.
    pub(super) fn play(&mut self, room: Option<String>, cx: &mut Context<Self>) {
        let Some(canvas) = self.canvas() else {
            return;
        };
        let room = room
            .or_else(|| self.selected_frame().map(|frame| frame.room.clone()))
            .or_else(|| {
                canvas
                    .rooms
                    .iter()
                    .find(|room| canvas.members(&room.id).next().is_some())
                    .map(|room| room.id.clone())
            });
        let Some(room) = room else {
            self.error = Some("Add a frame to play the flow.".to_owned());
            cx.notify();
            return;
        };
        if let Some(frame) = canvas.entry(&room).map(|frame| frame.id.clone()) {
            self.overlay = Some(Overlay::Play {
                room,
                frame,
                dead_end: false,
            });
        }
        cx.notify();
    }

    fn advance(&mut self, frame: &str, cx: &mut Context<Self>) {
        let Some(Overlay::Play { room, .. }) = self.overlay.clone() else {
            return;
        };
        let next = self
            .canvas()
            .and_then(|canvas| advance(canvas, frame))
            .map(|frame| frame.id.clone());
        self.overlay = Some(match next {
            Some(next) => Overlay::Play {
                room,
                frame: next,
                dead_end: false,
            },
            None => Overlay::Play {
                room,
                frame: frame.to_owned(),
                dead_end: true,
            },
        });
        cx.notify();
    }

    fn render_play(
        &mut self,
        room_id: &str,
        frame_id: &str,
        dead_end: bool,
        close: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(canvas) = self.canvas().cloned() else {
            return div().into_any_element();
        };
        let (Some(room), Some(frame)) = (canvas.room(room_id), canvas.frame(frame_id)) else {
            return div().into_any_element();
        };
        let title = format!("{} · {} · {}", room.stamp, room.title, frame.name);
        // An HTML or image screen has no drawn action inside it, so Play
        // carries the action itself. A written screen's action, and a
        // design's buttons and links, are in the screen, where they are
        // clickable.
        let clickable = frame.kind == "screen"
            || frame.design.as_ref().is_some_and(|design| {
                design
                    .root
                    .outline()
                    .iter()
                    .any(|(_, node)| node.is_interactive())
            });
        let action = (!frame.action.is_empty() && !clickable).then(|| {
            let id = frame.id.clone();
            Button::new("canvas-play-action", format!("{} →", frame.action))
                .primary()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.advance(&id, cx)))
        });
        let hint = if clickable && frame.kind == "design" {
            "Click a button or link to follow the screen's link. Escape returns to the canvas."
        } else if clickable && !frame.action.is_empty() {
            "Click the action to follow its link. Escape returns to the canvas."
        } else if action.is_some() {
            "Use the action to follow its link. Escape returns to the canvas."
        } else {
            "This screen has no action. Escape returns to the canvas."
        };
        Dialog::new("canvas-play", title)
            .width(PLAY_W + 40.)
            .on_close(close)
            .child(self.sheet_at(
                &canvas,
                frame,
                (PLAY_W, PLAY_H),
                Mode::Play,
                &format!("play-{}", frame.id),
                window,
                cx,
            ))
            .when_some(action, |el, action| el.child(action))
            .child(muted(hint))
            .when(dead_end, |el| el.child(Banner::warning(NO_LINK)))
            .into_any_element()
    }

    fn render_history(
        &mut self,
        before: u64,
        after: u64,
        close: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let history = self
            .page
            .as_ref()
            .map(|page| page.history.clone())
            .unwrap_or_default();
        let labels: Vec<String> = history.iter().map(|version| version.label()).collect();
        let revisions: Vec<u64> = history.iter().map(|version| version.revision).collect();
        let at = |revision: u64| revisions.iter().position(|r| *r == revision);
        let picker = |id: &'static str,
                      label: &'static str,
                      revision: u64,
                      before_side: bool,
                      cx: &mut Context<Self>| {
            let revisions = revisions.clone();
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(muted(label))
                .child(
                    Select::new(id)
                        .options(labels.clone())
                        .selected(at(revision))
                        .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                            let Some(picked) = revisions.get(*ix).copied() else {
                                return;
                            };
                            if let Some(Overlay::History { before, after }) = this.overlay.as_mut()
                            {
                                if before_side {
                                    *before = picked;
                                } else {
                                    *after = picked;
                                }
                            }
                            this.load_version(picked, cx);
                            cx.notify();
                        })),
                )
        };
        let text_of = |revision: u64| -> String {
            match self.versions.get(&revision) {
                Some(Some(version)) => version.rows(),
                Some(None) => "Loading…".to_owned(),
                None => "Version no longer kept.".to_owned(),
            }
        };
        let pane = |body: String| {
            let base = theme().base;
            div()
                .flex_1()
                .min_w_0()
                .max_h(px(420.))
                .p(px(12.))
                .rounded(px(6.))
                .bg(color(base.panel_2))
                .font_family(MONO_FONT)
                .text_size(text::mono())
                .line_height(px(17.))
                .child(body)
        };
        let (before_text, after_text) = (text_of(before), text_of(after));
        Dialog::new("canvas-history", "Version history")
            .wide()
            .on_close(close)
            .child(
                div()
                    .flex()
                    .gap(px(15.))
                    .child(picker("canvas-history-before", "Before", before, true, cx))
                    .child(picker("canvas-history-after", "After", after, false, cx)),
            )
            .child(
                div()
                    .id("canvas-history-panes")
                    .flex()
                    .gap(px(15.))
                    .overflow_y_scroll()
                    .child(pane(before_text))
                    .child(pane(after_text)),
            )
            .footer(
                Button::new("canvas-restore", "Restore Before as new version")
                    .disabled(history.is_empty())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.overlay = None;
                        this.fitted = false;
                        let title = format!("Restored version {before}");
                        let step_before = this.canvas().map_or(0, |canvas| canvas.revision);
                        this.restore(before, title.clone(), cx, move |this, after| {
                            this.undo.push(super::Step {
                                before: step_before,
                                after,
                                title,
                            });
                            this.redo.clear();
                        });
                    })),
            )
            .into_any_element()
    }

    /// The frames the agent's change adds or edits, before and after.
    fn render_compare(
        &mut self,
        close: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(page) = self.page.clone() else {
            return div().into_any_element();
        };
        let Some(pending) = page.canvas.pending.clone() else {
            return Dialog::new("canvas-compare", "Proposed change")
                .on_close(close)
                .child(muted("No pending change."))
                .into_any_element();
        };
        let Some(preview) = page.preview.clone() else {
            return Dialog::new("canvas-compare", "Proposed change")
                .on_close(close)
                .child(Banner::error("The proposal no longer applies to the canvas. Dismiss it and ask the agent again."))
                .into_any_element();
        };
        let mut rows = div().flex().flex_col().gap(px(14.));
        let mut changed = 0;
        for after in &preview.frames {
            let before = page.canvas.frame(&after.id);
            if before == Some(after) {
                continue;
            }
            changed += 1;
            let before_sheet: AnyElement = match before {
                Some(before) => self
                    .sheet_at(
                        &page.canvas,
                        before,
                        (FOCUS_W, FOCUS_H),
                        Mode::Focus,
                        &format!("before-{}", before.id),
                        window,
                        cx,
                    )
                    .into_any_element(),
                None => muted("＋ Added screen").into_any_element(),
            };
            rows = rows.child(
                div()
                    .flex()
                    .gap(px(15.))
                    .items_start()
                    .child(div().w(px(FOCUS_W)).child(before_sheet))
                    .child(div().w(px(20.)).pt(px(80.)).child("→"))
                    .child(self.sheet_at(
                        &preview,
                        after,
                        (FOCUS_W, FOCUS_H),
                        Mode::Focus,
                        &format!("after-{}", after.id),
                        window,
                        cx,
                    )),
            );
        }
        for removed in page
            .canvas
            .frames
            .iter()
            .filter(|frame| preview.frame(&frame.id).is_none())
        {
            changed += 1;
            rows = rows.child(muted(format!("Removes {}", removed.name)));
        }
        let rooms: Vec<String> = preview
            .rooms
            .iter()
            .filter(|room| page.canvas.room(&room.id) != Some(room))
            .map(|room| format!("{} · {} {}", room.stamp, room.title, room.state()))
            .collect();
        let stale = pending.base_revision != page.canvas.revision;
        Dialog::new("canvas-compare", "Proposed change")
            .wide()
            .on_close(close)
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("Agent · {}", pending.summary)),
            )
            .when(!rooms.is_empty(), |el| {
                el.child(muted(format!("Rooms: {}", rooms.join(" · "))))
            })
            .when(changed == 0 && rooms.is_empty(), |el| {
                el.child(muted("The change leaves the frames as they are."))
            })
            .child(
                div()
                    .flex()
                    .gap(px(15.))
                    .child(div().w(px(FOCUS_W)).child(muted("Before")))
                    .child(div().w(px(20.)))
                    .child(muted("After")),
            )
            .child(rows)
            .footer(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(
                        Button::new(
                            "canvas-compare-apply",
                            if stale {
                                "Refresh review"
                            } else {
                                "Apply change"
                            },
                        )
                        .primary()
                        .pending(self.busy)
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.decide(if stale { "refresh" } else { "accept" }, cx)
                            },
                        )),
                    )
                    .child(Button::new("canvas-compare-dismiss", "Dismiss").on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.decide("dismiss", cx)),
                    )),
            )
            .into_any_element()
    }
}
