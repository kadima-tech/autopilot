use autopilot_kit::panel::{empty, panel, prose};
use autopilot_kit::screen;
use autopilot_shared::api::ApiClient;
use autopilot_shared::projects::services::{self as rules, ProjectServiceView, ProjectServicesView, ServiceComputerView};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Banner, StatusDot, Tag};
use gpui::{div, prelude::*, px, AnyElement, Context, Render, Window};

pub struct ServicesPanel {
    client: ApiClient,
    project_id: String,
    view: Option<ProjectServicesView>,
    error: Option<String>,
    read: screen::Coalesced,
}

impl ServicesPanel {
    pub fn new(client: ApiClient, project_id: String, cx: &mut Context<Self>) -> Self {
        let mut panel = Self { client, project_id, view: None, error: None, read: screen::Coalesced::default() };
        panel.load(cx);
        panel
    }

    pub fn load(&mut self, cx: &mut Context<Self>) {
        if !self.read.start() {
            return;
        }
        let project_id = self.project_id.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| Ok(rules::load(&client, &project_id)),
            |this, result, cx| {
                match result {
                    Ok(Ok(view)) => {
                        this.view = Some(view);
                        this.error = None;
                    }
                    Ok(Err(error)) => this.error = Some(error),
                    Err(error) => this.error = Some(error.panel_message("the services")),
                }
                if this.read.finish() {
                    this.load(cx);
                }
            },
        );
    }
}

pub fn service_row(service: &ProjectServiceView) -> AnyElement {
    let base = theme().base;
    let tone = rules::state_tone(service.state);
    div()
        .flex()
        .flex_col()
        .gap(px(3.))
        .px(px(9.))
        .py(px(8.))
        .rounded(px(7.))
        .border_1()
        .border_color(color(base.line_soft))
        .bg(color(base.panel_2))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .child(StatusDot::new(tone.into()))
                .child(div().text_size(text::heading()).child(service.name.clone()))
                .child(Tag::new(rules::state_label(service.state)))
                .children(service.managed.then(|| Tag::new(if service.shared { "Shared" } else { "Per workstream" }))),
        )
        .child(div().truncate().text_size(text::small()).text_color(color(base.dim)).child(rules::facts(service).join(" · ")))
        .children(rules::sharing(service).map(|line| div().text_size(text::small()).text_color(color(base.dim)).child(line)))
        .children((!service.workstreams.is_empty()).then(|| {
            div().text_size(px(10.5)).text_color(color(base.faint)).child(format!("Assignments: {}", service.workstreams.join(", ")))
        }))
        .children(service.detail.clone().map(|detail| div().text_size(text::small()).text_color(color(base.faint)).child(detail)))
        .into_any_element()
}

pub fn computer_row(computer: &ServiceComputerView) -> AnyElement {
    let base = theme().base;
    div()
        .flex()
        .flex_col()
        .gap(px(3.))
        .px(px(9.))
        .py(px(6.))
        .rounded(px(7.))
        .border_1()
        .border_color(color(base.line_soft))
        .bg(color(base.panel_2))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .child(StatusDot::new(rules::computer_tone(computer).into()))
                .child(div().text_size(text::body()).child(computer.name.clone()))
                .child(Tag::new(rules::computer_label(computer)))
                .child(div().text_size(text::small()).text_color(color(base.faint)).child(rules::computer_presence(computer))),
        )
        .children(computer.problem.clone().map(|problem| div().text_size(text::small()).text_color(color(base.dim)).child(problem)))
        .into_any_element()
}

pub fn services_body(view: Option<&ProjectServicesView>, error: Option<&str>) -> gpui::Div {
    let count = view.map(|view| view.services.len());
    let mut body = panel(rules::TITLE, count, Vec::new()).child(prose(rules::INTRO));
    if let Some(error) = error {
        body = body.child(Banner::error(error.to_owned()));
    }
    let Some(view) = view else { return body };
    if let Some(problem) = &view.problem {
        body = body.child(Banner::error(problem.clone()));
    }
    if view.file.is_none() {
        return body.child(empty(rules::NO_FILE));
    }
    let computers = rules::computers(view);
    body.child(div().flex().flex_col().gap(px(5.)).children(view.services.iter().map(service_row)))
        .children(rules::summary(view).map(|line| div().text_size(text::small()).text_color(color(theme().base.faint)).child(line)))
        .children((!computers.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(5.))
                .pt(px(6.))
                .child(div().text_size(text::heading()).child(rules::COMPUTERS_TITLE))
                .child(prose(rules::COMPUTERS_INTRO))
                .children(computers.iter().map(computer_row))
        }))
}

impl Render for ServicesPanel {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        services_body(self.view.as_ref(), self.error.as_deref())
    }
}
