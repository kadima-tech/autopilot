//! One A2UI surface: its component map (the adjacency list), its data model,
//! and the resolution of both into a tree a view can draw.
//!
//! Components arrive in any order and are stored by ID; [`Surface::resolve`]
//! rebuilds the tree from `root` on demand, resolving every dynamic value
//! against the data model and the template scope it sits in. A missing child
//! becomes a placeholder, never an error (progressive rendering). Input
//! components report the data path they are bound to, and the view writes
//! edits back through [`Surface::write`] (two-way binding).

use super::catalog::{check_component, component, BASIC_CATALOG_ID};
use super::data::{self, pointer, Tokens};
use super::functions::{eval, is_media_url, to_bool, to_number, Ctx, Effect, EvalError};
use super::message;
use serde_json::{Map, Value};
use std::cell::RefCell;

/// A message that could not be applied, for an `error` back to the agent.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub code: String,
    pub path: String,
    pub message: String,
}

impl Report {
    fn validation(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: "VALIDATION_FAILED".into(),
            path: path.into(),
            message: message.into(),
        }
    }
}

/// The deepest tree and the most nodes one resolution builds.
const MAX_DEPTH: usize = 48;
const MAX_NODES: usize = 4000;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Accessibility {
    pub label: Option<String>,
    pub description: Option<String>,
    pub live: Option<String>,
    pub hidden: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum IconName {
    Named(String),
    Svg(String),
}

/// What the input components share.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Input {
    /// Where an edit is written, when the value is a data binding.
    pub binding: Option<Tokens>,
    /// The messages of the failed `@checks`.
    pub problems: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub id: String,
    /// Unique per template instance, for the view's state.
    pub key: String,
    /// The tokens of the template item this node is in (empty at the root).
    pub scope: Tokens,
    pub indices: Vec<usize>,
    pub weight: Option<f64>,
    pub accessibility: Accessibility,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// A child that is not (yet) defined, or cannot be shown.
    Missing,
    Text {
        text: String,
        caption: bool,
    },
    Image {
        url: Option<String>,
        description: String,
        fit: String,
        variant: String,
    },
    Icon(IconName),
    Video {
        url: Option<String>,
        poster: Option<String>,
    },
    Audio {
        url: Option<String>,
        description: String,
    },
    Row {
        children: Vec<Node>,
        justify: String,
        align: String,
    },
    Column {
        children: Vec<Node>,
        justify: String,
        align: String,
    },
    List {
        children: Vec<Node>,
        vertical: bool,
        align: String,
    },
    Card(Box<Node>),
    Tabs(Vec<(String, Node)>),
    Modal {
        trigger: Box<Node>,
        content: Box<Node>,
    },
    Divider {
        vertical: bool,
    },
    Button {
        child: Box<Node>,
        variant: String,
        /// False while a check fails.
        enabled: bool,
        problems: Vec<String>,
    },
    TextField {
        label: String,
        value: String,
        placeholder: String,
        variant: String,
        input: Input,
    },
    CheckBox {
        label: String,
        checked: bool,
        input: Input,
    },
    ChoicePicker {
        label: String,
        multiple: bool,
        /// `(label, value)`.
        options: Vec<(String, String)>,
        selected: Vec<String>,
        chips: bool,
        filterable: bool,
        input: Input,
    },
    Slider {
        label: String,
        min: f64,
        max: f64,
        steps: Option<i64>,
        value: f64,
        input: Input,
    },
    DateTime {
        label: String,
        value: String,
        date: bool,
        time: bool,
        min: String,
        max: String,
        input: Input,
    },
}

/// A resolved tree and what went wrong resolving it.
#[derive(Debug, Clone, Default)]
pub struct Resolved {
    /// `None` until a component with ID `root` exists.
    pub root: Option<Node>,
    pub errors: Vec<EvalError>,
}

/// What activating a button does.
#[derive(Debug, Clone, Default)]
pub struct Activation {
    /// The `action` message for the agent.
    pub message: Option<Value>,
    /// The `userMessage` it carries, for the transcript.
    pub effects: Vec<Effect>,
    pub errors: Vec<EvalError>,
}

