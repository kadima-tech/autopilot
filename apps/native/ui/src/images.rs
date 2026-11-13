//! Images stored on the control plane (`/api/attachments/:id`), read with the
//! client's token off the UI thread and kept per attachment id, so a
//! transcript re-render never fetches again. [`init`] installs the store
//! once the API client is known; [`attachment`] returns what to draw now and
//! starts the read the first time an id is asked for.

use crate::theme::{color, text, theme};
use autopilot_shared::api::ApiClient;
use autopilot_shared::images::{fit_within, image_dimensions, image_kind};
use gpui::{
    div, img, prelude::*, px, App, ClickEvent, Context, ElementId, Entity, Global, Image,
    ImageFormat, ObjectFit, SharedString, Stateful, Window,
};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

/// Finished images kept before the oldest is dropped (and read again if it
/// comes back into view).
const KEEP: usize = 120;

#[derive(Clone)]
pub enum Picture {
    Loading,
    Ready {
        image: Arc<Image>,
        /// Pixel size from the header, when the format has one we read.
        size: Option<(u32, u32)>,
    },
    Failed(SharedString),
}

pub struct ImageStore {
    client: ApiClient,
    pictures: HashMap<String, Picture>,
    finished: VecDeque<String>,
}

struct Store(Entity<ImageStore>);

impl Global for Store {}

/// Install the store for `client`'s control plane.
pub fn init(client: ApiClient, cx: &mut App) {
    let store = cx.new(|_| ImageStore {
        client,
        pictures: HashMap::new(),
        finished: VecDeque::new(),
    });
    cx.set_global(Store(store));
}

/// The store, for a view that repaints when an image arrives.
pub fn store(cx: &App) -> Option<Entity<ImageStore>> {
    cx.try_global::<Store>().map(|store| store.0.clone())
}

/// Attachment `id` as it stands: loading (and now being read), ready, or why
/// it cannot be shown.
pub fn attachment(id: &str, cx: &mut App) -> Picture {
    match store(cx) {
        Some(store) => store.update(cx, |store, cx| store.picture(id, cx)),
        None => Picture::Failed("No control plane to read the image from.".into()),
    }
}

/// `bytes` as a picture, or why it cannot be shown.
pub fn decode(bytes: Vec<u8>) -> Picture {
    let format = match image_kind(&bytes) {
        Some("png") => ImageFormat::Png,
        Some("jpeg") => ImageFormat::Jpeg,
        Some("gif") => ImageFormat::Gif,
        Some("webp") => ImageFormat::Webp,
        Some("svg") => ImageFormat::Svg,
        _ => return Picture::Failed("The file is not an image this app can show.".into()),
    };
    Picture::Ready {
        size: image_dimensions(&bytes),
        image: Arc::new(Image::from_bytes(format, bytes)),
    }
}

impl ImageStore {
    fn picture(&mut self, id: &str, cx: &mut Context<Self>) -> Picture {
        if let Some(picture) = self.pictures.get(id) {
            return picture.clone();
        }
        self.pictures.insert(id.to_owned(), Picture::Loading);
        let client = self.client.clone();
        let key = id.to_owned();
        cx.spawn(async move |this, cx| {
            let read = key.clone();
            let picture = cx
                .background_executor()
                .spawn(async move {
                    match client.attachment(&read) {
                        Ok(bytes) => decode(bytes),
                        Err(error) => Picture::Failed(error.message().into()),
                    }
                })
                .await;
            let _ = this.update(cx, |store, cx| {
                store.pictures.insert(key.clone(), picture);
                store.finished.push_back(key);
                while store.finished.len() > KEEP {
                    if let Some(old) = store.finished.pop_front() {
                        store.pictures.remove(&old);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        Picture::Loading
    }
}

/// `picture` scaled down to fit `max_w` × `max_h`, or a placeholder of the
/// same bounds while it loads or when it failed.
pub fn picture_element(picture: &Picture, max_w: f32, max_h: f32) -> gpui::Div {
    let base = theme().base;
    match picture {
        Picture::Ready { image, size } => {
            let (w, h) = size.map_or((max_w, max_h), |size| fit_within(size, max_w, max_h));
            div().flex_none().w(px(w)).h(px(h)).child(
                img(image.clone())
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            )
        }
        other => {
            let label: SharedString = match other {
                Picture::Failed(_) => "Image unavailable".into(),
                _ => "Loading image…".into(),
            };
            div()
                .flex_none()
                .w(px(max_w.min(160.)))
                .h(px(max_h.min(100.)))
                .flex()
                .items_center()
                .justify_center()
                .px(px(6.))
                .bg(color(base.bg))
                .text_size(text::small())
                .text_color(color(base.faint))
                .child(label)
        }
    }
}

/// A clickable thumbnail (`.event-attachments button`, `.image-gallery-item
/// button`): hairline border, accent on hover.
pub fn thumbnail(
    id: impl Into<ElementId>,
    picture: &Picture,
    max_w: f32,
    max_h: f32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<gpui::Div> {
    let base = theme().base;
    div()
        .id(id)
        .flex_none()
        .rounded(px(6.))
        .border_1()
        .border_color(color(base.line))
        .bg(color(base.panel_2))
        .overflow_hidden()
        .cursor_pointer()
        .hover(move |el| el.border_color(color(base.accent_dim)))
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            on_click(event, window, cx)
        })
        .child(picture_element(picture, max_w, max_h))
}
