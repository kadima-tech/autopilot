//! The one harness/model picker: a *harness instance* select (harness ×
//! account) and a *model* select over the live catalog. Field layouts carry
//! the catalog's status line and Refresh / Retry; the composer's inline layout
//! is quiet, with no border or catalog chrome, and keeps the effective pair at
//! the tray's bottom left. Every surface that chooses a harness renders it from
//! a [`PickerView`] (`autopilot_shared::harness`).
//!
//! [`HarnessCatalog`] is the app-wide catalog state: the detected harnesses,
//! the runtimes' reports, each project's policy and which lists are being
//! re-read. Every picker reads it, so they all show the same models and the
//! same refresh state.

use crate::button::Button;
use crate::form::{hint_text, Field};
use crate::select::Select;
use crate::theme::{color, text, theme};
use crate::tooltip;
use autopilot_shared::api::{run_command, ApiClient, Harness, Project, Runtime};
use autopilot_shared::harness::catalog::refresh_payload;
use autopilot_shared::projects::harness::{save_payload, with_auto_approve};
use serde_json::{Map, Value};
use autopilot_shared::harness::{
    HarnessPolicy, InstanceChoice, ModelPart, NoteTone, PickerContext, PickerSpec, PickerView,
};
use autopilot_shared::present::now_seconds;
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, Context, ElementId, Entity, FocusHandle,
    Global, Pixels, SharedString, Window,
};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub struct HarnessCatalog {
    client: ApiClient,
    harnesses: Vec<Harness>,
    runtimes: Vec<Runtime>,
    policies: HashMap<String, HarnessPolicy>,
    configurations: HashMap<String, Map<String, Value>>,
    loaded: bool,
    loading: bool,
    again: bool,
    refreshing: HashSet<String>,
    refresh_errors: HashMap<String, String>,
}

struct GlobalCatalog(Entity<HarnessCatalog>);

impl Global for GlobalCatalog {}

/// Install the catalog for `client`'s control plane and read it once.
pub fn init(client: ApiClient, cx: &mut App) -> Entity<HarnessCatalog> {
    let catalog = cx.new(|cx| {
        let mut catalog = HarnessCatalog {
            client,
            harnesses: Vec::new(),
            runtimes: Vec::new(),
            policies: HashMap::new(),
            configurations: HashMap::new(),
            loaded: false,
            loading: false,
            again: false,
            refreshing: HashSet::new(),
            refresh_errors: HashMap::new(),
        };
        catalog.reload(cx);
        catalog
    });
    cx.set_global(GlobalCatalog(catalog.clone()));
    catalog
}

/// The app's catalog, once [`init`] ran.
pub fn catalog(cx: &App) -> Option<Entity<HarnessCatalog>> {
    cx.try_global::<GlobalCatalog>()
        .map(|global| global.0.clone())
}

impl HarnessCatalog {
    pub fn harnesses(&self) -> &[Harness] {
        &self.harnesses
    }

    pub fn runtimes(&self) -> &[Runtime] {
        &self.runtimes
    }

    pub fn loaded(&self) -> bool {
        self.loaded
    }

    /// The policy of `project_id`; the open policy without one.
    pub fn policy(&self, project_id: Option<&str>) -> HarnessPolicy {
        project_id
            .and_then(|id| self.policies.get(id))
            .cloned()
            .unwrap_or_default()
    }

