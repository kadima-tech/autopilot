//! How the Engineering view marks a workstream: its selector row (where its
//! branch stands, and which step of the workflow it is) and the header's
//! chain of hand-offs. Free functions, so a fixture draws exactly what the
//! view draws (`examples/workstream_kinds.rs`).

use autopilot_kit::sidebar::Row;
use autopilot_shared::api::{Workstream, WorkstreamLink};
use autopilot_shared::branch::{branch_state, kind_badge, link_label, BranchMarks};
use autopilot_shared::ci;
use autopilot_shared::present::{self, GroupKey, SidebarRow, Tone};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::Button;
use gpui::{div, prelude::*, px, AnyElement, App, FontWeight, Window};
use std::rc::Rc;

/// One selector row: where its branch stands as the leading glyph (merge
/// conflicts, ready to merge, CI failing, no branch…), then the workstream's
/// title and a short line led by its step's tag (none for engineering). The
/// state's words and the full status are on hover.
pub fn sidebar_row(key: GroupKey, row: &SidebarRow<'_>, project: &dyn Fn(&str) -> String) -> Row {
    let ws = row.workstream;
    let mut state = branch_state(ws).mark();
    if let Some(item) = row.attention {
        state.tone = if item.severity == "urgent" { Tone::Red } else { Tone::Amber };
    }
    let short = match key {
        GroupKey::NeedsAction => ws.title.clone(),
        _ => project(&ws.project_id),
    };
    // The CI's own words, with the read's age when it is old, so a stale result never reads as live.
    let ci = ci::observed_mark(ws.ci.as_ref(), present::now_seconds());
    let detail = format!("{} · CI: {} · {}", state.label, ci.label, row.sub(key, project));
    Row {
        title: row.title().to_owned().into(),
        sub: short.into(),
        dot: None,
        state: Some(state),
        detail: Some(detail.into()),
        tag: kind_badge(ws).map(Into::into),
    }
}

/// Where `ws` sits in the workflow it follows: the steps that handed control
/// to it, its own, and the ones it handed control to, each a button that
/// opens that workstream. `listed` finds a linked workstream to name it.
/// Nothing for a workstream with no hand-offs, so plain engineering work
/// looks as it always has.
pub fn chain_line<'a>(
    ws: &Workstream,
    listed: impl Fn(&str) -> Option<&'a Workstream>,
    on_open: impl Fn(String, &mut Window, &mut App) + 'static,
) -> Option<AnyElement> {
    if ws.previous.is_empty() && ws.next.is_empty() {
        return None;
    }
    let faint = theme().base.faint;
    let on_open = Rc::new(on_open);
    let step = |ix: usize, link: &WorkstreamLink, incoming: bool| {
        let other = listed(&link.workstream_id);
        let kind = other.map_or("Workstream", |other| other.kind().label());
        let title = other.map_or("not listed", |other| other.title.as_str());
        let (id, on_open) = (link.workstream_id.clone(), on_open.clone());
        Button::new(("chain-step", ix), format!("{} {kind}: {title}", link_label(&link.relation, incoming)))
            .on_click(move |_, window, cx| on_open(id.clone(), window, cx))
            .into_any_element()
    };
    let arrow = || div().text_color(color(faint)).child("→").into_any_element();
    let mut items: Vec<AnyElement> = Vec::new();
    for (ix, link) in ws.previous.iter().enumerate() {
        items.push(step(ix, link, true));
        items.push(arrow());
    }
    items.push(div().font_weight(FontWeight::SEMIBOLD).child(ws.kind().label()).into_any_element());
    for (ix, link) in ws.next.iter().enumerate() {
        items.push(arrow());
        items.push(step(ws.previous.len() + ix, link, false));
    }
    Some(div().flex().flex_wrap().items_center().gap(px(6.)).text_size(text::small()).children(items).into_any_element())
}