#[derive(Debug, Clone)]
pub struct Surface {
    pub id: String,
    pub catalog_id: Option<String>,
    pub send_data_model: bool,
    components: Map<String, Value>,
    data: Value,
    revision: u64,
}

impl Surface {
    pub fn new(id: &str, catalog_id: Option<String>, send_data_model: bool) -> Self {
        Self {
            id: id.to_owned(),
            catalog_id,
            send_data_model,
            components: Map::new(),
            data: Value::Object(Map::new()),
            revision: 0,
        }
    }

    pub fn data(&self) -> &Value {
        &self.data
    }

    /// Changes whenever the components or the data change.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Store a list of components, `under` the JSON Pointer of the message
    /// that carried them. A component that does not validate or does not
    /// resolve to a catalog is skipped and reported; the rest are kept.
    pub fn apply_components(&mut self, list: &[Value], under: &str) -> Vec<Report> {
        let mut reports = Vec::new();
        for (ix, value) in list.iter().enumerate() {
            let at = |path: &str| format!("{under}/components/{ix}{path}");
            let catalog = value
                .get("@catalogId")
                .and_then(Value::as_str)
                .or(self.catalog_id.as_deref());
            if catalog.is_none() {
                reports.push(Report::validation(
                    at(""),
                    "the component has no @catalogId and the surface has no default catalogId, so it is not rendered",
                ));
                continue;
            }
            if catalog != Some(BASIC_CATALOG_ID) {
                reports.push(Report::validation(at("/@catalogId"), "this renderer only supports the basic catalog"));
                continue;
            }
            if let Err(violation) = check_component(value) {
                reports.push(Report::validation(at(&violation.path), violation.message));
                continue;
            }
            if let Some(id) = value.get("id").and_then(Value::as_str) {
                self.components.insert(id.to_owned(), value.clone());
                self.revision += 1;
            }
        }
        reports
    }

    /// Upsert (or, for `null`, remove) the value at `path`; no path replaces
    /// the whole model.
    pub fn apply_data(&mut self, path: Option<&str>, value: Value, under: &str) -> Vec<Report> {
        let Some(tokens) = data::parse_absolute(path.unwrap_or("/")) else {
            return vec![Report::validation(format!("{under}/path"), "`path` must be a JSON Pointer starting with `/`")];
        };
        if value.is_null() {
            data::remove(&mut self.data, &tokens);
        } else if !data::set(&mut self.data, &tokens, value) {
            return vec![Report::validation(
                format!("{under}/path"),
                "`path` runs through a value that is not an object or array",
            )];
        }
        self.revision += 1;
        Vec::new()
    }

    /// Replace the initial data model (from `createSurface`).
    pub fn set_data(&mut self, value: Value) {
        self.data = value;
        self.revision += 1;
    }

    /// Write a user's edit to the bound path (two-way binding).
    pub fn write(&mut self, tokens: &[String], value: Value) {
        if data::get(&self.data, tokens) != Some(&value) && data::set(&mut self.data, tokens, value) {
            self.revision += 1;
        }
    }

    fn component(&self, id: &str) -> Option<&Map<String, Value>> {
        self.components.get(id)?.as_object()
    }

    /// Build the tree from `root`.
    pub fn resolve(&self) -> Resolved {
        let resolver = Resolver {
            surface: self,
            errors: RefCell::new(Vec::new()),
            effects: RefCell::new(Vec::new()),
            count: RefCell::new(0),
        };
        let root = self.components.contains_key("root").then(|| {
            let mut stack = Vec::new();
            resolver.node("root", &[], &[], &mut stack)
        });
        Resolved {
            root,
            errors: resolver.errors.into_inner(),
        }
    }

