//! Images in the transcript: the agent's published image (`ImageWidget` /
//! `ImageGallery`), a completed run's screenshots, and a user message's
//! attachments (`EventAttachments`, `AttachmentMentionChip`). Every thumbnail
//! opens the chat's image viewer on its gallery.

use super::tone_line;
use crate::registry::{ChatWidget, WidgetCx};
use autopilot_shared::chat::ChatEntry;
use autopilot_shared::images::AttachmentRef;
use autopilot_shared::present::Tone;
use autopilot_ui::images::{self, thumbnail, Picture};
use autopilot_ui::theme::{color, text, theme};
use gpui::{
    div, img, prelude::*, px, AnyElement, App, ClickEvent, ObjectFit, SharedString, Window,
};

/// `.image-gallery`: thumbnails with their captions; `compact` is the inline
/// size an activity row uses.
pub fn gallery(
    id: &str,
    gallery: &[AttachmentRef],
    compact: bool,
    ctx: &WidgetCx,
    cx: &mut App,
) -> gpui::Div {
    let (max_w, max_h) = if compact { (220., 140.) } else { (260., 180.) };
    let items: Vec<_> = gallery
        .iter()
        .enumerate()
        .map(|(ix, image)| {
            let picture = images::attachment(&image.id, cx);
            let open = ctx.actions.open_images.clone();
            let all = gallery.to_vec();
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .max_w(px(260.))
                .child(thumbnail(
                    SharedString::from(format!("{id}-image-{ix}")),
                    &picture,
                    max_w,
                    max_h,
                    move |_: &ClickEvent, window, cx| open(all.clone(), ix, window, cx),
                ))
                .when(!image.caption.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(text::small())
                            .line_height(px(15.))
                            .text_color(color(theme().base.faint))
                            .child(image.caption.clone()),
                    )
                })
        })
        .collect();
    div()
        .flex()
        .flex_wrap()
        .gap(px(8.))
        .my(px(if compact { 2. } else { 8. }))
        .children(items)
}

/// `.event-attachments`: a user message's images not shown inline; each
/// opens the viewer at its place in the whole message gallery.
pub fn attachment_row(
    id: &str,
    gallery: &[AttachmentRef],
    shown: &[usize],
    ctx: &WidgetCx,
    cx: &mut App,
) -> Option<gpui::Div> {
    if shown.is_empty() {
        return None;
    }
    let items: Vec<_> = shown
        .iter()
        .filter_map(|&ix| gallery.get(ix).map(|image| (ix, image)))
        .map(|(ix, image)| {
            let picture = images::attachment(&image.id, cx);
            let open = ctx.actions.open_images.clone();
            let all = gallery.to_vec();
            thumbnail(
                SharedString::from(format!("{id}-attachment-{ix}")),
                &picture,
                240.,
                160.,
                move |_: &ClickEvent, window, cx| open(all.clone(), ix, window, cx),
            )
        })
        .collect();
    Some(
        div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .mt(px(2.))
            .children(items),
    )
}

/// `.attachment-mention`: an inline `@⟦name⟧` chip, a thumbnail that opens
/// the viewer when the image is attached, the bare name when it is not.
pub fn mention_chip(
    id: &str,
    name: &str,
    image: Option<usize>,
    gallery: &[AttachmentRef],
    ctx: &WidgetCx,
    cx: &mut App,
) -> AnyElement {
    let base = theme().base;
    let attached = image.and_then(|ix| gallery.get(ix).map(|image| (ix, image)));
    let icon = match attached {
        Some((_, image)) => match images::attachment(&image.id, cx) {
            Picture::Ready { image, .. } => div()
                .flex_none()
                .size(px(20.))
                .rounded_full()
                .overflow_hidden()
                .bg(color(base.bg))
                .child(img(image).size_full().object_fit(ObjectFit::Cover)),
            _ => div()
                .flex_none()
                .size(px(20.))
                .rounded_full()
                .bg(color(base.bg)),
        },
        None => div().flex_none().pl(px(3.)).child("▣"),
    };
    let chip = div()
        .id(SharedString::from(id.to_owned()))
        .flex()
        .items_center()
        .gap(px(5.))
        .max_w(px(260.))
        .pl(px(3.))
        .pr(px(7.))
        .py(px(2.))
        .rounded_full()
        .border_1()
        .border_color(color(base.line))
        .bg(color(base.panel_2))
        .text_size(text::control())
        .child(icon)
        .child(div().min_w_0().truncate().child(name.to_owned()));
    match attached {
        Some((ix, _)) => {
            let open = ctx.actions.open_images.clone();
            let all = gallery.to_vec();
            chip.cursor_pointer()
                .hover(move |el| {
                    el.border_color(color(base.accent_dim))
                        .bg(color(base.panel_3))
                })
                .on_click(move |_: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    open(all.clone(), ix, window, cx)
                })
                .into_any_element()
        }
        None => chip.text_color(color(base.faint)).into_any_element(),
    }
}

/// `image`: an image the agent published, in its own row.
pub struct Image;

impl ChatWidget for Image {
    fn kind(&self) -> &'static str {
        "image"
    }

    fn render(
        &self,
        entry: &ChatEntry,
        ctx: &WidgetCx,
        _: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let image = entry
            .widget
            .as_ref()
            .and_then(|widget| widget.data.get("image"))
            .and_then(AttachmentRef::image_output);
        match image {
            Some(image) => div()
                .flex_1()
                .min_w_0()
                .child(gallery(&entry.key, &[image], true, ctx, cx))
                .into_any_element(),
            None => tone_line(Tone::Faint)
                .child("An image was published, but its reference is unreadable.")
                .into_any_element(),
        }
    }
}
