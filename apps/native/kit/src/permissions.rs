//! A workstream type's read and write permissions as a matrix, one rendering for Settings (editable) and the workflows view (read only).

use autopilot_shared::workstream_permissions::{
    areas, default_of, effective, read_only_note, source_note, summary, PermissionAccess, PermissionArea, WorkstreamKind,
    WorkstreamPermissions,
};

use autopilot_ui::events::ClickHandler;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, Chip};
use gpui::{div, prelude::*, px, AnyElement, FontWeight, SharedString};

#[derive(Clone, Copy)]
pub struct Editing<'a> {
    pub toggle: &'a dyn Fn(PermissionArea, PermissionAccess) -> ClickHandler,
    pub switch_default: &'a dyn Fn() -> ClickHandler,
}

fn cell(kind: WorkstreamKind, area: PermissionArea, access: PermissionAccess, settings: &WorkstreamPermissions, editing: Option<Editing>) -> AnyElement {
    let base = theme().base;
    let allowed = effective(settings, kind, area, access);
    let chip = Chip::new(if allowed { "Allowed" } else { "Denied" }).small().dot(if allowed { base.green } else { base.red }).active(allowed);
    let chip = match editing {
        Some(editing) => {
            let handler = (editing.toggle)(area, access);
            chip.on_click(SharedString::from(format!("permission-{}-{}-{}", kind.as_str(), area.as_str(), access.as_str())), move |event, window, cx| handler(event, window, cx))
        }
        None => chip,
    };
    div()
        .w(px(150.))
        .flex()
        .items_center()
        .gap(px(6.))
        .child(chip)
        .child(div().text_size(text::small()).text_color(color(base.faint)).child(source_note(settings, kind, area, access)))
        .into_any_element()
}

/// Every area of one type with its read and write setting; `editing` makes the settings buttons.
pub fn matrix(kind: WorkstreamKind, settings: &WorkstreamPermissions, editing: Option<Editing>) -> AnyElement {
    let base = theme().base;
    let default = default_of(settings, kind);
    let mut head = div().flex().items_center().gap(px(10.)).child(
        div().flex_1().min_w_0().flex().flex_col().child(div().font_weight(FontWeight::SEMIBOLD).child(kind.label())).child(hint_text(summary(settings, kind))),
    );
    head = head.child(match editing {
        Some(editing) => {
            let handler = (editing.switch_default)();
            Chip::new(default.label())
                .small()
                .active(!default.allowed())
                .on_click(SharedString::from(format!("permission-default-{}", kind.as_str())), move |event, window, cx| handler(event, window, cx))
                .into_any_element()
        }
        None => Chip::new(default.label()).small().quiet().into_any_element(),
    });
    let mut card = div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(12.))
        .rounded(px(6.))
        .border_1()
        .border_color(color(base.line))
        .bg(color(base.panel))
        .child(head);
    for &area in areas() {
        card = card.child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().text_size(text::control()).child(area.label()))
                        .child(hint_text(area.summary())),
                )
                .child(div().flex().gap(px(8.)).children(PermissionAccess::ALL.iter().map(|&access| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(div().text_size(text::small()).text_color(color(base.dim)).child(access.label()))
                        .child(cell(kind, area, access, settings, editing))
                }))),
        );
    }
    if let Some(note) = read_only_note(kind) {
        card = card.child(hint_text(note));
    }
    card.into_any_element()
}

/// One line per area for a narrow panel: the area, then its read and write as dots.
pub fn compact(kind: WorkstreamKind, settings: &WorkstreamPermissions) -> AnyElement {
    let base = theme().base;
    let mut column = div().flex().flex_col().gap(px(5.)).child(hint_text(summary(settings, kind)));
    for &area in areas() {
        column = column.child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(div().flex_1().min_w_0().text_size(text::control()).child(area.label()))
                .children(PermissionAccess::ALL.iter().map(|&access| {
                    let allowed = effective(settings, kind, area, access);
                    Chip::new(access.label()).small().dot(if allowed { base.green } else { base.red }).active(allowed)
                })),
        );
    }
    if let Some(note) = read_only_note(kind) {
        column = column.child(hint_text(note));
    }
    column.into_any_element()
}