    /// Run the action of the button `id` in the template scope it was drawn in.
    pub fn activate(&self, id: &str, scope: &[String], indices: &[usize], millis: i64) -> Activation {
        let resolver = Resolver {
            surface: self,
            errors: RefCell::new(Vec::new()),
            effects: RefCell::new(Vec::new()),
            count: RefCell::new(0),
        };
        let mut activation = Activation::default();
        let Some(component) = self.component(id) else {
            return activation;
        };
        if !resolver.problems(component, scope, indices).is_empty() {
            return activation;
        }
        let Some(action) = component.get("action").and_then(Value::as_object) else {
            return activation;
        };
        let cx = |activated| Ctx::new(&self.data, scope, indices, activated, &resolver.effects);
        if let Some(call) = action.get("functionCall") {
            if let Err(error) = eval(call, &cx(true)) {
                activation.errors.push(error);
            }
        } else if let Some(event) = action.get("event").and_then(Value::as_object) {
            let name = event.get("name").and_then(Value::as_str).unwrap_or("");
            let mut context = Map::new();
            let mut failed = false;
            for (key, value) in event.get("context").and_then(Value::as_object).into_iter().flatten() {
                match eval(value, &cx(true)) {
                    Ok(value) => {
                        context.insert(key.clone(), value);
                    }
                    Err(error) => {
                        failed = true;
                        activation.errors.push(error);
                    }
                }
            }
            let user_message = match event.get("userMessage").map(|m| eval(m, &cx(true))) {
                Some(Ok(value)) => Some(data::text(&value)),
                Some(Err(error)) => {
                    failed = true;
                    activation.errors.push(error);
                    None
                }
                None => None,
            };
            if !failed {
                activation.message = Some(message::action(name, user_message.as_deref(), &self.id, id, millis, context));
            }
        }
        activation.effects = resolver.effects.into_inner();
        activation
    }
}

struct Resolver<'a> {
    surface: &'a Surface,
    errors: RefCell<Vec<EvalError>>,
    effects: RefCell<Vec<Effect>>,
    count: RefCell<usize>,
}

