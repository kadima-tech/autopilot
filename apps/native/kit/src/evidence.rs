use autopilot_chat::{ChatWidget, WidgetCx};
use autopilot_shared::chat::{ChatEntry, WidgetKind};
use autopilot_shared::live_work::{self, EvidenceTileView, LiveWork, Tile};
use autopilot_shared::present::now_seconds;
use autopilot_ui::markdown::WorkstreamTarget;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{icons, Meter, StatusDot};
use gpui::{div, prelude::*, px, AnyElement, App, ClickEvent, FontWeight, SharedString, Window};

const COLUMNS: usize = 2;

/// Tiles that each show how a run or a CI check stands now and open it.
pub struct Evidence;

fn tiles(entry: &ChatEntry) -> Vec<EvidenceTileView> {
    serde_json::from_value(entry.widget_data().data["tiles"].clone()).unwrap_or_default()
}

/// The agent an entry says was started, as it stands now.
pub fn started_work(entry: &ChatEntry) -> Option<LiveWork> {
    let work = &entry.widget.as_ref()?.data["work"];
    serde_json::from_value(work.clone()).ok()
}

/// The workstreams whose state now these entries show.
pub fn shown_work(entries: &[ChatEntry]) -> Vec<String> {
    let of = |entry: &ChatEntry| -> Vec<String> {
        match entry.widget.as_ref().map(|widget| &widget.kind) {
            Some(WidgetKind::Evidence) => tiles(entry).into_iter().map(|view| view.tile.workstream_id).collect(),
            Some(WidgetKind::PlanningAction) => started_work(entry).map(|work| work.agent.workstream_id).into_iter().collect(),
            _ => Vec::new(),
        }
    };
    let mut ids: Vec<String> = entries.iter().flat_map(of).collect();
    ids.sort();
    ids.dedup();
    ids
}

/// The workstreams with a CI tile that can still change. The server reads CI again only when it is asked for.
pub fn unsettled_ci(entries: &[ChatEntry]) -> Vec<String> {
    let now = now_seconds();
    let mut ids: Vec<String> = entries
        .iter()
        .filter(|entry| entry.widget.as_ref().is_some_and(|widget| widget.kind == WidgetKind::Evidence))
        .flat_map(tiles)
        .filter(|view| view.tile.kind == live_work::EvidenceKind::Ci && !live_work::tile(view, now).settled)
        .map(|view| view.tile.workstream_id)
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

impl ChatWidget for Evidence {
    fn kind(&self) -> &'static str {
        "evidence"
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let now = now_seconds();
        let tiles: Vec<AnyElement> = tiles(entry).iter().enumerate().map(|(ix, view)| render_tile(&format!("{}-{ix}", entry.key), live_work::tile(view, now), ctx)).collect();
        let mut tiles = tiles.into_iter().peekable();
        let mut rows = div().flex_1().min_w_0().flex().flex_col().gap(px(8.));
        while tiles.peek().is_some() {
            let row: Vec<AnyElement> = tiles.by_ref().take(COLUMNS).collect();
            let blanks = COLUMNS - row.len();
            rows = rows.child(div().flex().gap(px(8.)).children(row).children((0..blanks).map(|_| div().flex_1().min_w_0())));
        }
        rows.into_any_element()
    }
}

fn render_tile(id: &str, tile: Tile, ctx: &WidgetCx) -> AnyElement {
    let base = theme().base;
    let opens = tile.opens.clone().filter(|_| ctx.links.can_open_workstream());
    let links = ctx.links.clone();
    div()
        .id(SharedString::from(format!("evidence-{id}")))
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(5.))
        .px(px(12.))
        .py(px(9.))
        .rounded(theme().radius())
        .border_1()
        .border_color(color(base.line))
        .bg(color(base.panel))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .child(StatusDot::new(tile.tone.into()))
                .child(div().flex_1().min_w_0().truncate().text_size(text::control()).font_weight(FontWeight::SEMIBOLD).text_color(color(base.text)).child(tile.title))
                .when(opens.is_some(), |el| el.child(icons::line("chevron-right", 12., base.faint))),
        )
        .child(div().text_size(text::small()).text_color(color(theme().tone(tile.tone))).child(tile.line))
        .children(tile.progress.filter(|(_, total)| *total > 0).map(|(over, total)| Meter::new(over as f64 / total as f64).width(px(96.)).height(px(3.)).tone(tile.tone)))
        .when_some(opens, |el, (workstream, tab)| {
            let target = WorkstreamTarget { id: workstream, tab: tab.map(str::to_owned), focus: None };
            el.cursor_pointer()
                .tab_index(0)
                .hover(move |el| el.border_color(color(base.dim)))
                .focus(move |el| el.border_color(color(base.accent)))
                .on_click(move |_: &ClickEvent, _, cx| links.open_workstream_at(&target, cx))
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_shared::chat::{ChatEntryKind, ChatWidgetData};
    use serde_json::{json, Value};

    fn widget(kind: WidgetKind, data: Value) -> ChatEntry {
        ChatEntry { kind: ChatEntryKind::Widget, widget: Some(ChatWidgetData { kind, data }), ..Default::default() }
    }

    fn tile(kind: &str, id: &str) -> Value {
        json!({ "tile": { "kind": kind, "workstreamId": id, "check": null, "label": null }, "work": null })
    }

    #[test]
    fn the_conversation_names_the_work_it_shows_once() {
        let agent = json!({
            "workstreamId": "ws_3", "kind": "work", "role": "Engineering", "title": "Build", "status": "running", "runId": null, "turnId": null,
            "state": "running", "adapter": null, "model": null, "runtimeId": null, "computer": null, "startedAt": null, "finishedAt": null,
            "previous": [], "next": [], "refusesMessages": null, "steps": []
        });
        let entries = [
            widget(WidgetKind::Evidence, json!({ "tiles": [tile("run", "ws_2"), tile("ci", "ws_1"), tile("run", "ws_1")] })),
            widget(WidgetKind::PlanningAction, json!({ "kind": "outcome", "work": { "agent": agent, "ci": null, "needsAction": false } })),
            widget(WidgetKind::PlanningAction, json!({ "kind": "proposal" })),
        ];
        assert_eq!(shown_work(&entries), ["ws_1", "ws_2", "ws_3"]);
    }
}
