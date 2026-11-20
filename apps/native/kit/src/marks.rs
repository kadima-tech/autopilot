//! State and identity at a glance: a [`StateMark`] drawn as its glyph (with
//! or without its label) and a forge's own mark. The workstream header, the
//! selector rows, the branch CI inspector and the project's default-branch CI
//! draw state through these, so one state reads the same everywhere.

use autopilot_shared::present::{Forge, StateMark};
use autopilot_ui::theme::{color, text, theme};
use gpui::{div, prelude::*, px, svg, Div, FontWeight, Svg};

/// The asset paths of the forge marks the app serves (`AssetSource`).
pub const GITHUB_ICON: &str = "icons/github.svg";
pub const GITLAB_ICON: &str = "icons/gitlab.svg";
pub const BRANCH_ICON: &str = "icons/branch.svg";

/// A forge's mark, in the faint text colour: GitHub's and GitLab's own,
/// a branch for anything else.
pub fn forge_mark(forge: Forge, size: f32) -> Svg {
    let path = match forge {
        Forge::GitHub => GITHUB_ICON,
        Forge::GitLab => GITLAB_ICON,
        Forge::Other => BRANCH_ICON,
    };
    svg()
        .path(path)
        .flex_none()
        .size(px(size))
        .text_color(color(theme().base.dim))
}

/// The glyph alone, in its tone. Its shape carries the state, so it never
/// relies on colour; callers put the label in a tooltip or beside it.
pub fn state_glyph(mark: &StateMark) -> Div {
    div()
        .flex_none()
        .text_size(text::small())
        .text_color(color(theme().tone(mark.tone)))
        .child(mark.glyph)
}

/// The glyph and its label: "◆ Failed".
pub fn state_label(mark: &StateMark) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(5.))
        .whitespace_nowrap()
        .text_size(text::small())
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color(theme().tone(mark.tone)))
        .child(mark.glyph)
        .child(mark.label.clone())
}

/// A labelled mark after a faint name saying what it is: "CI ◆ Failed".
pub fn named_state(name: &'static str, mark: &StateMark) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(
            div()
                .text_size(text::small())
                .text_color(color(theme().base.faint))
                .child(name),
        )
        .child(state_label(mark))
}