impl Resolver<'_> {
    fn value(&self, value: &Value, scope: &[String], indices: &[usize]) -> Value {
        let cx = Ctx::new(&self.surface.data, scope, indices, false, &self.effects);
        eval(value, &cx).unwrap_or_else(|error| {
            self.errors.borrow_mut().push(error);
            Value::Null
        })
    }

    fn string(&self, c: &Map<String, Value>, name: &str, scope: &[String], indices: &[usize]) -> String {
        c.get(name)
            .map(|v| data::text(&self.value(v, scope, indices)))
            .unwrap_or_default()
    }

    fn literal<'c>(&self, c: &'c Map<String, Value>, name: &str, default: &'c str) -> String {
        c.get(name).and_then(Value::as_str).unwrap_or(default).to_owned()
    }

    fn flag(&self, c: &Map<String, Value>, name: &str) -> bool {
        c.get(name).and_then(Value::as_bool).unwrap_or(false)
    }

    /// The messages of the `@checks` that fail.
    fn problems(&self, c: &Map<String, Value>, scope: &[String], indices: &[usize]) -> Vec<String> {
        let mut out = Vec::new();
        for check in c.get("@checks").and_then(Value::as_array).into_iter().flatten() {
            let fallback = check.get("message").and_then(Value::as_str);
            let cx = Ctx::new(&self.surface.data, scope, indices, false, &self.effects);
            let result = match check.get("condition").map(|c| eval(c, &cx)) {
                Some(Ok(result)) => result,
                Some(Err(error)) => {
                    let message = fallback.map_or_else(|| error.message.clone(), str::to_owned);
                    self.errors.borrow_mut().push(error);
                    out.push(message);
                    continue;
                }
                None => continue,
            };
            if !to_bool(&result) {
                let own = result.get("message").and_then(Value::as_str);
                out.push(own.or(fallback).unwrap_or("This is not valid.").to_owned());
            }
        }
        out
    }

    fn binding(&self, c: &Map<String, Value>, scope: &[String]) -> Option<Tokens> {
        let path = c.get("value")?.as_object()?.get("@path")?.as_str()?;
        Some(data::resolve(path, scope))
    }

    fn input(&self, c: &Map<String, Value>, scope: &[String], indices: &[usize]) -> Input {
        Input {
            binding: self.binding(c, scope),
            problems: self.problems(c, scope, indices),
        }
    }

    fn accessibility(&self, c: &Map<String, Value>, scope: &[String], indices: &[usize]) -> Accessibility {
        let Some(a) = c.get("@accessibility").and_then(Value::as_object) else {
            return Accessibility::default();
        };
        let text = |name: &str| a.get(name).map(|v| data::text(&self.value(v, scope, indices))).filter(|s| !s.is_empty());
        Accessibility {
            label: text("label"),
            description: text("description"),
            live: a.get("live").and_then(Value::as_str).map(str::to_owned),
            hidden: a.get("hidden").is_some_and(|v| to_bool(&self.value(v, scope, indices))),
        }
    }

    fn children(
        &self,
        value: Option<&Value>,
        scope: &[String],
        indices: &[usize],
        stack: &mut Vec<String>,
    ) -> Vec<Node> {
        match value {
            Some(Value::Array(ids)) => ids
                .iter()
                .filter_map(Value::as_str)
                .map(|id| self.node(id, scope, indices, stack))
                .collect(),
            Some(Value::Object(template)) => {
                let (Some(id), Some(path)) = (
                    template.get("componentId").and_then(Value::as_str),
                    template.get("path").and_then(Value::as_str),
                ) else {
                    return Vec::new();
                };
                let list = data::resolve(path, scope);
                let len = data::get(&self.surface.data, &list)
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                (0..len)
                    .map(|i| {
                        let mut item = list.clone();
                        item.push(i.to_string());
                        let mut at = indices.to_vec();
                        at.push(i);
                        self.node(id, &item, &at, stack)
                    })
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    fn child(&self, c: &Map<String, Value>, name: &str, scope: &[String], indices: &[usize], stack: &mut Vec<String>) -> Box<Node> {
        let id = c.get(name).and_then(Value::as_str).unwrap_or("");
        Box::new(self.node(id, scope, indices, stack))
    }

    fn missing(&self, id: &str, scope: &[String], indices: &[usize]) -> Node {
        make(id, scope, indices, None, Accessibility::default(), Kind::Missing)
    }

    fn node(&self, id: &str, scope: &[String], indices: &[usize], stack: &mut Vec<String>) -> Node {
        let Some(c) = self.surface.component(id) else {
            return self.missing(id, scope, indices);
        };
        {
            let mut count = self.count.borrow_mut();
            *count += 1;
            if *count > MAX_NODES || stack.len() > MAX_DEPTH {
                return self.missing(id, scope, indices);
            }
        }
        if stack.iter().any(|seen| seen == id) {
            self.errors.borrow_mut().push(super::functions::execution(format!(
                "component `{id}` contains itself"
            )));
            return self.missing(id, scope, indices);
        }
        stack.push(id.to_owned());
        let name = c.get("component").and_then(Value::as_str).unwrap_or("");
        let kind = self.kind(name, c, scope, indices, stack);
        stack.pop();
        let accessibility = self.accessibility(c, scope, indices);
        make(id, scope, indices, c.get("weight").and_then(Value::as_f64), accessibility, kind)
    }

    fn kind(&self, name: &str, c: &Map<String, Value>, scope: &[String], indices: &[usize], stack: &mut Vec<String>) -> Kind {
        let string = |name: &str| self.string(c, name, scope, indices);
        let media = |name: &str| {
            c.get(name)
                .map(|v| data::text(&self.value(v, scope, indices)))
                .filter(|url| is_media_url(url))
        };
        match name {
            "Text" => Kind::Text {
                text: string("text"),
                caption: c.get("variant").and_then(Value::as_str) == Some("caption"),
            },
            "Image" => Kind::Image {
                url: media("url"),
                description: string("description"),
                fit: self.literal(c, "fit", "fill"),
                variant: self.literal(c, "variant", "mediumFeature"),
            },
            "Icon" => match c.get("name") {
                Some(Value::Object(map)) if map.contains_key("svgPath") => {
                    Kind::Icon(IconName::Svg(data::text(&self.value(&map["svgPath"], scope, indices))))
                }
                Some(value) => Kind::Icon(IconName::Named(data::text(&self.value(value, scope, indices)))),
                None => Kind::Missing,
            },
            "Video" => Kind::Video {
                url: media("url"),
                poster: media("posterUrl"),
            },
            "AudioPlayer" => Kind::Audio {
                url: media("url"),
                description: string("description"),
            },
            "Row" => Kind::Row {
                children: self.children(c.get("children"), scope, indices, stack),
                justify: self.literal(c, "justify", "start"),
                align: self.literal(c, "align", "stretch"),
            },
            "Column" => Kind::Column {
                children: self.children(c.get("children"), scope, indices, stack),
                justify: self.literal(c, "justify", "start"),
                align: self.literal(c, "align", "stretch"),
            },
            "List" => Kind::List {
                children: self.children(c.get("children"), scope, indices, stack),
                vertical: self.literal(c, "direction", "vertical") == "vertical",
                align: self.literal(c, "align", "stretch"),
            },
            "Card" => Kind::Card(self.child(c, "child", scope, indices, stack)),
            "Tabs" => Kind::Tabs(
                c.get("tabs")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|tab| {
                        let title = tab.get("title").map(|t| data::text(&self.value(t, scope, indices))).unwrap_or_default();
                        let id = tab.get("child").and_then(Value::as_str).unwrap_or("");
                        (title, self.node(id, scope, indices, stack))
                    })
                    .collect(),
            ),
            "Modal" => Kind::Modal {
                trigger: self.child(c, "trigger", scope, indices, stack),
                content: self.child(c, "content", scope, indices, stack),
            },
            "Divider" => Kind::Divider {
                vertical: self.literal(c, "axis", "horizontal") == "vertical",
            },
            "Button" => {
                let problems = self.problems(c, scope, indices);
                Kind::Button {
                    child: self.child(c, "child", scope, indices, stack),
                    variant: self.literal(c, "variant", "default"),
                    enabled: problems.is_empty(),
                    problems,
                }
            }
            "TextField" => Kind::TextField {
                label: string("label"),
                value: string("value"),
                placeholder: string("placeholder"),
                variant: self.literal(c, "variant", "shortText"),
                input: self.input(c, scope, indices),
            },
            "CheckBox" => Kind::CheckBox {
                label: string("label"),
                checked: c.get("value").is_some_and(|v| to_bool(&self.value(v, scope, indices))),
                input: self.input(c, scope, indices),
            },
            "ChoicePicker" => {
                let selected = match c.get("value").map(|v| self.value(v, scope, indices)) {
                    Some(Value::Array(items)) => items.iter().map(data::text).collect(),
                    Some(Value::String(one)) => vec![one],
                    _ => Vec::new(),
                };
                Kind::ChoicePicker {
                    label: string("label"),
                    multiple: self.literal(c, "variant", "mutuallyExclusive") == "multipleSelection",
                    options: c
                        .get("options")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .map(|o| {
                            let label = o.get("label").map(|l| data::text(&self.value(l, scope, indices))).unwrap_or_default();
                            (label, o.get("value").and_then(Value::as_str).unwrap_or("").to_owned())
                        })
                        .collect(),
                    selected,
                    chips: self.literal(c, "displayStyle", "checkbox") == "chips",
                    filterable: self.flag(c, "filterable"),
                    input: self.input(c, scope, indices),
                }
            }
            "Slider" => {
                let min = c.get("min").and_then(Value::as_f64).unwrap_or(0.0);
                Kind::Slider {
                    label: string("label"),
                    min,
                    max: c.get("max").and_then(Value::as_f64).unwrap_or(min),
                    steps: c.get("steps").and_then(Value::as_i64),
                    value: c
                        .get("value")
                        .and_then(|v| to_number(&self.value(v, scope, indices)))
                        .unwrap_or(min),
                    input: self.input(c, scope, indices),
                }
            }
            "DateTimeInput" => Kind::DateTime {
                label: string("label"),
                value: string("value"),
                date: self.flag(c, "enableDate"),
                time: self.flag(c, "enableTime"),
                min: string("min"),
                max: string("max"),
                input: self.input(c, scope, indices),
            },
            other => {
                debug_assert!(component(other).is_none(), "{other} is in the catalog but not resolved");
                Kind::Missing
            }
        }
    }
}

fn make(id: &str, scope: &[String], indices: &[usize], weight: Option<f64>, accessibility: Accessibility, kind: Kind) -> Node {
    Node {
        id: id.to_owned(),
        key: if scope.is_empty() {
            id.to_owned()
        } else {
            format!("{id}@{}", pointer(scope))
        },
        scope: scope.to_vec(),
        indices: indices.to_vec(),
        weight,
        accessibility,
        kind,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn surface(components: Value, data: Value) -> Surface {
        let mut surface = Surface::new("s", Some(BASIC_CATALOG_ID.into()), false);
        let reports = surface.apply_components(components.as_array().unwrap(), "/createSurface");
        assert!(reports.is_empty(), "{reports:?}");
        surface.set_data(data);
        surface
    }

    fn column(node: &Node) -> &[Node] {
        match &node.kind {
            Kind::Column { children, .. } => children,
            other => panic!("expected a column, got {other:?}"),
        }
    }

    #[test]
    fn the_tree_resolves_from_root_with_placeholders_for_what_is_missing() {
        let surface = surface(
            json!([
                {"id": "root", "component": "Column", "children": ["title", "later"]},
                {"id": "title", "component": "Text", "text": {"@call": "formatString", "args": {"value": "Hi ${/name}"}}}
            ]),
            json!({"name": "Ada"}),
        );
        let root = surface.resolve().root.unwrap();
        let kids = column(&root);
        assert!(matches!(&kids[0].kind, Kind::Text { text, .. } if text == "Hi Ada"));
        assert_eq!(kids[1].kind, Kind::Missing);
        // No root, nothing to draw.
        assert!(Surface::new("t", None, false).resolve().root.is_none());
    }

    #[test]
    fn templates_make_a_scope_per_item() {
        let surface = surface(
            json!([
                {"id": "root", "component": "List", "children": {"componentId": "row", "path": "/emps"}},
                {"id": "row", "component": "Column", "children": ["n", "co", "i"]},
                {"id": "n", "component": "Text", "text": {"@path": "name"}},
                {"id": "co", "component": "Text", "text": {"@path": "/company"}},
                {"id": "i", "component": "Text", "text": {"@call": "formatString", "args": {"value": "#${@index(offset: 1)}"}}}
            ]),
            json!({"company": "Acme", "emps": [{"name": "Ada"}, {"name": "Bob"}]}),
        );
        let root = surface.resolve().root.unwrap();
        let Kind::List { children, .. } = &root.kind else { panic!() };
        assert_eq!(children.len(), 2);
        let texts: Vec<String> = children
            .iter()
            .flat_map(column)
            .map(|n| match &n.kind {
                Kind::Text { text, .. } => text.clone(),
                _ => String::new(),
            })
            .collect();
        assert_eq!(texts, ["Ada", "Acme", "#1", "Bob", "Acme", "#2"]);
        assert_ne!(children[0].key, children[1].key);
    }

    #[test]
    fn a_component_that_contains_itself_does_not_loop() {
        let surface = surface(
            json!([{"id": "root", "component": "Card", "child": "inner"},
                   {"id": "inner", "component": "Card", "child": "root"}]),
            json!({}),
        );
        let resolved = surface.resolve();
        assert!(resolved.root.is_some() && !resolved.errors.is_empty());
    }

    #[test]
    fn inputs_report_their_binding_and_failed_checks() {
        let mut surface = surface(
            json!([{"id": "root", "component": "Column", "children": ["f", "b"]},
              {"id": "f", "component": "TextField", "label": "Email", "value": {"@path": "/form/email"},
               "@checks": [{"condition": {"@call": "email", "args": {"value": {"@path": "/form/email"}}}, "message": "Enter an email"}]},
              {"id": "t", "component": "Text", "text": "Send"},
              {"id": "b", "component": "Button", "child": "t", "variant": "primary",
               "action": {"event": {"name": "submit", "userMessage": "Submitted", "context": {"email": {"@path": "/form/email"}}}},
               "@checks": [{"condition": {"@call": "email", "args": {"value": {"@path": "/form/email"}}}}]}]),
            json!({}),
        );
        let root = surface.resolve().root.unwrap();
        let Kind::TextField { input, .. } = &column(&root)[0].kind else { panic!() };
        assert_eq!(input.binding.as_deref(), Some(&["form".to_owned(), "email".to_owned()][..]));
        assert_eq!(input.problems, ["Enter an email"]);
        let Kind::Button { enabled, .. } = &column(&root)[1].kind else { panic!() };
        assert!(!enabled);
        assert!(surface.activate("b", &[], &[], 0).message.is_none());

        // Typing writes through the binding; the button's checks now pass.
        surface.write(&["form".into(), "email".into()], json!("ada@example.com"));
        let root = surface.resolve().root.unwrap();
        let Kind::Button { enabled, .. } = &column(&root)[1].kind else { panic!() };
        assert!(enabled);
        let message = surface.activate("b", &[], &[], 1_780_390_643_000).message.unwrap();
        assert_eq!(
            message,
            json!({"version": "1.0", "action": {"name": "submit", "userMessage": "Submitted", "surfaceId": "s",
                "sourceComponentId": "b", "timestamp": "2026-06-02T08:57:23Z", "context": {"email": "ada@example.com"}}})
        );
    }

    #[test]
    fn local_actions_run_functions_with_activation() {
        let surface = surface(
            json!([{"id": "root", "component": "Button", "child": "t",
                    "action": {"functionCall": {"@call": "openUrl", "args": {"url": "https://example.com"}}}},
                   {"id": "t", "component": "Text", "text": "Open"}]),
            json!({}),
        );
        let activation = surface.activate("root", &[], &[], 0);
        assert_eq!(activation.effects, vec![Effect::OpenUrl("https://example.com".into())]);
        assert!(activation.message.is_none() && activation.errors.is_empty());
    }

    #[test]
    fn data_updates_upsert_delete_and_replace() {
        let mut surface = Surface::new("s", Some(BASIC_CATALOG_ID.into()), false);
        assert!(surface.apply_data(Some("/a/b"), json!(1), "/updateDataModel").is_empty());
        assert_eq!(surface.data(), &json!({"a": {"b": 1}}));
        surface.apply_data(Some("/a/b"), Value::Null, "/updateDataModel");
        assert_eq!(surface.data(), &json!({"a": {}}));
        surface.apply_data(None, json!({"x": 1}), "/updateDataModel");
        assert_eq!(surface.data(), &json!({"x": 1}));
        let bad = surface.apply_data(Some("no-slash"), json!(1), "/updateDataModel");
        assert_eq!(bad[0].path, "/updateDataModel/path");
    }

    #[test]
    fn invalid_components_are_skipped_and_reported_with_their_path() {
        let mut surface = Surface::new("s", Some(BASIC_CATALOG_ID.into()), false);
        let reports = surface.apply_components(
            &[
                json!({"id": "ok", "component": "Text", "text": "fine"}),
                json!({"id": "bad", "component": "Text", "text": 3}),
            ],
            "/updateComponents",
        );
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].path, "/updateComponents/components/1/text");
        assert!(surface.component("ok").is_some() && surface.component("bad").is_none());

        // With no catalog anywhere, nothing renders.
        let mut bare = Surface::new("s", None, false);
        let reports = bare.apply_components(&[json!({"id": "a", "component": "Text", "text": "x"})], "/updateComponents");
        assert_eq!(reports.len(), 1);
        assert!(bare.component("a").is_none());
        let mut explicit = Surface::new("s", None, false);
        let ok = json!({"id": "a", "component": "Text", "text": "x", "@catalogId": BASIC_CATALOG_ID});
        assert!(explicit.apply_components(&[ok], "/updateComponents").is_empty());
    }

    #[test]
    fn media_with_a_disallowed_url_renders_nothing() {
        let surface = surface(
            json!([{"id": "root", "component": "Image", "url": "javascript:alert(1)"}]),
            json!({}),
        );
        let root = surface.resolve().root.unwrap();
        assert!(matches!(root.kind, Kind::Image { url: None, .. }));
    }
}
