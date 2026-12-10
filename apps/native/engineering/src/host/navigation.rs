use super::data::Inbound;
use super::AppWindow;
use autopilot_plugin::intents;
use autopilot_shared::layout::LayoutView;
use autopilot_shared::navigation::{self, NavView};
use autopilot_shared::present::ProjectScope;
use autopilot_shared::projects::workflow::ProjectWorkflow;
use gpui::{App, Context, Window};

impl AppWindow {
    pub(super) fn nav_views(&self, cx: &App) -> Vec<NavView> {
        let app = self.app(cx);
        match app.scope.project_id() {
            Some(project) => navigation::project_views(self.workflows.get(project), &app.config),
            None => navigation::top_level_views(&app.config, intents::PROJECT_CLOSE),
        }
    }

    pub(super) fn find_nav(&self, id: &str, cx: &App) -> Option<NavView> {
        if let Some(view) = navigation::find(&self.nav_views(cx), id) {
            return Some(view.clone());
        }
        let config = &self.app(cx).config;
        if let Some(entry) = config.resolved.view(id) {
            return Some(NavView {
                entry: entry.clone(),
                title: config.view_title(entry),
                node: None,
                lead: false,
            });
        }
        self.workflows
            .all()
            .find_map(|workflow| navigation::find(&navigation::project_views(workflow, config), id).cloned())
    }

    pub(super) fn nav_entry(&self, id: &str, cx: &App) -> Option<LayoutView> {
        self.find_nav(id, cx).map(|view| view.entry)
    }

    pub(super) fn nav_toggle(&self, cx: &App) -> (Vec<NavView>, Option<usize>) {
        let active = (!self.active.is_empty()).then(|| self.find_nav(&self.active, cx)).flatten();
        navigation::toggle(self.nav_views(cx), active)
    }

    pub(super) fn select_scope(&mut self, scope: ProjectScope, window: &mut Window, cx: &mut Context<Self>) {
        self.set_scope(scope, cx);
        self.show_scope_start(window, cx);
    }

    pub(super) fn show_scope_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let views = self.nav_views(cx);
        let remembered = self
            .app(cx)
            .scope
            .project_id()
            .and_then(|project| self.project_views.get(project))
            .cloned();
        if let Some(id) = navigation::start_view(&views, remembered.as_deref()).map(|view| view.id().to_owned()) {
            self.show_view(&id, window, cx);
        }
    }

    pub(super) fn remember_view(&mut self, cx: &App) {
        let Some(project) = self.app(cx).scope.project_id().map(str::to_owned) else {
            return;
        };
        if navigation::find(&self.nav_views(cx), &self.active).is_some() {
            self.project_views.insert(project, self.active.clone());
        }
    }

    /// Until it answers, or when it fails, the project has the default workflow, so Planning is always there.
    pub(super) fn load_workflow(&mut self, project: &str, cx: &mut Context<Self>) {
        let id = project.to_owned();
        let sender = self.inbound.clone();
        self.fetch(
            cx,
            move |client| client.project_workflow(&id).map(|view| (id, view.workflow)),
            move |_, result, _| {
                if let Ok((id, workflow)) = result {
                    let _ = sender.unbounded_send(Inbound::Workflow(id, Box::new(workflow)));
                }
            },
        );
    }

    pub(super) fn apply_workflow(
        &mut self,
        project: String,
        workflow: ProjectWorkflow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.workflows.set(&project, workflow) {
            return;
        }
        if self.app(cx).scope.project_id() == Some(project.as_str())
            && navigation::find(&self.nav_views(cx), &self.active).is_none()
        {
            self.show_scope_start(window, cx);
        }
        cx.notify();
    }
}
