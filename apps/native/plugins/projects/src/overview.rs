//! The portfolio: title and summary, stage filters, search, and the
//! projects as cards grouped by stage (`ProjectsOverview.tsx`); a card dragged
//! onto another of its stage reorders them ([`super::reorder`]).

use super::ProjectsScreen;
use autopilot_shared::panel_sizes::panels;
use autopilot_ui::resizable;
use autopilot_shared::api::Project;
use autopilot_shared::present::now_seconds;
use autopilot_shared::projects::{
    card_activity, card_repositories, description, filter_portfolio, stage_counts, stage_groups,
    Portfolio, Stage,
};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Button, Chip, Count, StageBadge};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, SharedString, Window,
};

/// `.project-card-grid`: `repeat(auto-fill, minmax(275px, 1fr))`.
const CARD_MIN: f32 = 275.;
const CARD_GAP: f32 = 10.;
const PAGE_PADDING: f32 = 18.;

pub fn card_columns(width: f32) -> usize {
    let usable = (width - 2. * PAGE_PADDING).max(CARD_MIN);
    (((usable + CARD_GAP) / (CARD_MIN + CARD_GAP)).floor() as usize).max(1)
}

impl ProjectsScreen {
    pub(super) fn render_overview(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let summary = Portfolio::of(&self.projects);
        let query = self.query.read(cx).text().to_owned();
        let filtered = filter_portfolio(&self.projects, &query, self.stage);
        let columns = card_columns(
            f32::from(window.viewport_size().width)
                - resizable::width(&panels::PROJECTS_LIST, cx),
        );
        if !cx.has_active_drag() {
            self.dragging = None;
        }

        let head = div()
            .flex()
            .flex_wrap()
            .items_end()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_size(px(10.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(base.faint))
                            .child("PORTFOLIO"),
                    )
                    .child(
                        div()
                            .text_size(px(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Projects"),
                    )
                    .child(
                        div()
                            .text_size(text::mono())
                            .text_color(color(base.faint))
                            .child(summary.subtitle()),
                    ),
            )
            .child(div().flex_1())
            .child(div().w(px(260.)).child(self.query.clone()))
            .child(
                Button::new("projects-import", "Import from Conductor")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.show_import(cx))),
            )
            .child(
                Button::new("projects-new", "+ New project")
                    .primary()
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.show_dialog(super::DialogMode::Create, window, cx)
                    })),
            );

        let figures = div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .child(Chip::new("repositories").figure(summary.repositories.to_string()))
            .child(Chip::new("active workstreams").figure(summary.active_workstreams.to_string()))
            .child(Chip::new("planning tasks").figure(summary.planning_tasks.to_string()));

        let mut filters = vec![Chip::new("All")
            .count(self.projects.len())
            .active(self.stage.is_none())
            .on_click(
                "stage-all",
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.stage = None;
                    cx.notify();
                }),
            )
            .into_any_element()];
        for (stage, count) in stage_counts(&self.projects) {
            filters.push(
                Chip::new(stage.label())
                    .dot(theme().stage(stage.key()).dot)
                    .count(count)
                    .active(self.stage == Some(stage))
                    .on_click(
                        SharedString::from(format!("stage-{}", stage.key())),
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.stage = Some(stage);
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
            );
        }

        let body = if self.projects.is_empty() {
            empty_state(
                "No projects yet.",
                "Create a project to collect its repositories, planning tasks, harnesses and rules in one place.",
                Button::new("projects-empty-new", "+ New project")
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.show_dialog(super::DialogMode::Create, window, cx)
                    }))
                    .into_any_element(),
            )
        } else if filtered.is_empty() {
            empty_state(
                "No projects match this view.",
                "Clear the search or choose another stage.",
                Button::new("projects-clear", "Clear filters")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.stage = None;
                        this.query.update(cx, |input, cx| input.clear(cx));
                        cx.notify();
                    }))
                    .into_any_element(),
            )
        } else {
            let now = now_seconds();
            div()
                .flex()
                .flex_col()
                .gap(px(20.))
                .children(
                    stage_groups(&filtered)
                        .into_iter()
                        .map(|(stage, projects)| {
                            let cards: Vec<AnyElement> = projects
                                .iter()
                                .map(|project| self.card(project, now, cx))
                                .collect();
                            stage_group(stage, cards, columns)
                        }),
                )
                .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .px(px(PAGE_PADDING))
            .pt(px(16.))
            .pb(px(22.))
            .child(head)
            .child(figures)
            .child(div().flex().flex_wrap().gap(px(5.)).children(filters))
            .children(self.reorder.banners())
            .child(body)
            .into_any_element()
    }

    fn card(&self, project: &Project, now: i64, cx: &mut Context<Self>) -> AnyElement {
        let theme = theme();
        let base = theme.base;
        let stage = Stage::of(project);
        let (repos, more) = card_repositories(project);
        let id = project.id.clone();
        let metric = |value: i64, label: &'static str| {
            div()
                .flex()
                .gap(px(3.))
                .child(
                    div()
                        .text_color(color(base.text))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(value.to_string()),
                )
                .child(label)
        };
        let card = div()
            .id(SharedString::from(format!("project-card-{}", project.id)))
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(13.))
            .pt(px(12.))
            .pb(px(10.))
            .rounded(px(9.))
            .border_1()
            .border_color(color(base.line))
            .when(stage == Stage::Concept, |el| el.border_dashed())
            .when(stage == Stage::Archived, |el| el.opacity(0.72))
            .bg(color(base.panel_2))
            .cursor_pointer()
            .hover(move |el| {
                el.border_color(color(theme.hover_border))
                    .bg(color(base.panel_3))
            })
            .on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| this.open_project(id.clone(), cx)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(StageBadge::new(stage.key(), stage.label()))
                    .child(div().flex_1())
                    .child(
                        div()
                            .max_w(px(130.))
                            .truncate()
                            .text_size(px(10.))
                            .text_color(color(base.faint))
                            .child(project.organization_label().to_owned()),
                    ),
            )
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(project.name.clone()),
            )
            .child(
                autopilot_ui::clamped(
                    description(project)
                        .unwrap_or("No description yet — open the project to add one."),
                    2,
                )
                .h(px(34.))
                .text_size(text::mono())
                .line_height(px(17.))
                .text_color(color(base.dim)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(4.))
                    .min_h(px(19.))
                    .when(repos.is_empty(), |el| {
                        el.child(Chip::new("No repositories").small().quiet().dashed())
                    })
                    .children(
                        repos
                            .iter()
                            .map(|repo| Chip::new(repo.name.clone()).small()),
                    )
                    .when(more > 0, |el| {
                        el.child(Chip::new(format!("+{more}")).small().quiet())
                    }),
            )
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .text_size(px(10.))
                    .text_color(color(base.faint))
                    .child(metric(project.repository_total(), "repos"))
                    .child(metric(project.task_count.unwrap_or(0), "tasks"))
                    .child(metric(project.active_workstreams, "active")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .pt(px(6.))
                    .border_t_1()
                    .border_color(color(base.line_soft))
                    .text_size(px(10.))
                    .text_color(color(base.faint))
                    .child(card_activity(project, now))
                    .child(div().flex_1())
                    .child(div().text_color(color(base.dim)).child("Open ›")),
            );
        self.reorderable(card, project, cx).into_any_element()
    }
}

