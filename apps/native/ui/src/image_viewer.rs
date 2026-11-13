//! The in-app image viewer, a port of the web's `ImagePreview`: the full
//! image over the window, previous/next (← / →) that wrap around, Escape or
//! the backdrop to close. The owner keeps the open index and a focus handle,
//! focuses it on open and returns focus on close; render the viewer last.

use crate::badge::Keycap;
use crate::images::{self, picture_element, Picture};
use crate::theme::{color, text, theme, translucent};
use autopilot_shared::images::{fit_within, next_index, previous_index, AttachmentRef};
use gpui::{
    actions, anchored, deferred, div, point, prelude::*, px, relative, App, ClickEvent,
    FocusHandle, FontWeight, KeyBinding, SharedString, Window,
};
use std::rc::Rc;

actions!(image_viewer, [CloseViewer, PreviousImage, NextImage]);

pub const CONTEXT: &str = "ImageViewer";

pub fn bindings() -> Vec<KeyBinding> {
    let cx = Some(CONTEXT);
    vec![
        KeyBinding::new("escape", CloseViewer, cx),
        KeyBinding::new("left", PreviousImage, cx),
        KeyBinding::new("right", NextImage, cx),
    ]
}

type Close = Rc<dyn Fn(&mut Window, &mut App)>;
type Show = Rc<dyn Fn(usize, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct ImageViewer {
    images: Vec<AttachmentRef>,
    index: usize,
    focus: FocusHandle,
    on_close: Close,
    on_show: Show,
}

impl ImageViewer {
    pub fn new(
        images: Vec<AttachmentRef>,
        index: usize,
        focus: FocusHandle,
        on_close: impl Fn(&mut Window, &mut App) + 'static,
        on_show: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            images,
            index,
            focus,
            on_close: Rc::new(on_close),
            on_show: Rc::new(on_show),
        }
    }
}

fn nav(
    id: &'static str,
    glyph: &'static str,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let base = theme().base;
    div()
        .id(id)
        .absolute()
        .top(relative(0.5))
        .mt(px(-19.))
        .size(px(38.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(color(base.line))
        .bg(color(base.panel))
        .text_size(px(18.))
        .text_color(color(base.dim))
        .cursor_pointer()
        .hover(move |el| {
            el.text_color(color(base.text))
                .border_color(color(base.accent_dim))
                .bg(color(base.panel_3))
        })
        .on_click(move |_: &ClickEvent, window, cx| {
            cx.stop_propagation();
            on_click(window, cx)
        })
        .child(glyph)
}

impl RenderOnce for ImageViewer {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = theme();
        let base = theme.base;
        let count = self.images.len();
        let index = self.index.min(count.saturating_sub(1));
        let Some(image) = self.images.get(index).cloned() else {
            return div().into_any_element();
        };
        let multiple = count > 1;
        let picture = images::attachment(&image.id, cx);
        let viewport = window.viewport_size();
        let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
        let max_panel = 1200f32.min(vw * 0.96);
        let min_panel = 420f32.min(vw * 0.92);
        let (stage_w, stage_h) = (max_panel - 26., (vh * 0.92 - 118.).max(120.) - 24.);
        let shown = match &picture {
            Picture::Ready {
                size: Some(size), ..
            } => fit_within(*size, stage_w, stage_h),
            _ => (stage_w.min(480.), stage_h.min(320.)),
        };
        let panel_w = (shown.0 + 26.).clamp(min_panel, max_panel);
        let stage_picture = match &picture {
            Picture::Failed(error) => div()
                .w(px(shown.0))
                .h(px(shown.1))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(4.))
                .text_size(text::small())
                .text_color(color(base.faint))
                .child("The image could not be loaded.")
                .child(error.clone()),
            other => picture_element(other, shown.0, shown.1)
                .rounded(px(4.))
                .overflow_hidden(),
        };

        let (close, close_key, close_backdrop) = (
            self.on_close.clone(),
            self.on_close.clone(),
            self.on_close.clone(),
        );
        let (show_prev, show_next) = (self.on_show.clone(), self.on_show.clone());
        let (key_prev, key_next) = (self.on_show.clone(), self.on_show.clone());
        let title: SharedString = image.title().to_owned().into();
        let file = (!image.caption.is_empty()).then(|| image.name.clone());

        let head = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(12.))
            .pl(px(16.))
            .pr(px(10.))
            .py(px(9.))
            .border_b_1()
            .border_color(color(base.line))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_baseline()
                    .gap(px(10.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(text::body())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .children(file.map(|file| {
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(color(base.faint))
                            .child(file)
                    })),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.5))
                    .text_color(color(base.faint))
                    .child(format!("{} / {count}", index + 1)),
            )
            .child(
                div()
                    .id("image-viewer-close")
                    .px(px(6.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_color(color(base.faint))
                    .hover(move |el| el.bg(color(base.panel_3)).text_color(color(base.text)))
                    .on_click(move |_: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        close(window, cx)
                    })
                    .child("✕"),
            );

        let stage = div()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .p(px(12.))
            .bg(color(theme.image_stage))
            .child(stage_picture)
            .when(multiple, |el| {
                el.child(
                    nav("image-viewer-previous", "‹", move |window, cx| {
                        show_prev(previous_index(index, count), window, cx)
                    })
                    .left(px(14.)),
                )
                .child(
                    nav("image-viewer-next", "›", move |window, cx| {
                        show_next(next_index(index, count), window, cx)
                    })
                    .right(px(14.)),
                )
            });

        let foot = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .px(px(16.))
            .py(px(8.))
            .border_t_1()
            .border_color(color(base.line))
            .text_size(px(11.5))
            .text_color(color(base.faint))
            .child(image.mime_type.clone())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .when(multiple, |el| {
                        el.child(Keycap::new("←"))
                            .child(Keycap::new("→"))
                            .child("browse")
                    })
                    .child(Keycap::new("esc"))
                    .child("close"),
            );

        let panel = div()
            .id("image-viewer-panel")
            .w(px(panel_w))
            .max_h(px(vh * 0.92))
            .flex()
            .flex_col()
            .rounded(px(10.))
            .border_1()
            .border_color(color(base.line))
            .bg(color(base.panel))
            .overflow_hidden()
            .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
            .child(head)
            .child(stage)
            .child(foot);

        deferred(
            anchored().position(point(px(0.), px(0.))).child(
                div()
                    .id("image-viewer")
                    .key_context(CONTEXT)
                    .track_focus(&self.focus)
                    .on_action(move |_: &CloseViewer, window, cx| close_key(window, cx))
                    .on_action(move |_: &PreviousImage, window, cx| {
                        if multiple {
                            key_prev(previous_index(index, count), window, cx)
                        }
                    })
                    .on_action(move |_: &NextImage, window, cx| {
                        if multiple {
                            key_next(next_index(index, count), window, cx)
                        }
                    })
                    .occlude()
                    .w(viewport.width)
                    .h(viewport.height)
                    .p(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(translucent(theme.image_backdrop))
                    .on_click(move |_: &ClickEvent, window, cx| close_backdrop(window, cx))
                    .child(crate::web_preview::cover())
                    .child(panel),
            ),
        )
        .with_priority(3)
        .into_any_element()
    }
}
