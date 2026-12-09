//! A2UI surfaces inside an agent's answer (see `autopilot_shared::chat::a2ui`).
//!
//! The [`A2uiStore`] keeps one protocol [`Session`] per chat, fed from the
//! transcript, and one [`SurfaceView`] per surface. A view draws the resolved
//! component tree with the app's own controls and does exactly two things
//! with the user's input: it writes it to the surface's data model (two-way
//! binding), and when a button's action is an event it hands the `action`
//! message to the chat's send path. Nothing here runs a command or calls an
//! endpoint.

use autopilot_shared::chat::a2ui::data::Tokens;
use autopilot_shared::chat::a2ui::functions::{Effect, Moment};
use autopilot_shared::chat::a2ui::inputs;
use autopilot_shared::chat::a2ui::media::{self, Picture, Player};
use autopilot_shared::chat::a2ui::surface::{IconName, Input, Kind, Node};
use autopilot_shared::chat::a2ui::{transport, Entry, Session};
use autopilot_shared::locale;
use autopilot_ui::markdown::{self, LinkHandler};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{icons, popover, web_preview};
use autopilot_ui::{Button, Checkbox, Chip, ChoiceBuilder, Dialog, Field, TextInput, Tabs};
use gpui::{
    canvas, div, img, prelude::*, px, AnyElement, App, Bounds, ClickEvent, Context, Entity,
    FontWeight, Image, ImageFormat, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    ObjectFit, Pixels, SharedString, Window,
};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Send text as the user's message.
pub type Reply = Rc<dyn Fn(String, &mut Window, &mut App)>;

type Flush = Rc<dyn Fn(&mut App)>;

#[derive(Default)]
struct Inner {
    session: Session,
    views: HashMap<String, Entity<SurfaceView>>,
    /// Asks the chat to send what the renderer owes the agent.
    flush: Option<Flush>,
    /// Surfaces the user already answered, with what they did. Read from the
    /// transcript, so a reloaded chat shows them answered too.
    answered: HashMap<String, String>,
}

/// The A2UI state of one chat.
#[derive(Clone, Default)]
pub struct A2uiStore(Rc<RefCell<Inner>>);

impl A2uiStore {
    /// Apply the messages of the agent entries not yet applied, and tell the
    /// views of the surfaces they changed.
    pub fn sync<'a>(&self, entries: impl IntoIterator<Item = Entry<'a>>, cx: &mut App) {
        let changed = self.0.borrow_mut().session.sync(entries);
        let views: Vec<_> = {
            let inner = self.0.borrow();
            changed.iter().filter_map(|id| inner.views.get(id).cloned()).collect()
        };
        for view in views {
            notify(&view, cx);
        }
    }

    /// Mark the surfaces the user's messages answered with an action, so
    /// they stop taking input.
    pub fn sync_answers<'a>(&self, texts: impl IntoIterator<Item = &'a str>, cx: &mut App) {
        let mut found = Vec::new();
        for text in texts {
            found.extend(transport::answered_surfaces(text));
        }
        for (surface, label) in found {
            self.mark_answered(&surface, label, cx);
        }
    }

    fn mark_answered(&self, surface: &str, label: String, cx: &mut App) {
        let view = {
            let mut inner = self.0.borrow_mut();
            if inner.answered.get(surface) == Some(&label) {
                return;
            }
            inner.answered.insert(surface.to_owned(), label);
            inner.views.get(surface).cloned()
        };
        if let Some(view) = view {
            notify(&view, cx);
        }
    }

    /// How the chat sends what the renderer owes the agent.
    pub fn on_owed(&self, flush: impl Fn(&mut App) + 'static) {
        self.0.borrow_mut().flush = Some(Rc::new(flush));
    }

    /// The text of one message carrying what the agent is owed (errors and
    /// function responses) whose entry `keep` accepts, if there is any.
    pub fn owed(&self, keep: impl Fn(&str) -> bool) -> Option<String> {
        let mut inner = self.0.borrow_mut();
        let messages = inner.session.drain_outbound(keep);
        (!messages.is_empty())
            .then(|| transport::outbound("", &messages, inner.session.data_model_metadata().as_ref()))
    }

    /// `a2uiRendererDataModel` for the surfaces that ask to be sent, to
    /// attach to a message the user types.
    pub fn data_model_metadata(&self) -> Option<Value> {
        self.0.borrow().session.data_model_metadata()
    }

    /// The view of surface `id`, made on first use.
    pub fn view(&self, id: &str, reply: &Reply, links: &LinkHandler, cx: &mut App) -> Entity<SurfaceView> {
        if let Some(view) = self.0.borrow().views.get(id) {
            return view.clone();
        }
        let view = cx.new(|_| SurfaceView::new(id, self.clone(), reply.clone(), links.clone()));
        self.0.borrow_mut().views.insert(id.to_owned(), view.clone());
        view
    }

    fn request_flush(&self, cx: &mut App) {
        let flush = {
            let inner = self.0.borrow();
            inner.session.has_outbound().then(|| inner.flush.clone()).flatten()
        };
        if let Some(flush) = flush {
            cx.defer(move |cx| flush(cx));
        }
    }
}

/// Redraw `view` without updating it: the store tells a view from inside
/// that view's own update (pressing a button marks its surface answered), and
/// updating an entity already being updated panics (#839).
fn notify(view: &Entity<SurfaceView>, cx: &mut App) {
    cx.notify(view.entity_id());
}

