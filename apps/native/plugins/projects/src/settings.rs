//! A project's Settings: the pages grouped by what they affect, in a side
//! list (a strip when the pane is narrow), and the selected page under a
//! header that names what it changes and whom a change reaches. Which page
//! sits in which group is `autopilot_shared::projects::sections`.

use super::detail::{fact, rules_tab, skills_tab};
use super::{empty, panel, prose, ProjectsScreen};
use autopilot_shared::panel_sizes::{panels, Edge};
use autopilot_ui::resizable::{self, Resizable};
use autopilot_shared::api::Project;
use autopilot_shared::projects::sections::{self, ProjectPage};
use autopilot_shared::projects::{description, source_label, DetailTab, Stage};
use autopilot_ui::prelude::*;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Button, Keycap, Tabs, Tag};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, Window};

/// Below this pane width the side list becomes a strip above the page.
const SIDE_LIST_MIN: f32 = 760.;

impl ProjectsScreen {
    pub(super) fn render_settings(
        &mut self,
        project: &Project,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let groups = sections::settings_pages(&self.tabs);
        let pages: Vec<ProjectPage> = groups.iter().flat_map(|(_, pages)| pages.clone()).collect();
        if self.settings_focus.len() != pages.len() {
            self.settings_focus = pages.iter().map(|_| cx.focus_handle()).collect();
        }
        let selected = pages.iter().position(|page| *page == self.tab).unwrap_or(0);
        let labels: Vec<String> = pages.iter().map(|page| self.page_label(*page, project, cx)).collect();
        let list = resizable::width(&panels::PROJECTS_LIST, cx);
        let narrow = f32::from(window.viewport_size().width) - list < SIDE_LIST_MIN;

        let mut nav = Tabs::new("project-settings-nav")
            .items(labels)
            .keyboard_focus(self.settings_focus.clone())
            .selected(selected)
            .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                if let Some(page) = pages.get(*ix).copied() {
                    this.set_tab(page, cx);
                }
            }));
        if narrow {
            nav = nav.scrollable(self.settings_scroll.clone());
        } else {
            nav = nav.vertical();
            let mut first = 0;
            for (group, pages) in &groups {
                nav = nav.heading(first, group.label());
                first += pages.len();
            }
        }

        let page = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(page_header(self.tab))
            .child(self.render_page(project, window, cx));

        if narrow {
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .min_w_0()
                .child(div().flex().min_w_0().child(nav))
                .child(page)
                .into_any_element()
        } else {
            div()
                .flex()
                .items_start()
                .gap(px(18.))
                .min_w_0()
                .child(Resizable::new(
                    panels::PROJECTS_SETTINGS_NAV,
                    Edge::Right,
                    div().pr(px(6.)).child(nav),
                ))
                .child(page)
                .into_any_element()
        }
    }

    /// A page's name in the list, with how many it holds where that is known.
    fn page_label(&self, page: ProjectPage, project: &Project, cx: &mut Context<Self>) -> String {
        let count = match page.tab() {
            Some(DetailTab::Environments) => {
                self.environments.as_ref().map(|ledger| ledger.environments.len())
            }
            Some(DetailTab::Repositories) => Some(project.repositories.len()),
            Some(DetailTab::Harnesses) => Some(self.harness_assigned(project, cx)),
            Some(DetailTab::Integrations) => {
                Some(self.providers.len() + project.integrations.len())
            }
            _ => None,
        };
        match count {
            Some(count) => format!("{}  {count}", page.label()),
            None => page.label().to_owned(),
        }
    }

    fn render_page(
        &mut self,
        project: &Project,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.tab {
            ProjectPage::General => self.general_page(project, cx),
            ProjectPage::Tab(tab) => match tab {
                DetailTab::Environments => self.environments_tab(project, window, cx),
                DetailTab::Routing => self.routing_tab(project, cx),
                DetailTab::Repositories => self.repositories_tab(project, cx),
                DetailTab::Harnesses => self.harnesses_tab(project, window, cx),
                DetailTab::Integrations => self.integrations_tab(project, window, cx),
                DetailTab::Agents => self.agents_tab(project, cx),
                DetailTab::Vault => self.vault_tab(project, cx),
                DetailTab::Rules => rules_tab(project),
                DetailTab::Skills => skills_tab(),
                // Not settings: the area strip shows them.
                DetailTab::Overview | DetailTab::Design => div().into_any_element(),
            },
        }
    }

    /// The Vault page for `project`, created once per opened project.
    fn vault_tab(&mut self, project: &Project, cx: &mut Context<Self>) -> AnyElement {
        if let Some((id, page)) = &self.vault {
            if *id == project.id {
                let (page, project) = (page.clone(), project.clone());
                page.update(cx, |page, cx| page.set_project(project, cx));
                return page.into_any_element();
            }
        }
        let (client, owned) = (self.client.clone(), project.clone());
        let page = cx.new(|cx| super::vault::VaultPage::new(client, owned, cx));
        self.vault = Some((project.id.clone(), page.clone()));
        page.into_any_element()
    }

    /// The project's own details and its place in the list. Name,
    /// description and stage are edited in the project details dialog, the
    /// one editor for them.
    fn general_page(&mut self, project: &Project, cx: &mut Context<Self>) -> AnyElement {
        let order: Vec<&str> = self.projects.iter().map(|p| p.id.as_str()).collect();
        let position = order.iter().position(|id| *id == project.id).unwrap_or(0);
        let (edit, left, right) = (project.id.clone(), project.id.clone(), project.id.clone());
        let busy = self.reorder.busy;
        let details = panel(
            "Details",
            None,
            vec![Button::new("project-edit-details", "Edit details")
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.show_dialog(super::DialogMode::Details(edit.clone()), window, cx)
                }))
                .into_any_element()],
        )
        .child(
            div()
                .text_size(text::heading())
                .font_weight(FontWeight::SEMIBOLD)
                .child(project.name.clone()),
        )
        .child(match description(project) {
            Some(text_) => prose(text_.to_owned()),
            None => empty("No description yet. Edit details to say what this project is for."),
        })
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(14.))
                .child(fact("Stage", Stage::of(project).label()))
                .child(fact("Organisation", project.organization_label().to_owned()))
                .child(fact("Source", source_label(project))),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(14.))
                .child(fact(
                    "Workspaces",
                    format!(
                        "{} open · {} total",
                        project.open_workspaces, project.total_workspaces
                    ),
                ))
                .child(fact(
                    "Configuration keys",
                    match project.configuration.len() {
                        0 => "None yet".to_owned(),
                        n => n.to_string(),
                    },
                )),
        );
        let place = panel("Place in the list", None, Vec::new())
            .child(prose(
                "Where this project sits in the sidebar and the portfolio.",
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .child(fact(
                        "Position",
                        format!("{} of {}", position + 1, order.len()),
                    ))
                    .child(
                        Button::new("project-move-left", "‹ Earlier")
                            .disabled(position == 0)
                            .pending(busy)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.move_project(left.clone(), -1, cx)
                            })),
                    )
                    .child(
                        Button::new("project-move-right", "Later ›")
                            .disabled(position + 1 >= order.len())
                            .pending(busy)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.move_project(right.clone(), 1, cx)
                            })),
                    )
                    .child(Keycap::new("⌥←"))
                    .child(Keycap::new("⌥→")),
            )
            .children(self.reorder.banners());
        let applications = self.applications_panel(project, cx);
        let desktop = self.virtual_desktop_panel(project, cx);
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(details)
            .child(applications)
            .child(desktop)
            .child(place)
            .into_any_element()
    }
}

/// A settings page's title, what it changes, and whom a change reaches.
fn page_header(page: ProjectPage) -> AnyElement {
    let base = theme().base;
    let scope = page.scope();
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(page.label()),
                )
                .child(Tag::new(format!("Scope: {}", scope.label()))),
        )
        .child(
            div()
                .text_size(text::control())
                .text_color(color(base.dim))
                .child(page.summary()),
        )
        .child(
            div()
                .text_size(text::small())
                .text_color(color(base.faint))
                .child(scope.explain()),
        )
        .into_any_element()
}
