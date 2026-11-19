//! [`PathField`]: a text field that also takes a folder, dropped onto it or
//! chosen with its button. It holds whatever was typed (a path or anything
//! else the caller accepts, such as a URL); what the text means is the
//! caller's business.

use crate::button::Button;
use crate::text_input::TextInput;
use crate::theme::{color, theme};
use gpui::{
    div, prelude::*, px, ClickEvent, Context, Entity, EventEmitter, ExternalPaths,
    PathPromptOptions, SharedString, Window,
};
use std::path::PathBuf;

/// A folder arrived by drop or from the picker; the field already shows it.
pub struct FolderPicked(pub PathBuf);

pub struct PathField {
    input: Entity<TextInput>,
    disabled: bool,
}

impl EventEmitter<FolderPicked> for PathField {}

/// The folder picker "Choose…" opens.
fn picker_options() -> PathPromptOptions {
    PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("Choose".into()),
    }
}

impl PathField {
    pub fn new(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            input: cx.new(|cx| TextInput::new(placeholder, cx)),
            disabled: false,
        }
    }

    /// The text field, for reading what was typed and observing edits.
    pub fn input(&self) -> &Entity<TextInput> {
        &self.input
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        self.disabled = disabled;
        cx.notify();
    }

    /// The first folder among what was dropped; a dropped file stands for the folder it is in.
    fn dropped_folder(paths: &[PathBuf]) -> Option<PathBuf> {
        paths
            .iter()
            .find(|path| path.is_dir())
            .cloned()
            .or_else(|| paths.first()?.parent().map(PathBuf::from))
    }

    fn take(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        let shown = folder.to_string_lossy().into_owned();
        self.input.update(cx, |input, cx| input.set_text(shown, cx));
        cx.emit(FolderPicked(folder));
        cx.notify();
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(picker_options());
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                if let Some(folder) = paths.into_iter().next() {
                    let _ = this.update(cx, |this, cx| this.take(folder, cx));
                }
            }
        })
        .detach();
    }
}

impl Render for PathField {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div()
            .id("path-field")
            .flex()
            .items_center()
            .gap(px(8.))
            .p(px(4.))
            .m(px(-4.))
            .rounded(px(7.))
            .border_1()
            .border_dashed()
            .border_color(gpui::transparent_black())
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style.border_color(color(base.accent)).bg(color(base.panel_2))
            })
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                if let Some(folder) = Self::dropped_folder(paths.paths()) {
                    this.take(folder, cx);
                }
            }))
            .child(div().flex_1().min_w_0().child(self.input.clone()))
            .child(
                Button::new("path-field-choose", "Choose…")
                    .disabled(self.disabled)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.choose(cx))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_folder_is_taken_and_a_dropped_file_stands_for_its_folder() {
        let dir = std::env::temp_dir().join(format!("autopilot-path-field-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("README.md");
        std::fs::write(&file, "x").unwrap();
        assert_eq!(PathField::dropped_folder(&[file.clone(), dir.clone()]), Some(dir.clone()));
        assert_eq!(PathField::dropped_folder(&[file]), Some(dir.clone()));
        assert_eq!(PathField::dropped_folder(&[]), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