/// One surface, drawn.
pub struct SurfaceView {
    id: String,
    store: A2uiStore,
    reply: Reply,
    links: LinkHandler,
    /// Text inputs by node key, and the text last in step with the model.
    inputs: HashMap<String, Entity<TextInput>>,
    in_step: HashMap<String, String>,
    /// Where each input writes, refreshed every draw.
    bindings: Rc<RefCell<HashMap<String, Tokens>>>,
    tabs: HashMap<String, usize>,
    open_modals: HashSet<String>,
    filters: HashMap<String, Entity<TextInput>>,
    tracks: HashMap<String, Rc<Cell<Bounds<Pixels>>>>,
    /// Why typed date-and-time text is not written, by node key.
    typing_problems: HashMap<String, String>,
    /// The open date-and-time pickers, by node key, with the month shown
    /// once the user moved off the value's month.
    pickers: HashMap<String, Option<(i64, u32)>>,
}

impl SurfaceView {
    fn new(id: &str, store: A2uiStore, reply: Reply, links: LinkHandler) -> Self {
        Self {
            id: id.to_owned(),
            store,
            reply,
            links,
            inputs: HashMap::new(),
            in_step: HashMap::new(),
            bindings: Rc::default(),
            tabs: HashMap::new(),
            open_modals: HashSet::new(),
            filters: HashMap::new(),
            tracks: HashMap::new(),
            typing_problems: HashMap::new(),
            pickers: HashMap::new(),
        }
    }

    /// Open the date-and-time picker of component `id` (outside a template).
    pub fn open_picker(&mut self, id: &str, cx: &mut Context<Self>) {
        self.pickers.insert(id.to_owned(), None);
        cx.notify();
    }

    /// Write the user's edit to the data model.
    fn write(&self, tokens: &Tokens, value: Value, cx: &mut Context<Self>) {
        if let Some(surface) = self.store.0.borrow_mut().session.surface_mut(&self.id) {
            surface.write(tokens, value);
        }
        cx.notify();
    }

    fn activate(&mut self, node: &Node, window: &mut Window, cx: &mut Context<Self>) {
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let activation = {
            let inner = self.store.0.borrow();
            let Some(surface) = inner.session.surface(&self.id) else {
                return;
            };
            surface.activate(&node.id, &node.scope, &node.indices, millis)
        };
        for effect in &activation.effects {
            match effect {
                Effect::OpenUrl(url) => self.links.open_url(url, cx),
            }
        }
        if !activation.errors.is_empty() {
            self.store.0.borrow_mut().session.report_eval(&self.id, &activation.errors);
            self.store.request_flush(cx);
        }
        if let Some(message) = activation.message {
            if let Some(action) = message.get("action") {
                self.store.mark_answered(&self.id, transport::action_label(action), cx);
            }
            let metadata = self.store.data_model_metadata();
            (self.reply)(transport::outbound("", &[message], metadata.as_ref()), window, cx);
        }
        cx.notify();
    }

    /// A text field for `node`, kept in step with its bound value: typing
    /// writes the model, and a change from the agent replaces the text.
    fn text_input(
        &mut self,
        key: &str,
        value: &str,
        placeholder: &str,
        input: &Input,
        shape: fn(TextInput) -> TextInput,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        if let Some(binding) = &input.binding {
            self.bindings.borrow_mut().insert(key.to_owned(), binding.clone());
        } else {
            self.bindings.borrow_mut().remove(key);
        }
        let entity = match self.inputs.get(key) {
            Some(entity) => entity.clone(),
            None => {
                let placeholder = placeholder.to_owned();
                let entity = cx.new(|cx| shape(TextInput::new(placeholder, cx)));
                let owned = key.to_owned();
                cx.observe(&entity, move |this, entity, cx| this.typed(&owned, entity, cx)).detach();
                self.inputs.insert(key.to_owned(), entity.clone());
                entity
            }
        };
        if self.in_step.get(key).map(String::as_str) != Some(value) {
            self.in_step.insert(key.to_owned(), value.to_owned());
            if entity.read(cx).text() != value {
                entity.update(cx, |input, cx| input.set_text(value.to_owned(), cx));
            }
        }
        entity
    }

    fn typed(&mut self, key: &str, entity: Entity<TextInput>, cx: &mut Context<Self>) {
        let typed = entity.read(cx).text().to_owned();
        if self.in_step.get(key) == Some(&typed) {
            return;
        }
        let Some(binding) = self.bindings.borrow().get(key).cloned() else {
            return;
        };
        if key.starts_with("dt:") {
            // Written once it is a valid ISO 8601 value (see `date_time`).
            return;
        }
        self.in_step.insert(key.to_owned(), typed.clone());
        self.write(&binding, Value::String(typed), cx);
    }

    // ---- drawing ------------------------------------------------------------

