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

/// The linked workstream's title, else its id; never a sentence about it being missing.
pub fn step_name(id: &str, other: Option<&Workstream>) -> String {
    match other {
        Some(other) if !other.title.trim().is_empty() => other.title.clone(),
        _ => id.to_owned(),
    }
}

/// The one statement shown when a chain links workstreams the control plane no longer returns.
pub const UNRESOLVED_NOTE: &str = "Some linked workstreams could not be found; their ids are shown.";

/// `(label, resolved)` for each previous link then each next link of `ws`.
pub fn step_labels<'a>(ws: &Workstream, listed: impl Fn(&str) -> Option<&'a Workstream>) -> Vec<(String, bool)> {
    let label = |link: &WorkstreamLink, incoming: bool| {
        let other = listed(&link.workstream_id);
        let kind = other.map_or("Workstream", |other| other.kind().label());
        (format!("{} {kind}: {}", link_label(&link.relation, incoming), step_name(&link.workstream_id, other)), other.is_some())
    };
    let before = ws.previous.iter().map(|link| label(link, true));
    before.chain(ws.next.iter().map(|link| label(link, false))).collect()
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
    let labels = step_labels(ws, &listed);
    let unresolved = labels.iter().any(|(_, resolved)| !resolved);
    let step = |ix: usize, link: &WorkstreamLink| {
        let (id, on_open) = (link.workstream_id.clone(), on_open.clone());
        Button::new(("chain-step", ix), labels[ix].0.clone())
            .on_click(move |_, window, cx| on_open(id.clone(), window, cx))
            .into_any_element()
    };
    let arrow = || div().text_color(color(faint)).child("→").into_any_element();
    let mut items: Vec<AnyElement> = Vec::new();
    for (ix, link) in ws.previous.iter().enumerate() {
        items.push(step(ix, link));
        items.push(arrow());
    }
    items.push(div().font_weight(FontWeight::SEMIBOLD).child(ws.kind().label()).into_any_element());
    for (ix, link) in ws.next.iter().enumerate() {
        items.push(arrow());
        items.push(step(ws.previous.len() + ix, link));
    }
    let row = div().flex().flex_wrap().items_center().gap(px(6.)).text_size(text::small()).children(items);
    Some(div().flex().flex_col().gap(px(4.)).child(row).children(unresolved.then(|| div().text_size(text::small()).text_color(color(faint)).child(UNRESOLVED_NOTE))).into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(id: &str, title: &str, archived: bool) -> Workstream {
        Workstream { id: id.into(), title: title.into(), archived, ..Default::default() }
    }

    fn link(id: &str, relation: &str) -> WorkstreamLink {
        WorkstreamLink { workstream_id: id.into(), relation: relation.into() }
    }

    #[test]
    fn archived_and_continued_workstreams_are_named_through_the_lookup() {
        let archived = ws("ws_old", "Old run", true);
        let continued = ws("ws_next", "Continued run", false);
        let all = [archived, continued];
        let listed = |id: &str| all.iter().find(|ws| ws.id == id);
        let mut review = ws("ws_now", "Review", false);
        review.previous = vec![link("ws_old", "return")];
        review.next = vec![link("ws_next", "continue")];
        let labels = step_labels(&review, listed);
        assert_eq!(labels[0], ("Returned by Work: Old run".replace("Work", all[0].kind().label()), true));
        assert_eq!(labels[1], (format!("Continued in {}: Continued run", all[1].kind().label()), true));
    }

    #[test]
    fn unresolved_steps_keep_their_ids_without_repeating_a_sentence() {
        let mut review = ws("ws_now", "Review", false);
        review.previous = vec![link("ws_a", "return"), link("ws_b", "return")];
        let labels = step_labels(&review, |_| None);
        assert_eq!(labels[0], ("Returned by Workstream: ws_a".to_owned(), false));
        assert_eq!(labels[1], ("Returned by Workstream: ws_b".to_owned(), false));
        assert_eq!(step_name("ws_x", Some(&ws("ws_x", " ", false))), "ws_x");
    }
}
