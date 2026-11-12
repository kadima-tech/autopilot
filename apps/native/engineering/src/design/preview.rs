//! Design previews: an option's or spec's HTML rendered live in its card
//! (system WebKit, see `autopilot_ui::web_preview`), the gallery of the
//! shown set at a larger size, and the full-screen viewer (the web's
//! `DesignProposalViewer`) with previous/next across the set. Both overlays
//! close with Escape. Without a native web view (off macOS) HTML hands off to
//! the web workbench.

use super::DesignScreen;
use crate::cards::{self, hint, row, title};
use crate::screen::ScreenEvent;
use autopilot_shared::design::preview::{
    image_kind, image_source, neighbour, preview_document, Proposal, ProposalFormat,
};
use autopilot_shared::design::{
    choose_label, preview_note, visual_options, DesignOption, DesignReview, DesignVersion,
};
use autopilot_ui::theme::{color, text, theme, translucent, MONO_FONT};
use autopilot_ui::web_preview::{self, cover, web_preview};
use autopilot_ui::{Button, Keycap, Panel, Surface, Tag};
use gpui::{
    anchored, deferred, div, img, point, prelude::*, px, relative, AnyElement, ClickEvent, Context,
    Div, ImageFormat, KeyBinding, SharedString, Window,
};
use std::sync::Arc;

gpui::actions!(
    design_preview,
    [CloseOverlay, PreviousProposal, NextProposal]
);

const CONTEXT: &str = "DesignOverlay";

/// The overlay's keys, in a context below the window's so its Escape wins.
pub(super) fn bind_keys(cx: &mut gpui::App) {
    cx.bind_keys([
        KeyBinding::new("escape", CloseOverlay, Some(CONTEXT)),
        KeyBinding::new("left", PreviousProposal, Some(CONTEXT)),
        KeyBinding::new("right", NextProposal, Some(CONTEXT)),
    ]);
}

/// The web's `.design-*-preview` paper colour, behind a preview as it loads.
const PAPER: u32 = 0xf5f2ec;
pub(super) const CARD_PREVIEW_HEIGHT: f32 = 180.;
const GALLERY_PREVIEW_HEIGHT: f32 = 300.;
const SPEC_PREVIEW_HEIGHT: f32 = 480.;

pub(super) struct Viewer {
    proposals: Vec<Proposal>,
    index: usize,
    zoom: f32,
}

pub(super) enum Picture {
    Loading,
    Ready(Arc<gpui::Image>),
    Failed(String),
}

fn image_format(kind: &str) -> Option<ImageFormat> {
    Some(match kind {
        "png" => ImageFormat::Png,
        "jpeg" => ImageFormat::Jpeg,
        "gif" => ImageFormat::Gif,
        "webp" => ImageFormat::Webp,
        "svg" => ImageFormat::Svg,
        _ => return None,
    })
}

/// A placeholder in a preview's place: a written direction, or HTML where no
/// native web view exists.
fn preview_well(label: &str, height: f32) -> Div {
    let base = theme().base;
    div().child(
        Panel::new()
            .surface(Surface::Well)
            .h(px(height))
            .border_1()
            .rounded(theme().radius())
            .items_center()
            .justify_center()
            .text_size(text::small())
            .text_color(color(base.faint))
            .child(label.to_owned()),
    )
}

/// A live HTML preview of `height` (or filling its parent when `None`).
fn html_frame(id: SharedString, html: &str, height: Option<f32>) -> Div {
    let frame = web_preview(id, preview_document(html)).size_full();
    div()
        .w_full()
        .map(|el| match height {
            Some(height) => el.h(px(height)),
            None => el.flex_1().min_h_0(),
        })
        .p(px(1.))
        .border_1()
        .border_color(color(theme().base.line))
        .rounded(theme().radius())
        .bg(color(PAPER))
        .child(frame)
}

fn has_html(option: &DesignOption) -> bool {
    option
        .html
        .as_deref()
        .is_some_and(|html| !html.trim().is_empty())
}

impl DesignScreen {
    /// An option's preview in its card: the live HTML, or the well.
    pub(super) fn option_preview(&self, option: &DesignOption, height: f32, scope: &str) -> Div {
        match option.html.as_deref() {
            Some(html) if web_preview::SUPPORTED && has_html(option) => html_frame(
                format!("{scope}-preview-{}", option.id).into(),
                html,
                Some(height),
            ),
            _ => preview_well(preview_note(option), height),
        }
    }