fn stage_group(stage: Stage, cards: Vec<AnyElement>, columns: usize) -> AnyElement {
    let base = theme().base;
    let count = cards.len();
    div()
        .flex()
        .flex_col()
        .gap(px(9.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .child(
                    div()
                        .size(px(7.))
                        .rounded(px(999.))
                        .bg(color(theme().stage(stage.key()).dot)),
                )
                .child(
                    div()
                        .text_size(text::heading())
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(stage.label()),
                )
                .child(Count::new(count))
                .child(
                    div()
                        .text_size(text::badge())
                        .text_color(color(base.faint))
                        .child(stage.hint()),
                ),
        )
        .child(
            div()
                .grid()
                .grid_cols(columns as u16)
                .gap(px(CARD_GAP))
                .children(cards),
        )
        .into_any_element()
}

fn empty_state(title: &'static str, hint: &'static str, action: AnyElement) -> AnyElement {
    let base = theme().base;
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .p(px(18.))
        .rounded(px(9.))
        .border_1()
        .border_dashed()
        .border_color(color(base.line))
        .text_size(text::control())
        .text_color(color(base.dim))
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(title)
                .child(div().text_color(color(base.faint)).child(hint)),
        )
        .child(action)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::card_columns;

    #[test]
    fn the_grid_fits_as_many_275px_cards_as_the_width_allows() {
        assert_eq!(card_columns(200.), 1);
        assert_eq!(card_columns(36. + 275.), 1);
        assert_eq!(card_columns(36. + 275. * 2. + 10.), 2);
        assert_eq!(card_columns(1320.), 4);
    }
}
