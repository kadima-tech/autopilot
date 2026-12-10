use autopilot_kit::sidebar::Row;
use autopilot_shared::api::{Workstream, WorkstreamLink};
use autopilot_shared::branch::{branch_state, kind_badge, link_label, BranchMarks};
use autopilot_shared::ci;
use autopilot_shared::present::{self, GroupKey, SidebarRow, Tone};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::Button;
use gpui::{div, prelude::*, px, AnyElement, App, FontWeight, Window};
use std::rc::Rc;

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

/// The linked workstream's title, else its id; an id the control plane no longer returns is said so.
pub fn step_name(id: &str, other: Option<&Workstream>) -> String {
    match other {
        Some(other) if !other.title.trim().is_empty() => other.title.clone(),
        Some(_) => id.to_owned(),
        None => format!("{id} (no longer available)"),
    }
}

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
        let name = step_name(&link.workstream_id, other);
        let (id, on_open) = (link.workstream_id.clone(), on_open.clone());
        Button::new(("chain-step", ix), format!("{} {kind}: {name}", link_label(&link.relation, incoming)))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(id: &str, title: &str, archived: bool) -> Workstream {
        Workstream { id: id.into(), title: title.into(), archived, ..Default::default() }
    }

    #[test]
    fn archived_and_continued_workstreams_are_named_by_title() {
        assert_eq!(step_name("ws_a", Some(&ws("ws_a", "Old run", true))), "Old run");
        assert_eq!(step_name("ws_c", Some(&ws("ws_c", "Continued run", false))), "Continued run");
    }

    #[test]
    fn an_untitled_workstream_shows_its_id_and_a_missing_one_says_so() {
        assert_eq!(step_name("ws_x", Some(&ws("ws_x", " ", false))), "ws_x");
        assert_eq!(step_name("ws_y", None), "ws_y (no longer available)");
    }
}