    /// An HTML spec's preview in the Spec tab.
    pub(super) fn spec_preview(&self, spec: &DesignVersion) -> AnyElement {
        if web_preview::SUPPORTED {
            html_frame(
                format!("spec-preview-{}", spec.id).into(),
                &spec.artifact.body,
                Some(SPEC_PREVIEW_HEIGHT),
            )
            .into_any_element()
        } else {
            preview_well("HTML prototype · open it in web", 140.).into_any_element()
        }
    }

    /// "Full screen": the native viewer where HTML can render, else the web.
    pub(super) fn full_screen_button(
        &self,
        id: impl Into<gpui::ElementId>,
        open: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(id, "Full screen").on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if web_preview::SUPPORTED {
                open(this, cx)
            } else {
                cx.emit(ScreenEvent::OpenInWeb)
            }
        }))
    }

    pub(super) fn open_option(
        &mut self,
        options: &[DesignOption],
        index: usize,
        cx: &mut Context<Self>,
    ) {
        self.open_viewer(
            options.iter().map(Proposal::from_option).collect(),
            index,
            cx,
        );
    }

    pub(super) fn open_version(&mut self, version: &DesignVersion, cx: &mut Context<Self>) {
        self.open_viewer(vec![Proposal::from_version(version)], 0, cx);
    }

    fn open_viewer(&mut self, proposals: Vec<Proposal>, index: usize, cx: &mut Context<Self>) {
        if proposals.is_empty() {
            return;
        }
        let index = index.min(proposals.len() - 1);
        self.viewer = Some(Viewer {
            proposals,
            index,
            zoom: 1.,
        });
        self.focus_overlay = true;
        self.load_image(cx);
        cx.notify();
    }

    pub(super) fn open_gallery(&mut self, cx: &mut Context<Self>) {
        if web_preview::SUPPORTED {
            self.gallery = true;
            self.focus_overlay = true;
            cx.notify();
        } else {
            cx.emit(ScreenEvent::OpenInWeb);
        }
    }

    /// Escape closes the viewer, then the gallery.
    fn close_overlay(&mut self, cx: &mut Context<Self>) {
        if self.viewer.take().is_none() {
            self.gallery = false;
        }
        cx.notify();
    }

    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let Some(viewer) = self.viewer.as_mut() {
            if let Some(next) = neighbour(viewer.index, viewer.proposals.len(), forward) {
                viewer.index = next;
                viewer.zoom = 1.;
                self.load_image(cx);
                cx.notify();
            }
        }
    }

    fn zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        if let Some(viewer) = self.viewer.as_mut() {
            viewer.zoom = zoom.clamp(1., 3.);
            cx.notify();
        }
    }

    /// Read the shown proposal's image once, with the client's token.
    fn load_image(&mut self, cx: &mut Context<Self>) {
        let Some(url) = self
            .viewer
            .as_ref()
            .and_then(|viewer| viewer.proposals.get(viewer.index))
            .filter(|proposal| proposal.format() == ProposalFormat::Image)
            .and_then(|proposal| proposal.image_url())
            .map(str::to_owned)
        else {
            return;
        };
        if self.images.contains_key(&url) {
            return;
        }
        let Some(source) = image_source(&url) else {
            self.images.insert(
                url,
                Picture::Failed("The image link is not supported.".into()),
            );
            return;
        };
        self.images.insert(url.clone(), Picture::Loading);
        crate::screen::fetch(
            &self.client,
            cx,
            move |client| client.design_image(&source),
            move |this, result, _| {
                let picture = match result {
                    Ok(bytes) => match image_kind(&bytes).and_then(image_format) {
                        Some(format) => {
                            Picture::Ready(Arc::new(gpui::Image::from_bytes(format, bytes)))
                        }
                        None => {
                            Picture::Failed("The file is not an image this app can show.".into())
                        }
                    },
                    Err(error) => Picture::Failed(error.message()),
                };
                this.images.insert(url, picture);
            },
        );
    }

    /// The overlays, last in the screen; they paint over the window.
    pub(super) fn render_overlays(
        &mut self,
        review: Option<&DesignReview>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if self.viewer.is_none() && !self.gallery {
            self.focus_overlay = false;
            if self.overlay_focus.is_focused(window) {
                match self.return_focus.take() {
                    Some(previous) => window.focus(&previous),
                    None => window.blur(),
                }
            }
            return Vec::new();
        }
        if std::mem::take(&mut self.focus_overlay) && !self.overlay_focus.is_focused(window) {
            self.return_focus = window.focused(cx);
            window.focus(&self.overlay_focus);
        }
        let mut out = Vec::new();
        if self.gallery {
            if let Some(gallery) = review.and_then(|review| self.render_gallery(review, window, cx))
            {
                out.push(deferred(gallery).with_priority(1).into_any_element());
            } else {
                self.gallery = false;
            }
        }
        if let Some(viewer) = self.render_viewer(window, cx) {
            out.push(deferred(viewer).with_priority(2).into_any_element());
        }
        out
    }

    fn overlay(
        &self,
        id: &'static str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let viewport = window.viewport_size();
        div()
            .id(id)
            .key_context(CONTEXT)
            .track_focus(&self.overlay_focus)
            .on_action(cx.listener(|this, _: &CloseOverlay, _, cx| this.close_overlay(cx)))
            .on_action(cx.listener(|this, _: &PreviousProposal, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &NextProposal, _, cx| this.step(true, cx)))
            .occlude()
            .w(viewport.width)
            .h(viewport.height)
            .p(px(14.))
            .flex()
            .bg(translucent(theme().backdrop))
            .child(cover())
    }

    fn close_button(&self, id: &'static str, cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div()
            .id(id)
            .px(px(8.))
            .py(px(2.))
            .rounded(px(4.))
            .text_color(color(base.faint))
            .cursor_pointer()
            .hover(move |el| el.bg(color(base.panel_3)).text_color(color(base.text)))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close_overlay(cx)))
            .child("✕")
    }

    fn render_gallery(
        &self,
        review: &DesignReview,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let set = review.directions()?;
        let options = visual_options(set);
        if options.is_empty() {
            return None;
        }
        let base = theme().base;
        let chosen = review.chosen_direction_id.as_deref();
        let handed_off = review.handed_off();
        let can_pick = review.can_pick() && self.picking.is_none();
        let viewport = window.viewport_size();
        let columns = if viewport.width > px(1100.) { 2. } else { 1. };
        let card_width = (viewport.width - px(28. + 40. + 4. + 12. * (columns - 1.))) / columns;
        let cards = options.iter().enumerate().map(|(ix, option)| {
            let is_chosen = chosen == Some(option.id.as_str());
            let pending = self.picking.as_deref() == Some(option.id.as_str());
            let (pick, reference, all) = (option.clone(), option.clone(), options.clone());
            div()
                .w(card_width)
                .flex_none()
                .flex()
                .flex_col()
                .rounded(px(10.))
                .border_1()
                .border_color(color(if is_chosen { base.accent } else { base.line }))
                .bg(color(base.panel))
                .overflow_hidden()
                .child(
                    row()
                        .px(px(11.))
                        .pt(px(10.))
                        .pb(px(8.))
                        .flex_nowrap()
                        .items_start()
                        .child(
                            div()
                                .flex_none()
                                .font_family(MONO_FONT)
                                .text_size(text::small())
                                .text_color(color(base.faint))
                                .child(format!("{}", ix + 1)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(title(option.name.clone()))
                                .child(hint(option.summary.clone())),
                        )
                        .when(is_chosen, |el| el.child(Tag::new("Chosen"))),
                )
                .child(div().px(px(11.)).child(if has_html(option) {
                    self.option_preview(option, GALLERY_PREVIEW_HEIGHT, "gallery")
                } else {
                    self.written_option(option, GALLERY_PREVIEW_HEIGHT)
                }))
                .child(
                    row()
                        .px(px(11.))
                        .py(px(9.))
                        .child(self.full_screen_button(
                            SharedString::from(format!("gallery-full-{}", option.id)),
                            move |this, cx| this.open_option(&all, ix, cx),
                            cx,
                        ))
                        .child(
                            Button::new(
                                SharedString::from(format!("gallery-reference-{}", option.id)),
                                "Reference in chat",
                            )
                            .on_click(cx.listener(
                                move |this, _: &ClickEvent, window, cx| {
                                    this.gallery = false;
                                    this.reference(&reference, window, cx)
                                },
                            )),
                        )
                        .child(div().flex_1())
                        .child(
                            Button::new(
                                SharedString::from(format!("gallery-choose-{}", option.id)),
                                match choose_label(is_chosen, handed_off) {
                                    "Choose" => "Choose this design",
                                    other => other,
                                },
                            )
                            .primary()
                            .pending(pending)
                            .pending_label("Choosing…")
                            .disabled(!can_pick || is_chosen || handed_off)
                            .on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| {
                                    this.gallery = false;
                                    this.pick(pick.clone(), cx)
                                },
                            )),
                        ),
                )
                .into_any_element()
        });
        let cards: Vec<AnyElement> = cards.collect();
        let panel = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .rounded(px(10.))
            .border_1()
            .border_color(color(base.line))
            .bg(color(base.bg))
            .overflow_hidden()
            .child(
                row()
                    .flex_none()
                    .flex_nowrap()
                    .px(px(20.))
                    .py(px(12.))
                    .border_b_1()
                    .border_color(color(base.line))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(title("Design options"))
                            .child(hint("Four visual directions. Pick one to pin the spec.")),
                    )
                    .child(self.close_button("design-gallery-close", cx)),
            )
            .child(
                div()
                    .id("design-gallery-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(20.))
                    .py(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(div().flex().flex_wrap().gap(px(12.)).children(cards))
                    .child(hint(format!(
                        "Set v{} · {} · {}",
                        set.version,
                        autopilot_shared::present::relative_time(
                            &set.created_at,
                            autopilot_shared::present::now_seconds()
                        ),
                        if set.harness.is_empty() {
                            "built-in"
                        } else {
                            set.harness.as_str()
                        }
                    ))),
            );
        Some(
            anchored()
                .position(point(px(0.), px(0.)))
                .child(self.overlay("design-gallery", window, cx).child(panel))
                .into_any_element(),
        )
    }

    /// A written direction at gallery size: its Markdown in a scrolling well.
    fn written_option(&self, option: &DesignOption, height: f32) -> Div {
        let Some(body) = option.body.as_deref().filter(|b| !b.trim().is_empty()) else {
            return preview_well("No visual was produced for this option.", 80.);
        };
        div().child(
            Panel::new()
                .surface(Surface::Well)
                .max_h(px(height))
                .border_1()
                .rounded(theme().radius())
                .child(
                    div()
                        .id(SharedString::from(format!("gallery-text-{}", option.id)))
                        .max_h(px(height))
                        .overflow_y_scroll()
                        .px(px(12.))
                        .py(px(10.))
                        .child(self.markdown(body, &format!("gallery-md-{}", option.id))),
                ),
        )
    }

    fn render_viewer(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let viewer = self.viewer.as_ref()?;
        let proposal = viewer.proposals.get(viewer.index)?;
        let base = theme().base;
        let format = proposal.format();
        let count = viewer.proposals.len();
        let zoomable = matches!(
            proposal.image_url().and_then(|url| self.images.get(url)),
            Some(Picture::Ready(_))
        );
        let artifact = self.viewer_artifact(proposal, viewer, cx);
        let head = row()
            .flex_none()
            .flex_nowrap()
            .px(px(14.))
            .py(px(10.))
            .border_b_1()
            .border_color(color(base.line))
            .child(Tag::new(format.label()))
            .child(div().flex_none().child(title(proposal.name.clone())))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(color(base.dim))
                    .text_size(text::control())
                    .child(proposal.summary.clone()),
            )
            .when(zoomable, |el| {
                let zoom = viewer.zoom;
                el.child(
                    Button::new("viewer-zoom-out", "−")
                        .disabled(zoom <= 1.)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.zoom(zoom - 0.5, cx)
                        })),
                )
                .child(
                    Button::new("viewer-zoom-reset", format!("{}%", (zoom * 100.).round()))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.zoom(1., cx))),
                )
                .child(
                    Button::new("viewer-zoom-in", "+")
                        .disabled(zoom >= 3.)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.zoom(zoom + 0.5, cx)
                        })),
                )
            })
            .when(count > 1, |el| {
                el.child(
                    Button::new("viewer-previous", "‹ Previous")
                        .disabled(neighbour(viewer.index, count, false).is_none())
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.step(false, cx))),
                )
                .child(hint(format!("{} / {count}", viewer.index + 1)))
                .child(
                    Button::new("viewer-next", "Next ›")
                        .disabled(neighbour(viewer.index, count, true).is_none())
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.step(true, cx))),
                )
            })
            .child(self.close_button("viewer-close", cx));
        let annotations = (!proposal.annotations.is_empty()).then(|| {
            div()
                .id("viewer-annotations")
                .w(px(300.))
                .flex_none()
                .overflow_y_scroll()
                .border_l_1()
                .border_color(color(base.line))
                .px(px(14.))
                .py(px(12.))
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    row()
                        .child(title("Annotations"))
                        .child(hint(format!("{}", proposal.annotations.len()))),
                )
                .children(proposal.annotations.iter().map(|annotation| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(title(format!("{} · {}", annotation.id, annotation.target)))
                        .child(cards::dim(annotation.note.clone()))
                }))
        });
        let foot = row()
            .flex_none()
            .px(px(14.))
            .py(px(8.))
            .border_t_1()
            .border_color(color(base.line))
            .text_size(text::small())
            .text_color(color(base.faint))
            .child("View only · gate decisions stay on the design ticket")
            .child(div().flex_1())
            .child(format.hint())
            .when(count > 1, |el| el.child(Keycap::new("← →")).child("switch"))
            .child(Keycap::new("esc"))
            .child("close");
        let panel = div()
            .flex_1()
            .min_w_0()
            .max_w(px(1800.))
            .mx_auto()
            .flex()
            .flex_col()
            .rounded(px(10.))
            .border_1()
            .border_color(color(base.line))
            .bg(color(base.panel))
            .overflow_hidden()
            .child(head)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(div().flex_1().min_w_0().flex().flex_col().child(artifact))
                    .children(annotations),
            )
            .child(foot);
        Some(
            anchored()
                .position(point(px(0.), px(0.)))
                .child(self.overlay("design-viewer", window, cx).child(panel))
                .into_any_element(),
        )
    }

    fn viewer_artifact(
        &self,
        proposal: &Proposal,
        viewer: &Viewer,
        _: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let picture = proposal.image_url().and_then(|url| self.images.get(url));
        match (proposal.format(), proposal.html.as_deref(), picture) {
            (ProposalFormat::Image, _, Some(Picture::Ready(image))) => div()
                .id("viewer-image")
                .flex_1()
                .min_h_0()
                .overflow_scroll()
                .p(px(16.))
                .bg(color(base.bg))
                .child(img(image.clone()).w(relative(viewer.zoom)))
                .into_any_element(),
            (ProposalFormat::Image, _, Some(Picture::Loading)) => {
                fallback("Loading the image…", None).into_any_element()
            }
            (ProposalFormat::Image, _, picture) => {
                let detail = match picture {
                    Some(Picture::Failed(error)) => {
                        format!("The generated image could not be loaded for this preview. {error}")
                    }
                    _ => "This proposal is a generated image, but no image file was attached to it."
                        .to_owned(),
                };
                let prompt = proposal
                    .image
                    .as_ref()
                    .map(|image| image.prompt.clone())
                    .filter(|prompt| !prompt.trim().is_empty());
                fallback("No image to inspect", Some(detail))
                    .when_some(prompt, |el, prompt| el.child(hint(format!("Prompt: {prompt}"))))
                    .when_some(proposal.body.clone(), |el, body| {
                        el.child(self.markdown(&body, &format!("viewer-md-{}", proposal.id)))
                    })
                    .into_any_element()
            }
            (ProposalFormat::Html, Some(html), _) => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .bg(gpui::white())
                .child(
                    web_preview(
                        SharedString::from(format!("viewer-frame-{}", proposal.id)),
                        preview_document(html),
                    )
                    .size_full(),
                )
                .into_any_element(),
            (_, _, _) => match proposal.body.as_deref().filter(|b| !b.trim().is_empty()) {
                Some(body) => div()
                    .id("viewer-doc")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(28.))
                    .py(px(24.))
                    .child(
                        div()
                            .max_w(px(900.))
                            .mx_auto()
                            .child(self.markdown(body, &format!("viewer-md-{}", proposal.id))),
                    )
                    .into_any_element(),
                None => fallback(
                    "Preview not available",
                    Some(
                        "This proposal did not include a renderable artifact. The design ticket keeps its name and annotations so it can still be reviewed there."
                            .to_owned(),
                    ),
                )
                .into_any_element(),
            },
        }
    }
}

fn fallback(heading: &str, detail: Option<String>) -> gpui::Stateful<Div> {
    div()
        .id("viewer-fallback")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(8.))
        .p(px(32.))
        .child(title(heading.to_owned()))
        .when_some(detail, |el, detail| el.child(cards::dim(detail)))
}