    pub fn set_projects<'a>(
        &mut self,
        projects: impl IntoIterator<Item = &'a Project>,
        cx: &mut Context<Self>,
    ) {
        let projects: Vec<&Project> = projects.into_iter().collect();
        let next: HashMap<String, HarnessPolicy> = projects
            .iter()
            .map(|p| (p.id.clone(), p.harness_policy()))
            .collect();
        self.configurations = projects
            .iter()
            .map(|p| (p.id.clone(), p.configuration.clone()))
            .collect();
        if next != self.policies {
            self.policies = next;
            cx.notify();
        }
    }

    /// Whether the catalog has read this project's configuration yet.
    pub fn knows_project(&self, project_id: &str) -> bool {
        self.configurations.contains_key(project_id)
    }

    /// Switch a project's tool auto-approve on or off. The new value shows at
    /// once; the project's own update then confirms it, and a failure puts the
    /// old value back.
    pub fn set_auto_approve(&mut self, project_id: &str, on: bool, cx: &mut Context<Self>) {
        let Some(configuration) = self.configurations.get(project_id).cloned() else {
            return;
        };
        let previous = self.policies.get(project_id).cloned();
        let next = with_auto_approve(&configuration, on);
        // Only auto-approve changes; the rest of the policy in effect stays.
        if let Some(policy) = self.policies.get_mut(project_id) {
            policy.auto_approve_tools = on;
        }
        self.configurations.insert(project_id.to_owned(), next.clone());
        cx.notify();
        let client = self.client.clone();
        let payload = save_payload(project_id, next);
        let id = project_id.to_owned();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    run_command(
                        &client,
                        "project.update",
                        payload,
                        "Could not change auto-approve.",
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if outcome.is_err() {
                    this.configurations.insert(id.clone(), configuration);
                    if let Some(previous) = previous {
                        this.policies.insert(id, previous);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Show these harnesses and runtimes, as a capture's fixture does instead
    /// of reading a control plane.
    pub fn show(&mut self, harnesses: Vec<Harness>, runtimes: Vec<Runtime>, cx: &mut Context<Self>) {
        self.harnesses = harnesses;
        self.runtimes = runtimes;
        self.loaded = true;
        cx.notify();
    }

    /// Re-read `/api/harnesses` and `/api/runtimes`. A call while a read is
    /// in flight runs once more after it.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            self.again = true;
            return;
        }
        self.loading = true;
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_executor()
                .spawn(async move {
                    Ok::<_, autopilot_shared::api::ApiError>((
                        client.harnesses()?,
                        client.runtimes()?,
                    ))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                if let Ok((harnesses, runtimes)) = read {
                    this.harnesses = harnesses;
                    this.runtimes = runtimes;
                    this.loaded = true;
                    cx.notify();
                }
                if std::mem::take(&mut this.again) {
                    this.reload(cx);
                }
            });
        })
        .detach();
    }

    pub fn refreshing(&self, adapter: &str) -> bool {
        self.refreshing.contains(adapter)
    }

    pub fn refresh_error(&self, adapter: &str) -> Option<&str> {
        self.refresh_errors.get(adapter).map(String::as_str)
    }

    /// `harness.models.refresh` for `adapter`, then re-read the catalog, as
    /// the web's `refreshHarnessModels`.
    pub fn refresh_models(&mut self, adapter: &str, cx: &mut Context<Self>) {
        if adapter.is_empty() || !self.refreshing.insert(adapter.to_owned()) {
            return;
        }
        self.refresh_errors.remove(adapter);
        cx.notify();
        let client = self.client.clone();
        let payload = refresh_payload(&self.harnesses, adapter);
        let adapter = adapter.to_owned();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    run_command(
                        &client,
                        "harness.models.refresh",
                        payload,
                        "The model list could not be refreshed.",
                    )
                    .map(|_| ())
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.refreshing.remove(&adapter);
                if let Err(error) = outcome {
                    this.refresh_errors.insert(adapter, error);
                }
                this.reload(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn context<'a>(
        &'a self,
        policy: &'a HarnessPolicy,
        spec: &'a PickerSpec,
    ) -> PickerContext<'a> {
        PickerContext {
            harnesses: &self.harnesses,
            runtimes: &self.runtimes,
            policy,
            spec,
            now: now_seconds(),
        }
    }
}

type PickInstance = Rc<dyn Fn(InstanceChoice, &mut Window, &mut App)>;
type PickModel = Rc<dyn Fn(String, &mut Window, &mut App)>;
type Refresh = Rc<dyn Fn(&mut Window, &mut App)>;

/// The space between the quiet selects of a composer's bottom row.
pub const INLINE_GAP: Pixels = px(8.);
/// An inline select is as wide as its value, up to this.
const INLINE_MAX: Pixels = px(240.);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    /// Two labelled fields with the status lines under them (dialogs, tabs).
    Fields,
    /// One compact row with the catalog line under it (a composer).
    Inline,
}

#[derive(IntoElement)]
pub struct HarnessPicker {
    id: SharedString,
    view: PickerView,
    layout: Layout,
    harness_label: SharedString,
    model_label: SharedString,
    disabled: bool,
    fixed: Option<SharedString>,
    focus: Option<(FocusHandle, FocusHandle)>,
    refreshing: bool,
    refresh_error: Option<SharedString>,
    on_instance: Option<PickInstance>,
    on_model: Option<PickModel>,
    on_refresh: Option<Refresh>,
}

