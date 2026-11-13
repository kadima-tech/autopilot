//! Images attached before a command is sent (the web's `useAttachments`,
//! `AttachButton`, `AttachmentStrip` and `AttachmentError`): the draft with
//! its thumbnails, reading picked or dropped files, the clipboard's images,
//! and the strip of chips. The limits and wording are
//! `autopilot_shared::attachments`.

use crate::theme::{color, text, theme, MONO_FONT};
use autopilot_shared::attachments::{admit, format_size, Attachment, Candidate};
use gpui::{
    div, img, prelude::*, px, App, ClickEvent, ClipboardEntry, ElementId, Image, ImageFormat,
    ObjectFit, PathPromptOptions, SharedString, Window,
};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

/// The web's drop hint under a composer while images are dragged over it.
pub const DROP_HINT: &str = "Drop images to attach";
pub const ATTACH_LABEL: &str = "Attach image";

/// The file picker "Attach image" opens.
pub fn picker_options() -> PathPromptOptions {
    PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some("Attach".into()),
    }
}

/// The images in a draft, each with its thumbnail, and the last refusal.
#[derive(Default)]
pub struct DraftImages {
    items: Vec<Attachment>,
    previews: Vec<Option<Arc<Image>>>,
    error: Option<String>,
}

impl DraftImages {
    pub fn items(&self) -> &[Attachment] {
        &self.items
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn set_error(&mut self, error: Option<String>) {
        self.error = error;
    }

    /// `useAttachments().add`: keep what fits, report the last refusal.
    pub fn add(&mut self, candidates: Vec<Candidate>) {
        let (added, error) = admit(&self.items, candidates);
        if let Some(error) = error {
            self.error = error;
        }
        for image in added {
            self.previews.push(
                ImageFormat::from_mime_type(&image.mime_type)
                    .map(|format| Arc::new(Image::from_bytes(format, image.bytes.clone()))),
            );
            self.items.push(image);
        }
    }

    /// Files read off the UI thread ([`read_files`]); a file that could not
    /// be read reports itself after the others are added.
    pub fn add_read(&mut self, read: Vec<Result<Candidate, String>>) {
        let mut candidates = Vec::new();
        let mut failed = None;
        for outcome in read {
            match outcome {
                Ok(candidate) => candidates.push(candidate),
                Err(error) => failed = Some(error),
            }
        }
        self.add(candidates);
        if failed.is_some() {
            self.error = failed;
        }
    }

    pub fn remove(&mut self, ix: usize) {
        if ix < self.items.len() {
            self.items.remove(ix);
            self.previews.remove(ix);
            self.error = None;
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.previews.clear();
        self.error = None;
    }

    /// The chips, or nothing when the draft has no images.
    pub fn strip(
        &self,
        id: impl Into<SharedString>,
        on_remove: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Option<gpui::Div> {
        if self.items.is_empty() {
            return None;
        }
        let base = theme().base;
        let id: SharedString = id.into();
        let on_remove = Rc::new(on_remove);
        let chips = self.items.iter().enumerate().map(|(ix, image)| {
            let remove = on_remove.clone();
            let thumb = div()
                .flex_none()
                .size(px(42.))
                .rounded(px(5.))
                .overflow_hidden()
                .bg(color(base.bg))
                .children(
                    self.previews[ix]
                        .clone()
                        .map(|preview| img(preview).size(px(42.)).object_fit(ObjectFit::Cover)),
                );
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .max_w(px(240.))
                .p(px(4.))
                .rounded(px(7.))
                .border_1()
                .border_color(color(base.line))
                .bg(color(base.panel_2))
                .child(thumb)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .gap(px(1.))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(color(base.text))
                                .child(image.name.clone()),
                        )
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(10.))
                                .text_color(color(base.faint))
                                .child(format_size(image.size())),
                        ),
                )
                .child(
                    div()
                        .id(ElementId::NamedInteger(id.clone(), ix as u64))
                        .flex_none()
                        .px(px(5.))
                        .py(px(2.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_size(px(15.))
                        .text_color(color(base.faint))
                        .hover(move |el| el.bg(color(base.panel_3)).text_color(color(base.red)))
                        .on_click(move |_: &ClickEvent, window, cx| remove(ix, window, cx))
                        .child("×"),
                )
        });
        Some(div().flex().flex_wrap().gap(px(8.)).children(chips))
    }

    /// `AttachmentError`.
    pub fn error_line(&self) -> Option<gpui::Div> {
        self.error.clone().map(|error| {
            div()
                .text_size(text::small())
                .text_color(color(theme().base.red))
                .child(error)
        })
    }
}

/// Read picked or dropped files; run it on the background executor.
pub fn read_files(paths: Vec<PathBuf>) -> Vec<Result<Candidate, String>> {
    paths
        .iter()
        .map(|path| {
            std::fs::read(path)
                .map(|bytes| Candidate::from_file(path, bytes))
                .map_err(|_| {
                    let name = path.file_name().unwrap_or_default();
                    format!("Could not read {}", name.to_string_lossy())
                })
        })
        .collect()
}

/// The images on the clipboard, as a paste would attach them.
pub fn clipboard_images(cx: &App) -> Vec<Candidate> {
    let Some(item) = cx.read_from_clipboard() else {
        return Vec::new();
    };
    item.entries()
        .iter()
        .filter_map(|entry| match entry {
            ClipboardEntry::Image(image) => Some(Candidate {
                name: "pasted-image".to_owned(),
                mime_type: image.format.mime_type().to_owned(),
                bytes: image.bytes.clone(),
            }),
            _ => None,
        })
        .collect()
}
