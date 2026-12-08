//! Autopilot's native component library (GPUI).
//!
//! Every native surface builds from these pieces so a button, a pill or a
//! focused field looks and behaves the same everywhere, and matches the web
//! workbench (`DESIGN.md`). Components are builders in GPUI's own style
//! (`Button::new(id, "Approve").primary().pending(busy).on_click(…)`), are
//! controlled (they render the state they are given and report intent through
//! [`events`] handlers), and take every colour from [`theme`].
//!
//! - [`theme`]: colours, radii and the type scale; the only place a colour
//!   literal lives. Built on `autopilot_shared::theme`.
//! - Controls: [`Button`], [`Tabs`], [`Segmented`], [`Collapsible`],
//!   [`SelectableList`], [`TextInput`], [`Select`], [`Checkbox`], [`Chip`].
//! - Display: [`Pill`], [`Tag`], [`Count`], [`Keycap`], [`StatusDot`],
//!   [`StageBadge`], [`CheckRow`] (a check's status row), [`mono`], [`Banner`], [`EmptyNote`], [`Panel`],
//!   [`markdown`], and [`web_preview`] (live HTML, on macOS).
//! - Layout: [`Resizable`] (a sidebar or panel with a draggable edge), [`Dialog`] (a modal over the window), [`Field`] and
//!   [`KeyedList`] (a virtualized list for long, variable-height rows).
//! - Images: [`attachments`] (a draft's images and their strip), [`images`]
//!   (`/api/attachments/:id` read once per id, thumbnails) and
//!   [`ImageViewer`] (the full image over the window).
//! - [`HarnessPicker`]: the harness-instance and model selects every surface
//!   uses, over the app-wide [`HarnessCatalog`].
//! - [`harness`]: window capture and synthetic input for end-to-end checks.
//!
//! Call [`init`] once at startup to register key bindings, and
//! `use autopilot_ui::prelude::*` for the builder traits.

pub mod attachments;
pub mod badge;
pub mod banner;
pub mod button;
pub mod check_row;
pub mod chip;
pub mod choice;
pub mod code_block;
pub mod collapsible;
pub mod dialog;
pub mod diff;
pub mod disclosure;
pub mod empty_note;
pub mod events;
pub mod form;
pub mod harness;
pub mod harness_picker;
pub mod icons;
pub mod image_viewer;
pub mod images;
pub mod keyed_list;
mod clamped;
mod tooltip;
pub use clamped::clamped;
pub use tooltip::tooltip;
pub mod list;
pub mod locale;
pub mod markdown;
pub mod meter;
pub mod motion;
pub mod panel;
pub mod path_field;
pub mod resizable;
pub mod popover;
pub mod ring;
pub mod search;
pub mod select;
pub mod selection;
pub mod status_dot;
pub mod text_input;
pub mod theme;
pub mod web_client;
pub mod web_preview;

pub use badge::{mono, role_label, Count, CountTone, Keycap, Mono, Pill, Tag};
pub use banner::{Banner, BannerKind};
pub use button::{pending_label, Button, ButtonVariant};
pub use check_row::{check_icon, CheckRow};
pub use chip::{Chip, ChipSize, StageBadge};
pub use choice::{ChoiceBuilder, Segmented, Tabs};
pub use code_block::{code_block, code_frame};
pub use collapsible::Collapsible;
pub use dialog::Dialog;
pub use diff::{diff_row, DIFF_ROW_HEIGHT};
pub use disclosure::Disclosure;
pub use empty_note::EmptyNote;
pub use form::{hint_text, section_title, Checkbox, Field};
pub use harness_picker::{HarnessCatalog, HarnessPicker};
pub use image_viewer::ImageViewer;
pub use resizable::Resizable;
pub use keyed_list::KeyedList;
pub use list::SelectableList;
pub use meter::Meter;
pub use panel::{Panel, Surface};
pub use path_field::{FolderPicked, PathField};
pub use ring::Ring;
pub use search::{Palette, PaletteRow, SearchField};
pub use select::Select;
pub use selection::TranscriptSelection;
pub use status_dot::{DotTone, StatusDot};
pub use text_input::{InputEvent, TextInput};
pub use theme::{color, theme, Theme};
pub use web_preview::{web_preview, WebPreview};

pub mod prelude {
    pub use crate::choice::ChoiceBuilder;
}

/// Register the library's key bindings.
pub fn init(cx: &mut gpui::App) {
    cx.bind_keys(text_input::bindings());
    cx.bind_keys(list::bindings(list::CONTEXT));
    cx.bind_keys(image_viewer::bindings());
}