impl HarnessPicker {
    pub fn new(id: impl Into<SharedString>, view: PickerView) -> Self {
        Self {
            id: id.into(),
            view,
            layout: Layout::Fields,
            harness_label: "Harness".into(),
            model_label: "Model".into(),
            disabled: false,
            fixed: None,
            focus: None,
            refreshing: false,
            refresh_error: None,
            on_instance: None,
            on_model: None,
            on_refresh: None,
        }
    }

    pub fn inline(mut self) -> Self {
        self.layout = Layout::Inline;
        self
    }

    pub fn labels(
        mut self,
        harness: impl Into<SharedString>,
        model: impl Into<SharedString>,
    ) -> Self {
        self.harness_label = harness.into();
        self.model_label = model.into();
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// The surface cannot change its harness; both selects show the values
    /// disabled and `reason` explains why.
    pub fn fixed(mut self, reason: impl Into<SharedString>) -> Self {
        self.fixed = Some(reason.into());
        self
    }

    /// The composer's tab stops for the instance and model selects.
    pub fn focus(mut self, instance: FocusHandle, model: FocusHandle) -> Self {
        self.focus = Some((instance, model));
        self
    }

    /// Refresh / Retry through the app-wide catalog, with its shared state.
    pub fn catalog(mut self, catalog: &Entity<HarnessCatalog>, cx: &App) -> Self {
        let adapter = self.view.adapter.clone();
        let state = catalog.read(cx);
        self.refreshing = state.refreshing(&adapter);
        self.refresh_error = state.refresh_error(&adapter).map(|e| e.to_owned().into());
        let catalog = catalog.clone();
        self.on_refresh = Some(Rc::new(move |_, cx| {
            catalog.update(cx, |catalog, cx| catalog.refresh_models(&adapter, cx));
        }));
        self
    }

    pub fn on_instance(
        mut self,
        handler: impl Fn(InstanceChoice, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_instance = Some(Rc::new(handler));
        self
    }

    pub fn on_model(mut self, handler: impl Fn(String, &mut Window, &mut App) + 'static) -> Self {
        self.on_model = Some(Rc::new(handler));
        self
    }

    fn locked(&self) -> bool {
        self.disabled || self.fixed.is_some()
    }

    fn instance_select(&self) -> Select {
        let choices = self.view.instance_choices.clone();
        let handler = self.on_instance.clone();
        let inline = self.layout == Layout::Inline;
        let labels = if inline {
            &self.view.instance_short_labels
        } else {
            &self.view.instance_labels
        };
        let mut select = Select::new(ElementId::Name(format!("{}-instance", self.id).into()))
            .options(labels.clone())
            .selected(self.view.instance_selected)
            .placeholder(self.view.instance_label.clone())
            .disabled(self.locked() || handler.is_none())
            .on_select(move |ix, window, cx| {
                if let (Some(choice), Some(handler)) = (choices.get(*ix), &handler) {
                    handler(choice.clone(), window, cx);
                }
            });
        if inline {
            let full = self
                .view
                .instance_selected
                .and_then(|ix| self.view.instance_labels.get(ix))
                .unwrap_or(&self.view.instance_label);
            select = select
                .compact()
                .upward()
                .quiet()
                .tooltip_text(format!("Harness instance: {full}"));
            if let Some((instance, _)) = &self.focus {
                select = select.focus_handle(instance.clone(), 1);
            }
        }
        select
    }

    fn model_control(&self) -> AnyElement {
        let inline = self.layout == Layout::Inline;
        match &self.view.model {
            ModelPart::Hint(hint) => {
                if inline {
                    // The composer's quiet row is one line: show the model's
                    // short name, clipped if the row is tight. The full hint
                    // belongs under a labelled field, where it can wrap.
                    let label = if self.view.model_label.is_empty() {
                        hint.clone()
                    } else {
                        self.view.model_label.clone()
                    };
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(text::small())
                        .text_color(color(theme().base.faint))
                        .child(label)
                        .into_any_element()
                } else {
                    hint_text(hint.clone()).into_any_element()
                }
            }
            ModelPart::Select {
                labels,
                values,
                selected,
                locked,
            } => {
                let values = values.clone();
                let handler = self.on_model.clone();
                let mut select = Select::new(ElementId::Name(format!("{}-model", self.id).into()))
                    .options(labels.clone())
                    .selected(*selected)
                    .placeholder(self.view.model_label.clone())
                    .disabled(self.locked() || *locked || handler.is_none())
                    .on_select(move |ix, window, cx| {
                        if let (Some(value), Some(handler)) = (values.get(*ix), &handler) {
                            handler(value.clone(), window, cx);
                        }
                    });
                if self.layout == Layout::Inline {
                    select = select
                        .compact()
                        .upward()
                        .quiet()
                        .display(self.view.model_label.clone())
                        .tooltip_text(format!("Model: {}", self.view.model_label));
                    if let Some((_, model)) = &self.focus {
                        select = select.focus_handle(model.clone(), 2);
                    }
                }
                select.into_any_element()
            }
        }
    }

    fn refresh_button(&self) -> Option<Button> {
        let label = self.view.refresh?;
        let refresh = self.on_refresh.clone()?;
        Some(
            Button::new(
                ElementId::Name(format!("{}-refresh", self.id).into()),
                label,
            )
            .pending(self.refreshing)
            .pending_label("Checking…")
            .disabled(self.disabled)
            .on_click(move |_: &ClickEvent, window, cx| refresh(window, cx)),
        )
    }
}

fn note_line(tone: NoteTone, note: String) -> gpui::Div {
    let base = theme().base;
    div()
        .text_size(text::small())
        .line_height(px(17.))
        .text_color(color(match tone {
            NoteTone::Error => base.red,
            NoteTone::Warn => base.amber,
            NoteTone::Dim => base.faint,
        }))
        .child(note)
}

impl RenderOnce for HarnessPicker {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let refresh = self.refresh_button();
        let refresh_error = self.refresh_error.clone();
        match self.layout {
            Layout::Fields => div()
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(Field::new(
                    self.harness_label.clone(),
                    self.instance_select(),
                ))
                .child(Field::new(self.model_label.clone(), self.model_control()))
                .children(
                    self.view
                        .notes
                        .clone()
                        .into_iter()
                        .map(|(tone, note)| note_line(tone, note)),
                )
                .children(refresh_error.map(|e| note_line(NoteTone::Error, e.to_string())))
                .children(refresh.map(|button| div().flex().child(button)))
                .into_any_element(),
            Layout::Inline => {
                // The composer's tray: the effective pair sits in the
                // bottom-left as two quiet selects. The catalog's freshness
                // and refresh chrome belongs to dialogs, not the writing tray.
                let row = div()
                    .id(ElementId::Name(format!("{}-row", self.id).into()))
                    .flex()
                    .items_center()
                    .gap(INLINE_GAP)
                    .min_w_0()
                    // Both controls stay at their content's size, with a
                    // readable floor: a zero-width model control wraps its
                    // label one character per line and turns the composer into
                    // a full-height panel.
                    .child(
                        div()
                            .flex_none()
                            .min_w(px(120.))
                            .max_w(INLINE_MAX)
                            .child(self.instance_select()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .min_w(px(120.))
                            .max_w(INLINE_MAX)
                            .child(self.model_control()),
                    )
                    .when_some(self.fixed.clone(), |el, reason| el.tooltip(tooltip(reason)));
                div().flex().min_w_0().child(row).into_any_element()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Bounds, Pixels, TestAppContext};
    use std::cell::RefCell;

    struct Probe {
        bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    }

    impl Render for Probe {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let view = PickerView {
                instance_labels: vec!["Scripted (deterministic)".to_owned()],
                instance_short_labels: vec!["Scripted (deterministic)".to_owned()],
                instance_choices: vec![InstanceChoice::Scripted],
                instance_selected: Some(0),
                instance_label: "Scripted (deterministic)".to_owned(),
                adapter: "scripted".to_owned(),
                model: ModelPart::Hint(
                    "The scripted adapter is deterministic and does not use a model.".to_owned(),
                ),
                model_label: "deterministic".to_owned(),
                notes: Vec::new(),
                refresh: None,
                blocking: None,
                advisory: None,
            };
            let bounds = self.bounds.clone();
            div()
                .w(px(158.))
                .child(HarnessPicker::new("inline-picker", view).inline())
                .on_children_prepainted(move |frames, _, _| {
                    *bounds.borrow_mut() = frames.first().copied();
                })
        }
    }

    /// The composer's quiet pair is one line. A hint used to take the model
    /// control to zero width, wrap the sentence one character per line and
    /// stretch the composer over the transcript.
    #[gpui::test]
    fn an_inline_hint_keeps_the_composer_row_one_line(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let bounds = Rc::new(RefCell::new(None));
        let (_, cx) = cx.add_window_view(|_, _| Probe {
            bounds: bounds.clone(),
        });
        cx.run_until_parked();
        let bounds = bounds.borrow().expect("the picker was laid out");
        assert!(
            bounds.size.height <= px(60.),
            "the inline picker grew to {} high",
            bounds.size.height
        );
    }
}