    fn draw(&mut self, node: &Node, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if node.accessibility.hidden {
            return div().into_any_element();
        }
        let key = node.key.clone();
        let base = theme().base;
        match &node.kind {
            Kind::Missing => div().into_any_element(),
            Kind::Text { text: body, caption } => {
                let paragraphs = markdown::render(body, &format!("a2ui-{}-{key}", self.id), &self.links);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .when(*caption, |el| el.text_size(text::small()).text_color(color(base.dim)).italic())
                    .children(paragraphs)
                    .into_any_element()
            }
            Kind::Icon(name) => icon(name, ICON_SIZE, base.text),
            Kind::Image { url, description, fit, variant } => image(&key, url.as_deref(), description, fit, variant),
            Kind::Video { url, poster } => player(Player::Video, "", url.as_deref(), poster.as_deref(), &self.id, &key, &self.links),
            Kind::Audio { url, description } => {
                player(Player::Audio, description, url.as_deref(), None, &self.id, &key, &self.links)
            }
            Kind::Row { children, justify, align } => {
                let kids = self.children(children, window, cx);
                let el = div().w_full().min_w_0().flex().flex_row().gap(px(8.)).children(kids);
                aligned(el, justify, align).into_any_element()
            }
            Kind::Column { children, justify, align } => {
                let kids = self.children(children, window, cx);
                let el = div().w_full().min_w_0().flex().flex_col().gap(px(6.)).children(kids);
                aligned(el, justify, align).into_any_element()
            }
            Kind::List { children, vertical, align } => {
                let kids = self.children(children, window, cx);
                let el = div()
                    .id(SharedString::from(format!("a2ui-list-{}-{key}", self.id)))
                    .w_full()
                    .min_w_0()
                    .flex()
                    .gap(px(8.))
                    .children(kids);
                if *vertical {
                    aligned(el.flex_col(), "start", align).into_any_element()
                } else {
                    aligned(el.flex_row().overflow_x_scroll(), "start", align).into_any_element()
                }
            }
            Kind::Card(child) => {
                let inner = self.draw(child, window, cx);
                div()
                    .w_full()
                    .min_w_0()
                    .p(px(12.))
                    .rounded(theme().radius())
                    .border_1()
                    .border_color(color(base.line))
                    .child(inner)
                    .into_any_element()
            }
            Kind::Tabs(tabs) => {
                let selected = self.tabs.get(&key).copied().unwrap_or(0).min(tabs.len().saturating_sub(1));
                let titles: Vec<SharedString> = tabs.iter().map(|(title, _)| title.clone().into()).collect();
                let owned = key.clone();
                let strip = Tabs::new(SharedString::from(format!("a2ui-tabs-{}-{key}", self.id)))
                    .items(titles)
                    .selected(selected)
                    .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                        this.tabs.insert(owned.clone(), *ix);
                        cx.notify();
                    }));
                let body = tabs.get(selected).map(|(_, child)| self.draw(child, window, cx));
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(strip)
                    .children(body)
                    .into_any_element()
            }
            Kind::Modal { trigger, content } => {
                let open = self.open_modals.contains(&key);
                let trigger = self.draw(trigger, window, cx);
                let (open_key, close_key) = (key.clone(), key.clone());
                let opener = div()
                    .id(SharedString::from(format!("a2ui-modal-{}-{key}", self.id)))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.open_modals.insert(open_key.clone());
                        cx.notify();
                    }))
                    .child(div().id("a2ui-trigger").child(trigger));
                let dialog = open.then(|| {
                    let body = self.draw(content, window, cx);
                    Dialog::new(SharedString::from(format!("a2ui-dialog-{}-{key}", self.id)), "")
                        .width(520.)
                        .on_close(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.open_modals.remove(&close_key);
                            cx.notify();
                        }))
                        .child(body)
                });
                div().child(opener).children(dialog).into_any_element()
            }
            Kind::Divider { vertical } => {
                let line = div().bg(color(base.line));
                if *vertical {
                    line.w(px(1.)).h_full().min_h(px(16.)).into_any_element()
                } else {
                    line.h(px(1.)).w_full().into_any_element()
                }
            }
            Kind::Button { child, variant, enabled, problems } => {
                let (glyph, label) = button_content(child);
                let node = node.clone();
                let id = SharedString::from(format!("a2ui-button-{}-{key}", self.id));
                let click = cx.listener(move |this, _: &ClickEvent, window, cx| this.activate(&node, window, cx));
                let button: AnyElement = if variant == "borderless" {
                    let tint = if *enabled { base.accent } else { base.faint };
                    div()
                        .id(id)
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .when(*enabled, |el| el.cursor_pointer().on_click(click))
                        .text_color(color(tint))
                        .children(glyph.map(|name| icon(&name, ICON_SIZE - 2., tint)))
                        .when(!label.is_empty(), |el| el.child(label))
                        .into_any_element()
                } else {
                    let mut button = Button::new(id, label).disabled(!enabled).on_click(click);
                    if let Some(name) = glyph {
                        button = button.leading(move |tint| icon(&name, ICON_SIZE - 4., tint));
                    }
                    (if variant == "primary" { button.primary() } else { button }).into_any_element()
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().flex().child(button))
                    .children((!enabled).then(|| problem_lines(problems)))
                    .into_any_element()
            }
            Kind::TextField { label, value, placeholder, variant, input } => {
                let shape: fn(TextInput) -> TextInput = match variant.as_str() {
                    "longText" => |input| input.multiline(6).min_rows(3),
                    "obscured" => |input| input.secret(),
                    _ => |input| input,
                };
                let entity = self.text_input(&key, value, placeholder, input, shape, cx);
                field(label, entity.into_any_element(), &input.problems, input.binding.is_none())
            }
            Kind::CheckBox { label, checked, input } => {
                let binding = input.binding.clone();
                let weak = cx.entity().downgrade();
                let toggle = Checkbox::new(SharedString::from(format!("a2ui-check-{}-{key}", self.id)), label.clone())
                    .checked(*checked)
                    .disabled(binding.is_none())
                    .on_toggle(move |on, _, cx| {
                        if let Some(binding) = &binding {
                            let _ = weak.update(cx, |this, cx| this.write(binding, Value::Bool(*on), cx));
                        }
                    });
                column(vec![toggle.into_any_element()], &input.problems)
            }
            Kind::ChoicePicker { label, multiple, options, selected, chips, filterable, input } => {
                self.choice_picker(node, label, *multiple, options, selected, *chips, *filterable, input, cx)
            }
            Kind::Slider { label, min, max, steps, value, input } => {
                self.slider(&key, label, *min, *max, *steps, *value, input, cx)
            }
            Kind::DateTime { label, value, date, time, min, max, input } => {
                self.date_time(&key, label, value, *date, *time, min, max, input, window, cx)
            }
        }
    }

    /// Children for a Row or List: one with a `weight` grows to share the
    /// space, the rest take the room their content needs.
    fn children(&mut self, nodes: &[Node], window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        nodes
            .iter()
            .map(|child| {
                let drawn = self.draw(child, window, cx);
                match child.weight {
                    Some(weight) if weight > 0.0 => div().flex_1().min_w_0().child(drawn).into_any_element(),
                    _ => div().flex_none().max_w_full().child(drawn).into_any_element(),
                }
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn choice_picker(
        &mut self,
        node: &Node,
        label: &str,
        multiple: bool,
        options: &[(String, String)],
        selected: &[String],
        chips: bool,
        filterable: bool,
        input: &Input,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let key = node.key.clone();
        let visible = if filterable {
            let filter = match self.filters.get(&key) {
                Some(filter) => filter.clone(),
                None => {
                    let filter = cx.new(|cx| TextInput::new("Filter", cx));
                    cx.observe(&filter, |_, _, cx| cx.notify()).detach();
                    self.filters.insert(key.clone(), filter.clone());
                    filter
                }
            };
            let query = filter.read(cx).text().to_owned();
            Some((filter, inputs::filter_options(options, &query)))
        } else {
            None
        };
        let shown: Vec<usize> = match &visible {
            Some((_, shown)) => shown.clone(),
            None => (0..options.len()).collect(),
        };
        let rows: Vec<AnyElement> = shown
            .into_iter()
            .map(|ix| {
                let (text_label, value) = &options[ix];
                let on = selected.contains(value);
                let binding = input.binding.clone();
                let (selected_now, value_now) = (selected.to_vec(), value.clone());
                let click = cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(binding) = &binding {
                        let next = inputs::toggle_choice(&selected_now, &value_now, multiple);
                        this.write(binding, json!(next), cx);
                    }
                });
                let id = SharedString::from(format!("a2ui-choice-{}-{key}-{ix}", self.id));
                if chips {
                    div()
                        .id(id)
                        .cursor_pointer()
                        .on_click(click)
                        .child(Chip::new(text_label.clone()).active(on))
                        .into_any_element()
                } else {
                    let mark = match (multiple, on) {
                        (true, true) => "☑",
                        (true, false) => "☐",
                        (false, true) => "◉",
                        (false, false) => "○",
                    };
                    div()
                        .id(id)
                        .flex()
                        .gap(px(8.))
                        .items_start()
                        .cursor_pointer()
                        .on_click(click)
                        .child(div().text_color(color(if on { base.accent } else { base.faint })).child(mark))
                        .child(div().text_color(color(base.text)).child(text_label.clone()))
                        .into_any_element()
                }
            })
            .collect();
        let list = div()
            .flex()
            .when(chips, |el| el.flex_row().flex_wrap().gap(px(6.)))
            .when(!chips, |el| el.flex_col().gap(px(6.)))
            .children(rows);
        let mut body = Vec::new();
        if let Some((filter, _)) = visible {
            body.push(filter.into_any_element());
        }
        body.push(list.into_any_element());
        let body = column(body, &input.problems);
        if label.is_empty() {
            body
        } else {
            Field::new(label.to_owned(), body).into_any_element()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn slider(
        &mut self,
        key: &str,
        label: &str,
        min: f64,
        max: f64,
        steps: Option<i64>,
        value: f64,
        input: &Input,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let bounds = self.tracks.entry(key.to_owned()).or_default().clone();
        let fraction = inputs::slider_fraction(min, max, value);
        let set = {
            let (bounds, binding) = (bounds.clone(), input.binding.clone());
            move |this: &mut Self, x: Pixels, cx: &mut Context<Self>| {
                let Some(binding) = &binding else { return };
                let track = bounds.get();
                let width = f32::from(track.size.width);
                if width <= 0.0 {
                    return;
                }
                let at = f32::from(x - track.origin.x) as f64 / f64::from(width);
                this.write(binding, inputs::number_json(inputs::slider_value(min, max, steps, at)), cx);
            }
        };
        let (down, drag) = (set.clone(), set);
        let track = div()
            .id(SharedString::from(format!("a2ui-slider-{}-{key}", self.id)))
            .relative()
            .flex_1()
            .h(px(18.))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| down(this, event.position.x, cx)),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    drag(this, event.position.x, cx);
                }
            }))
            .child(
                canvas(move |area, _, _| bounds.set(area), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(div().absolute().top(px(8.)).left_0().right_0().h(px(2.)).rounded(px(1.)).bg(color(base.line)))
            .child(
                div()
                    .absolute()
                    .top(px(8.))
                    .left_0()
                    .h(px(2.))
                    .w(gpui::relative(fraction as f32))
                    .bg(color(base.accent)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(3.))
                    .left(gpui::relative(fraction as f32))
                    .ml(px(-6.))
                    .size(px(12.))
                    .rounded(px(6.))
                    .bg(color(base.accent)),
            );
        let readout = div()
            .w(px(48.))
            .text_size(text::small())
            .text_color(color(base.dim))
            .child(inputs::number_json(value).to_string());
        let row = div().flex().items_center().gap(px(8.)).child(track).child(readout);
        let body = column(vec![row.into_any_element()], &input.problems);
        if label.is_empty() {
            body
        } else {
            Field::new(label.to_owned(), body).into_any_element()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn date_time(
        &mut self,
        key: &str,
        label: &str,
        value: &str,
        date: bool,
        time: bool,
        min: &str,
        max: &str,
        input: &Input,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let node_key = key.to_owned();
        let key = format!("dt:{key}");
        let shown = inputs::datetime_display(value, date, time);
        let entity = self.text_input(&key, &shown, inputs::datetime_hint(date, time), input, |input| input, cx);
        // Typing is checked here rather than written as it goes: only a
        // complete, in-range value becomes the model's ISO 8601 string.
        let typed = entity.read(cx).text().to_owned();
        let mut problems = input.problems.clone();
        if typed != shown {
            match inputs::datetime_iso(&typed, date, time) {
                Ok(iso) if inputs::datetime_in_range(&iso, min, max) => {
                    self.typing_problems.remove(&key);
                    if let Some(binding) = input.binding.clone() {
                        self.in_step.insert(key.clone(), inputs::datetime_display(&iso, date, time));
                        let surface_key = self.id.clone();
                        if let Some(surface) = self.store.0.borrow_mut().session.surface_mut(&surface_key) {
                            surface.write(&binding, Value::String(iso));
                        }
                    }
                }
                Ok(_) => {
                    self.typing_problems.insert(key.clone(), "Outside the allowed range".into());
                }
                Err(why) => {
                    self.typing_problems.insert(key.clone(), why);
                }
            }
        } else {
            self.typing_problems.remove(&key);
        }
        problems.extend(self.typing_problems.get(&key).cloned());
        let label = if label.is_empty() { "Date and time" } else { label };
        let base = theme().base;
        let today = today();
        let start = inputs::datetime_start(value, &today);
        let open = self.pickers.get(&node_key).map(|month| month.unwrap_or((start.year, start.month)));
        let toggle = {
            let node_key = node_key.clone();
            cx.listener(move |this, _: &ClickEvent, _, cx| {
                if this.pickers.remove(&node_key).is_none() {
                    this.pickers.insert(node_key.clone(), None);
                }
                cx.notify();
            })
        };
        let opener = Button::new(SharedString::from(format!("a2ui-pick-{}-{node_key}", self.id)), "")
            .disabled(input.binding.is_none())
            .tooltip_text(if date { "Choose a date" } else { "Choose a time" })
            .leading(move |tint| icon(&IconName::Named(if date { "calendarToday" } else { "event" }.into()), 16., tint))
            .on_click(toggle);
        let row = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(div().flex_1().min_w_0().child(entity))
            .child(opener);
        // The panel opens below the field, as a select's menu does.
        let mut layers = Vec::new();
        if let (Some(month), Some(binding)) = (open, input.binding.clone()) {
            let panel = self.picker(&node_key, month, &start, &today, date, time, min, max, binding, cx);
            let close_key = node_key.clone();
            let weak = cx.entity().downgrade();
            layers.extend(popover::popover(
                SharedString::from(format!("a2ui-picker-{}-{node_key}", self.id)),
                window,
                move |_, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.pickers.remove(&close_key);
                        cx.notify();
                    });
                },
                popover::surface(SharedString::from(format!("a2ui-picker-panel-{}-{node_key}", self.id)))
                    .p(px(10.))
                    .text_color(color(base.text))
                    .child(panel),
            ));
        }
        let control = div().flex().flex_col().min_w_0().child(row).children(layers);
        field(label, control.into_any_element(), &problems, input.binding.is_none())
    }

    /// The picker's panel: a month calendar for a date, steppers for a time.
    #[allow(clippy::too_many_arguments)]
    fn picker(
        &mut self,
        key: &str,
        (year, month): (i64, u32),
        value: &Moment,
        today: &Moment,
        date: bool,
        time: bool,
        min: &str,
        max: &str,
        binding: Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let locale = locale::current();
        let id = |part: &str| SharedString::from(format!("a2ui-picker-{}-{key}-{part}", self.id));
        let mut body = Vec::new();
        if date {
            let [back, forward] = [-1, 1].map(|delta| {
                let key = key.to_owned();
                cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                    this.pickers.insert(key.clone(), Some(inputs::shift_month(year, month, delta)));
                    cx.notify();
                })
            });
            let arrow = |name: &str, tip: &'static str| {
                let name = IconName::Named(name.into());
                move |button: Button| button.tooltip_text(tip).leading(move |tint| icon(&name, 16., tint))
            };
            let header = div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(arrow("arrowBack", "Previous month")(Button::new(id("prev"), "")).on_click(back))
                .child(
                    div()
                        .flex_1()
                        .text_center()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("{} {year}", locale.months[month as usize - 1])),
                )
                .child(arrow("arrowForward", "Next month")(Button::new(id("next"), "")).on_click(forward));
            body.push(header.into_any_element());
            let first = locale.first_weekday;
            let names = div().flex().children((0..7).map(|ix| {
                div()
                    .w(px(32.))
                    .text_center()
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .child(locale.short_weekdays[(first + ix) % 7].clone())
            }));
            body.push(names.into_any_element());
            for (week_ix, week) in inputs::month_grid(year, month, first).into_iter().enumerate() {
                let days = week.into_iter().enumerate().map(|(ix, day)| {
                    let cell = div().w(px(32.)).h(px(28.)).flex().items_center().justify_center().rounded(px(6.));
                    let Some(day) = day else { return cell.into_any_element() };
                    let selected = (value.year, value.month, value.day) == (year, month, day);
                    let is_today = (today.year, today.month, today.day) == (year, month, day);
                    let allowed = inputs::day_in_range(year, month, day, min, max);
                    let picked = Moment { year, month, day, ..*value };
                    let (binding, key) = (binding.clone(), key.to_owned());
                    let close = !time;
                    cell.id(id(&format!("d{week_ix}-{ix}")))
                        .child(day.to_string())
                        .when(is_today && !selected, |el| el.border_1().border_color(color(base.accent_dim)))
                        .when(selected, |el| el.bg(color(base.accent)).text_color(color(base.bg)))
                        .when(!allowed, |el| el.text_color(color(base.faint)).opacity(0.5))
                        .when(allowed, |el| {
                            el.cursor_pointer()
                                .when(!selected, |el| el.hover(|el| el.bg(color(base.panel_3))))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.write(&binding, Value::String(inputs::datetime_value(&picked, date, time)), cx);
                                    if close {
                                        this.pickers.remove(&key);
                                    }
                                }))
                        })
                        .into_any_element()
                });
                body.push(div().flex().children(days).into_any_element());
            }
        }
        if time {
            let step = |part: &str, minutes: i64, label: &'static str, cx: &mut Context<Self>| {
                let binding = binding.clone();
                let next = inputs::shift_clock(value, minutes);
                Button::new(id(part), label).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.write(&binding, Value::String(inputs::datetime_value(&next, date, time)), cx);
                }))
            };
            let readout = |text: String| div().w(px(28.)).text_center().font_weight(FontWeight::SEMIBOLD).child(text);
            let clock = div()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .when(date, |el| el.mt(px(6.)))
                .child(step("h-", -60, "−", cx))
                .child(readout(format!("{:02}", value.hour)))
                .child(step("h+", 60, "+", cx))
                .child(div().text_color(color(base.faint)).child(":"))
                .child(step("m-", -5, "−", cx))
                .child(readout(format!("{:02}", value.minute)))
                .child(step("m+", 5, "+", cx));
            body.push(clock.into_any_element());
        }
        div().flex().flex_col().gap(px(4.)).children(body).into_any_element()
    }
}

