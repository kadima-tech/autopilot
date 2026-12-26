use crate::screen::{ReadDiff, RequestsScreen};
use autopilot_chat::widgets::{investigation_details, option_body};
use autopilot_kit::cards::{card, dim, hint, proposal_details, title};
use autopilot_shared::chat::choice::DiscoveryChoice;
use autopilot_shared::chat::config::{ConfigurationRequestView, ConfigurationScope};
use autopilot_shared::investigate::{reach_at, reach_index, reach_options};
use autopilot_shared::pending::{PendingKind, Request};
use autopilot_shared::planning::{action_kind, action_title, draft_parts};
use autopilot_shared::present::initials;
use autopilot_shared::request_page::{condensed_line, design_choices, design_text, preview_warning};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{code_block, code_frame, diff_row, icons, markdown, Banner, Field, Select, Tag};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, SharedString};

fn prose(parts: Vec<AnyElement>) -> AnyElement {
    div().flex().flex_col().gap(px(8.)).line_height(px(20.)).children(parts).into_any_element()
}

impl RequestsScreen {
    pub(crate) fn identity(&self, request: &Request) -> AnyElement {
        let base = theme().base;
        let (badge, tone) = request.badge();
        let tint = theme().tone(tone);
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex_none()
                    .size(px(26.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(color(base.panel_3))
                    .text_size(text::small())
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(initials(&request.project_name)),
            )
            .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(request.project_name.clone()))
            .children(request.links.ticket_identifier.clone().map(|ticket| {
                div().flex().items_center().gap(px(6.)).child(icons::line("chevron-right", 11., base.faint)).child(dim(ticket).text_size(text::small()))
            }))
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(9.))
                    .py(px(3.))
                    .rounded_full()
                    .border_1()
                    .border_color(color(base.line))
                    .text_size(text::small())
                    .text_color(color(tint))
                    .child(icons::line(autopilot_shared::pending::icon(request.kind), 12., tint))
                    .child(badge),
            )
            .into_any_element()
    }

    pub(crate) fn introduction(&self, request: &Request) -> AnyElement {
        let base = theme().base;
        let own = matches!(request.kind, Some(PendingKind::Approval | PendingKind::Failure));
        let said = if own { String::new() } else { request.detail.clone() };
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(div().text_size(px(22.)).line_height(px(28.)).font_weight(FontWeight::SEMIBOLD).child(request.title.clone()))
            .when(!said.trim().is_empty(), |el| {
                el.child(div().text_color(color(base.dim)).child(prose(markdown::render(&said, &format!("request-{}", request.id), &self.links))))
            })
            .into_any_element()
    }

    pub(crate) fn proof(&self, request: &Request, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if let Some(asked) = request.investigation() {
            return self.investigation(investigation_details(&asked), asked.has_reach, cx);
        }
        if let Some(choice) = request.choice() {
            return self.choice(&choice, cx);
        }
        match request.kind {
            Some(PendingKind::Review | PendingKind::ReadyToMerge) => self.reviewed(request, cx),
            Some(PendingKind::Proposal | PendingKind::Refinement) => vec![self.proposal(request)],
            Some(PendingKind::Setting) => request.setting().map(|setting| self.setting(&setting, cx)).into_iter().collect(),
            Some(PendingKind::Design) => self.design_proof(cx),
            Some(PendingKind::Approval | PendingKind::Failure) if !request.detail.trim().is_empty() => vec![code_block(request.detail.clone()).into_any_element()],
            _ => Vec::new(),
        }
    }

    fn investigation(&self, details: Vec<AnyElement>, has_reach: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = vec![card().children(details).into_any_element()];
        if has_reach {
            let select = Select::new("reach").compact().options(reach_options()).selected(Some(reach_index(self.draft().reach)));
            let pick = cx.listener(|this, ix: &usize, _, cx| {
                let reach = reach_at(*ix);
                this.edit_draft(|draft| draft.reach = reach, cx);
            });
            out.push(div().flex().items_center().gap(px(8.)).child(hint("Reach")).child(select.on_select(pick)).into_any_element());
        }
        out
    }

    fn radio(&self, value: &str, body: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let on = self.draft().picked.as_deref() == Some(value);
        let picked = value.to_owned();
        div()
            .id(SharedString::from(format!("pick-{value}")))
            .flex()
            .items_start()
            .gap(px(10.))
            .p(px(12.))
            .rounded(px(8.))
            .border_1()
            .border_color(color(if on { base.accent } else { base.line }))
            .bg(color(if on { base.accent_dim } else { base.panel }))
            .cursor_pointer()
            .when(!on, |el| el.hover(move |el| el.bg(color(base.panel_2))))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let picked = (!on).then(|| picked.clone());
                this.edit_draft(|draft| draft.picked = picked, cx);
            }))
            .child(
                div()
                    .flex_none()
                    .mt(px(2.))
                    .size(px(14.))
                    .rounded_full()
                    .border_1()
                    .border_color(color(if on { base.accent } else { base.dim }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(on, |el| el.child(div().size(px(7.)).rounded_full().bg(color(base.accent)))),
            )
            .child(body)
            .into_any_element()
    }

    fn choice(&self, choice: &DiscoveryChoice, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out: Vec<AnyElement> = choice.constraints_line().map(|line| div().text_size(text::small()).text_color(color(theme().base.amber)).child(line).into_any_element()).into_iter().collect();
        for option in &choice.options {
            out.push(self.radio(&option.number.to_string(), option_body(option).into_any_element(), cx));
        }
        out.push(self.words_field().into_any_element());
        out
    }

    fn proposal(&self, request: &Request) -> AnyElement {
        let action = request.planning_action();
        let parts = draft_parts(&action).into_iter().map(|(label, said)| {
            let said = prose(markdown::render(&said, &format!("draft-{label}"), &self.links));
            Field::new(label, div().text_color(color(theme().base.dim)).child(said))
        });
        let subject = match action_title(&action) {
            named if named.is_empty() => request.subject.clone().unwrap_or_default(),
            named => named,
        };
        card()
            .gap(px(10.))
            .child(div().flex().items_center().gap(px(8.)).child(title(subject)).child(Tag::new(action_kind(&action))))
            .children(parts)
            .children(proposal_details(&request.proposal, &request.id, &self.links))
            .into_any_element()
    }

    fn setting(&self, setting: &ConfigurationRequestView, cx: &mut Context<Self>) -> AnyElement {
        let scope = self.draft().scope.unwrap_or_else(|| setting.default_scope());
        let pick = cx.listener(|this, ix: &usize, _, cx| {
            let scope = ConfigurationScope::ALL.get(*ix).copied();
            this.edit_draft(|draft| draft.scope = scope, cx);
        });
        let select = Select::new("scope")
            .compact()
            .options(ConfigurationScope::ALL.map(ConfigurationScope::label))
            .selected(ConfigurationScope::ALL.iter().position(|known| *known == scope))
            .on_select(pick);
        card()
            .gap(px(10.))
            .child(div().flex().items_center().gap(px(8.)).child(title(setting.name.clone())).when(setting.required, |el| el.child(Tag::new("required"))))
            .child(self.value_field())
            .child(div().flex().items_center().gap(px(8.)).child(select).child(hint(setting.submit_line(scope))))
            .into_any_element()
    }

    fn design_proof(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let review = match &self.design {
            None => return vec![hint("Reading the design…").into_any_element()],
            Some((_, Err(error))) => return vec![Banner::warning(error.clone()).into_any_element()],
            Some((_, Ok(review))) => review,
        };
        let mut out = Vec::new();
        if let Some(body) = design_text(review) {
            out.push(card().child(prose(markdown::render(&body, &format!("design-{}", review.id), &self.links))).into_any_element());
        }
        for design in design_choices(review) {
            let body = div().flex_1().min_w_0().flex().flex_col().gap(px(3.)).child(title(design.name)).child(dim(design.summary));
            out.push(self.radio(&design.id, body.into_any_element(), cx));
        }
        out
    }

    fn reviewed(&self, request: &Request, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if let Some(stale) = request.stale_line() {
            out.push(Banner::warning(stale).into_any_element());
        } else if let Some(approved) = request.approved_line() {
            let line = div().flex().items_center().gap(px(7.)).child(icons::line("check", 14., theme().base.green)).child(dim(approved));
            out.push(line.into_any_element());
        }
        let rounds = request.review.iter().flat_map(|review| &review.earlier_rounds);
        out.extend(rounds.map(|round| hint(format!("Round {} asked for changes: {}", round.round, round.summary.clone().unwrap_or_default())).into_any_element()));
        out.push(match self.change() {
            None => card().child(hint("Reading the change…")).into_any_element(),
            Some(Err(error)) => Banner::warning(error.clone()).into_any_element(),
            Some(Ok(read)) => self.diff_card(request, read, cx),
        });
        if let Some(warning) = self.change().and_then(|read| read.as_ref().ok()).and_then(|read| preview_warning(request, &read.diff)) {
            out.push(Banner::warning(warning).into_any_element());
        }
        out
    }

    fn diff_card(&self, request: &Request, read: &ReadDiff, cx: &mut Context<Self>) -> AnyElement {
        let preview = &read.preview;
        let nothing = read.diff.error.clone().or_else(|| read.diff.note.clone()).unwrap_or_else(|| "No changed lines to show.".to_owned());
        let lines = preview.diff.lines.len();
        card()
            .gap(px(8.))
            .child(
                div().flex().items_center().gap(px(8.)).child(title(request.change_ref())).child(div().flex_1()).children(request.links.change_url.clone().map(|url| {
                    let links = self.links.clone();
                    markdown::link("change-url", "Open on the forge".to_owned(), move |_, cx| links.open_url(&url, cx))
                })),
            )
            .child(match lines {
                0 => hint(nothing).into_any_element(),
                _ => code_frame().children((0..lines).map(|ix| diff_row(&preview.diff, ix))).into_any_element(),
            })
            .when(lines > 0, |el| {
                el.child(
                    div().flex().items_center().gap(px(8.)).child(hint(condensed_line(&read.diff, preview.hidden)).flex_1()).children(request.links.workstream_id.clone().map(|id| {
                        let show = cx.listener(move |this, _: &ClickEvent, _, _| this.open_changes(&id));
                        autopilot_ui::Button::new("all-changes", "All changes").on_click(show)
                    })),
                )
            })
            .into_any_element()
    }
}