/// Today on the user's clock.
fn today() -> Moment {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    Moment::from_millis(millis).local(&locale::current())
}

fn aligned<E: Styled>(el: E, justify: &str, align: &str) -> E {
    let el = match justify {
        "center" => el.justify_center(),
        "end" => el.justify_end(),
        "spaceBetween" => el.justify_between(),
        "spaceAround" | "spaceEvenly" => el.justify_around(),
        _ => el.justify_start(),
    };
    match align {
        "start" => el.items_start(),
        "center" => el.items_center(),
        "end" => el.items_end(),
        _ => el,
    }
}

/// How big an `Icon` is drawn.
const ICON_SIZE: f32 = 20.;

/// An icon: the catalog's SVG for a name, or the agent's own path data.
fn icon(name: &IconName, size: f32, tint: u32) -> AnyElement {
    match name {
        IconName::Named(name) => icons::a2ui(name, size, tint).unwrap_or_else(|| div().size(px(size)).into_any_element()),
        IconName::Svg(path) => icons::path_icon(path, size, tint),
    }
}

/// A button's content: the first icon in its child, and its text.
fn button_content(child: &Node) -> (Option<IconName>, String) {
    match &child.kind {
        Kind::Text { text, .. } => (None, text.clone()),
        Kind::Icon(name) => (Some(name.clone()), String::new()),
        Kind::Row { children, .. } | Kind::Column { children, .. } => {
            let parts: Vec<_> = children.iter().map(button_content).collect();
            let glyph = parts.iter().find_map(|(glyph, _)| glyph.clone());
            let label = parts
                .into_iter()
                .map(|(_, label)| label)
                .filter(|label| !label.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            (glyph, label)
        }
        _ => (None, String::new()),
    }
}

fn problem_lines(problems: &[String]) -> AnyElement {
    let error = theme().error;
    div()
        .flex()
        .flex_col()
        .children(problems.iter().map(|problem| {
            div()
                .text_size(text::small())
                .text_color(color(error.fg))
                .child(problem.clone())
        }))
        .into_any_element()
}

fn column(mut body: Vec<AnyElement>, problems: &[String]) -> AnyElement {
    if !problems.is_empty() {
        body.push(problem_lines(problems));
    }
    div().flex().flex_col().gap(px(4.)).children(body).into_any_element()
}

fn field(label: &str, control: AnyElement, problems: &[String], read_only: bool) -> AnyElement {
    let hint = read_only.then_some("Not connected to a data path, so edits are not kept");
    let mut field = Field::new(label.to_owned(), column(vec![control], problems));
    if let Some(hint) = hint {
        field = field.hint(hint);
    }
    field.into_any_element()
}

fn image(key: &str, url: Option<&str>, description: &str, fit: &str, variant: &str) -> AnyElement {
    let base = theme().base;
    let (w, h) = match variant {
        "icon" => (24., 24.),
        "avatar" => (40., 40.),
        "smallFeature" => (100., 100.),
        "largeFeature" => (400., 280.),
        "header" => (600., 150.),
        _ => (300., 200.),
    };
    let fit = match fit {
        "contain" => ObjectFit::Contain,
        "cover" => ObjectFit::Cover,
        "none" => ObjectFit::None,
        "scaleDown" => ObjectFit::ScaleDown,
        _ => ObjectFit::Fill,
    };
    let frame = div()
        .flex_none()
        .w(px(w))
        .max_w_full()
        .h(px(h))
        .overflow_hidden()
        .rounded(if variant == "avatar" { px(h / 2.) } else { px(6.) })
        .bg(color(base.panel_2));
    let label: SharedString = if description.is_empty() { "Image".into() } else { description.to_owned().into() };
    let placeholder = move |text: SharedString| {
        move || {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(px(4.))
                .text_size(text::small())
                .text_color(color(theme().base.faint))
                .child(text.clone())
                .into_any_element()
        }
    };
    let source = url.and_then(media::picture).and_then(|picture| match picture {
        Picture::Web(url) => Some(gpui::ImageSource::from(SharedString::from(url))),
        Picture::Inline { mime, bytes } => {
            let format = ImageFormat::from_mime_type(&mime)?;
            Some(gpui::ImageSource::from(std::sync::Arc::new(Image::from_bytes(format, bytes))))
        }
    });
    match source {
        Some(source) => frame
            .child(
                img(source)
                    .object_fit(fit)
                    .size_full()
                    .with_loading(placeholder("Loading…".into()))
                    .with_fallback(placeholder(label)),
            )
            .into_any_element(),
        None => frame.id(SharedString::from(format!("a2ui-image-{key}"))).child(placeholder(label)()).into_any_element(),
    }
}

/// `Video` and `AudioPlayer`: the system WebKit plays the media inline with
/// its own controls. Where it cannot (off macOS, or a URL with nothing to
/// resolve against), a row names the media and opens it elsewhere.
fn player(kind: Player, title: &str, url: Option<&str>, poster: Option<&str>, surface: &str, key: &str, links: &LinkHandler) -> AnyElement {
    let base = theme().base;
    let page = url.filter(|_| web_preview::SUPPORTED).and_then(|url| media::document(kind, url, poster, base.panel_2));
    let (glyph, fallback) = match kind {
        Player::Video => ("play", "Video"),
        Player::Audio => ("volumeUp", "Audio"),
    };
    let caption = (!title.is_empty()).then(|| {
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .text_color(color(base.text))
            .child(icon(&IconName::Named(glyph.into()), 16., base.accent))
            .child(title.to_owned())
    });
    if let Some(page) = page {
        let height = match kind {
            Player::Video => px(270.),
            Player::Audio => px(54.),
        };
        let view = web_preview::web_preview(SharedString::from(format!("a2ui-media-{surface}-{key}")), page)
            .w_full()
            .h(height);
        return div()
            .w_full()
            .max_w(px(480.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(caption)
            .child(div().w_full().rounded(px(6.)).overflow_hidden().border_1().border_color(color(base.line)).child(view))
            .into_any_element();
    }
    let title = if title.is_empty() { fallback } else { title };
    let row = div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(12.))
        .py(px(10.))
        .rounded(theme().radius())
        .border_1()
        .border_color(color(base.line))
        .child(icon(&IconName::Named(glyph.into()), 18., base.accent))
        .child(div().flex_1().min_w_0().text_color(color(base.text)).child(title.to_owned()));
    match url.filter(|url| media::playable(url)) {
        Some(url) => {
            let (links, url) = (links.clone(), url.to_owned());
            row.child(
                Button::new(SharedString::from(format!("a2ui-media-{surface}-{key}")), "Open")
                    .on_click(move |_, _, cx| links.open_url(&url, cx)),
            )
            .into_any_element()
        }
        None => row.into_any_element(),
    }
}

/// What the surface's frame holds. The frame is already a card, so a root
/// `Card` (how agents usually start a surface) is that frame rather than a
/// second border inside it.
fn framed(root: &Node) -> &Node {
    match &root.kind {
        Kind::Card(child) if !root.accessibility.hidden => child,
        _ => root,
    }
}

impl Render for SurfaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let resolved = self
            .store
            .0
            .borrow()
            .session
            .surface(&self.id)
            .map(|surface| surface.resolve());
        let Some(resolved) = resolved else {
            // Deleted, or not (validly) created.
            return div().into_any_element();
        };
        if !resolved.errors.is_empty() {
            self.store.0.borrow_mut().session.report_eval(&self.id, &resolved.errors);
            self.store.request_flush(cx);
        }
        let Some(root) = resolved.root else {
            return div().into_any_element();
        };
        let body = self.draw(framed(&root), window, cx);
        let base = theme().base;
        let answered = self.store.0.borrow().answered.get(&self.id).cloned();
        // Once answered, the controls are shown as they were but cannot be
        // pressed, and a line says what the user did.
        let body = match &answered {
            Some(label) => div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .relative()
                        .opacity(0.6)
                        .child(body)
                        .child(div().absolute().top_0().left_0().size_full().occlude()),
                )
                .child(
                    div()
                        .text_size(text::small())
                        .text_color(color(base.faint))
                        .child(format!("✓ {label}")),
                )
                .into_any_element(),
            None => body,
        };
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .px(px(12.))
            .py(px(10.))
            .rounded(theme().radius())
            .bg(color(base.panel_2))
            .border_1()
            .border_color(color(base.line))
            .text_size(text::control())
            .font_weight(FontWeight::NORMAL)
            .child(body)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_shared::chat::a2ui::BASIC_CATALOG_ID;
    use gpui::TestAppContext;

    fn entry_text() -> String {
        let create = json!({"version": "1.0", "createSurface": {"surfaceId": "s1", "catalogId": BASIC_CATALOG_ID,
            "components": [
              {"id": "root", "component": "Column", "children": ["f", "b"]},
              {"id": "f", "component": "TextField", "label": "Name", "value": {"@path": "/name"}},
              {"id": "bt", "component": "Text", "text": "Send"},
              {"id": "b", "component": "Button", "child": "bt", "variant": "primary",
               "action": {"event": {"name": "go", "userMessage": "Sent the name", "context": {"name": {"@path": "/name"}}}}}],
            "dataModel": {"name": ""}}});
        format!("```a2ui\n{}\n```\n", Value::Array(vec![create]))
    }

    /// Typing writes the model, and the button's action carries what was typed.
    #[gpui::test]
    fn typing_and_pressing_send_the_action(cx: &mut TestAppContext) {
        let sent = Rc::new(RefCell::new(Vec::<String>::new()));
        let log = sent.clone();
        let reply: Reply = Rc::new(move |text, _, _| log.borrow_mut().push(text));
        let store = A2uiStore::default();
        let text = entry_text();
        cx.update(|cx| store.sync([Entry { key: "a", text: &text }], cx));
        let links = LinkHandler::new(|_, _| {});
        let (view, cx) = cx.add_window_view(|_, _| SurfaceView::new("s1", store.clone(), reply, links));
        // Registered with the store as `A2uiStore::view` does in the chat, so
        // pressing the button marks this very view answered (#839).
        store.0.borrow_mut().views.insert("s1".to_owned(), view.clone());
        view.update_in(cx, |view, window, cx| {
            let _ = view.render(window, cx);
        });
        let input = view.update(cx, |view, _| view.inputs.get("f").cloned()).expect("the field is drawn");
        input.update(cx, |input, cx| input.set_text("Ada", cx));
        let node = {
            let inner = store.0.borrow();
            let root = inner.session.surface("s1").unwrap().resolve().root.unwrap();
            let Kind::Column { children, .. } = root.kind else { panic!() };
            assert!(matches!(&children[0].kind, Kind::TextField { value, .. } if value == "Ada"));
            children[1].clone()
        };
        view.update_in(cx, |view, window, cx| view.activate(&node, window, cx));
        let sent = sent.borrow();
        assert_eq!(sent.len(), 1);
        assert_eq!(transport::visible_user_text(&sent[0]).as_deref(), Some("Sent the name"));
        let transport::Part::Block(block) = &transport::parts(&sent[0])[0] else { panic!() };
        let action = block.items[0].as_ref().unwrap();
        assert_eq!(action["action"]["context"], json!({"name": "Ada"}));
        assert_eq!(action["action"]["sourceComponentId"], "b");
        // The surface now shows the answer instead of taking input...
        assert_eq!(store.0.borrow().answered.get("s1").map(String::as_str), Some("Sent the name"));
        // ...and a store rebuilt from the transcript (a reload) agrees.
        let reloaded = A2uiStore::default();
        cx.update(|_, cx| reloaded.sync_answers([sent[0].as_str()], cx));
        assert_eq!(reloaded.0.borrow().answered.get("s1").map(String::as_str), Some("Sent the name"));
    }

    /// Media, icons and an open date picker draw, and the picker opens on
    /// the value's month.
    /// One border around a surface whose root is a `Card`: the card's
    /// content sits directly in the surface's frame.
    #[test]
    fn a_root_card_is_the_surface_frame() {
        let root = |components: Value| {
            let create = json!({"version": "1.0", "createSurface": {"surfaceId": "c", "catalogId": BASIC_CATALOG_ID,
                "components": components}});
            let text = format!("```a2ui\n{}\n```\n", Value::Array(vec![create]));
            let mut session = Session::default();
            session.sync([Entry { key: "a", text: &text }]);
            session.surface("c").unwrap().resolve().root.unwrap()
        };
        let text = json!({"id": "t", "component": "Text", "text": "Hi"});
        let card = root(json!([{"id": "root", "component": "Card", "child": "t"}, text.clone()]));
        assert_eq!(framed(&card).id, "t");
        let column = root(json!([{"id": "root", "component": "Column", "children": ["t"]}, text]));
        assert_eq!(framed(&column).id, "root");
    }

    #[gpui::test]
    fn media_icons_and_the_picker_draw(cx: &mut TestAppContext) {
        cx.update(autopilot_ui::init);
        let create = json!({"version": "1.0", "createSurface": {"surfaceId": "m", "catalogId": BASIC_CATALOG_ID,
            "components": [
              {"id": "root", "component": "Column", "children": ["img", "v", "a", "i", "p", "b", "d"]},
              {"id": "img", "component": "Image", "url": "data:image/png;base64,iVBORw0KGgo="},
              {"id": "v", "component": "Video", "url": "https://a.example/v.mp4"},
              {"id": "a", "component": "AudioPlayer", "url": "https://a.example/a.mp3", "description": "Jingle"},
              {"id": "i", "component": "Icon", "name": "star"},
              {"id": "p", "component": "Icon", "name": {"svgPath": "M0 0h24v24H0z"}},
              {"id": "bi", "component": "Icon", "name": "send"},
              {"id": "b", "component": "Button", "child": "bi", "action": {"event": {"name": "go"}}},
              {"id": "d", "component": "DateTimeInput", "enableDate": true, "enableTime": true, "value": {"@path": "/when"}}],
            "dataModel": {"when": "2026-03-05T08:15:00"}}});
        let text = format!("```a2ui\n{}\n```\n", Value::Array(vec![create]));
        let store = A2uiStore::default();
        cx.update(|cx| store.sync([Entry { key: "a", text: &text }], cx));
        let reply: Reply = Rc::new(|_, _, _| {});
        let links = LinkHandler::new(|_, _| {});
        let (view, cx) = cx.add_window_view(|_, _| SurfaceView::new("m", store.clone(), reply, links));
        view.update_in(cx, |view, window, cx| {
            view.open_picker("d", cx);
            let _ = view.render(window, cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, _| {
            assert_eq!(view.pickers.get("d"), Some(&None));
            assert_eq!(view.inputs.get("dt:d").map(|_| ()), Some(()));
        });
    }
}
