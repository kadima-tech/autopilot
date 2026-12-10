//! JSON Schema for every `#[contract]` and `#[view]` type, read by the docs portal
//! from `tools/dev-portal/contracts.json` (`pnpm contracts:docs` writes it).

use std::collections::{BTreeMap, HashMap};

use serde_json::{json, Map, Value};

use crate::schema::{NumberCheck, Schema, StringCheck};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Contract,
    View,
}

#[doc(hidden)]
pub struct Entry {
    pub path: &'static str,
    pub name: &'static str,
    pub kind: Kind,
    pub build: fn(&mut Docs) -> Value,
    pub schema: Option<fn() -> &'static Schema>,
}

inventory::collect!(Entry);

/// A Rust type as JSON Schema: inline, or a `$ref` to its component.
pub trait DocType {
    fn doc_type(docs: &mut Docs) -> Value;
}

pub struct Docs {
    names: HashMap<&'static str, String>,
    entries: HashMap<&'static str, &'static Entry>,
    by_schema: HashMap<usize, &'static str>,
    schemas: BTreeMap<String, Value>,
}

fn component_ref(name: &str) -> Value {
    json!({ "$ref": format!("#/components/schemas/{name}") })
}

fn module_name(path: &str) -> String {
    let module = path.rsplit("::").nth(1).unwrap_or_default();
    module.split('_').map(|part| part[..1].to_uppercase() + &part[1..]).collect()
}

impl Default for Docs {
    fn default() -> Self {
        Self::new()
    }
}

impl Docs {
    /// A name taken by a view and a contract goes to the view, as the type a
    /// reader meets; the contract becomes `<Name>Input`. Two types of one kind
    /// and name are told apart by their module.
    pub fn new() -> Self {
        let all: Vec<&'static Entry> = inventory::iter::<Entry>.into_iter().collect();
        let mut by_name: BTreeMap<&str, Vec<&'static Entry>> = BTreeMap::new();
        for entry in &all {
            by_name.entry(entry.name).or_default().push(entry);
        }
        let mut names = HashMap::new();
        for (name, entries) in by_name {
            for entry in &entries {
                let same_kind = entries.iter().filter(|other| other.kind == entry.kind).count();
                let mut component = name.to_string();
                if entries.len() > 1 && entry.kind == Kind::Contract && entries.iter().any(|other| other.kind == Kind::View) {
                    component.push_str("Input");
                }
                if same_kind > 1 {
                    component = format!("{}{}", module_name(entry.path), component);
                }
                names.insert(entry.path, component);
            }
        }
        let entries: HashMap<_, _> = all.iter().map(|entry| (entry.path, *entry)).collect();
        let by_schema = all.iter().filter_map(|entry| entry.schema.map(|schema| (schema() as *const Schema as usize, entry.path))).collect();
        Docs { names, entries, by_schema, schemas: BTreeMap::new() }
    }

    /// Every component's name, by the Rust path of its type.
    pub fn component_names(&self) -> impl Iterator<Item = &str> {
        self.names.values().map(String::as_str)
    }

    /// The `$ref` to a type's component, building it on first use.
    pub fn reference(&mut self, path: &'static str) -> Value {
        let name = self.names.get(path).cloned().unwrap_or_else(|| panic!("{path} is not a documented type"));
        if !self.schemas.contains_key(&name) {
            self.schemas.insert(name.clone(), Value::Null);
            let entry = self.entries[path];
            let schema = (entry.build)(self);
            self.schemas.insert(name.clone(), schema);
        }
        component_ref(&name)
    }

    /// Builds the component of that name, if a type has it.
    pub fn request(&mut self, name: &str) -> bool {
        let Some((path, _)) = self.names.iter().find(|(_, component)| component.as_str() == name) else {
            return false;
        };
        let path = *path;
        self.reference(path);
        true
    }

    pub fn into_schemas(self) -> BTreeMap<String, Value> {
        self.schemas
    }

    pub fn schemas(&self) -> &BTreeMap<String, Value> {
        &self.schemas
    }

    /// The properties and required list of the object a schema is or refers to.
    pub fn object_parts(&mut self, schema: Value) -> (Map<String, Value>, Vec<Value>) {
        let resolved = match schema.get("$ref").and_then(Value::as_str) {
            Some(reference) => self.schemas.get(reference.trim_start_matches("#/components/schemas/")).cloned().unwrap_or(Value::Null),
            None => schema,
        };
        let properties = resolved.get("properties").and_then(Value::as_object).cloned().unwrap_or_default();
        let required = resolved.get("required").and_then(Value::as_array).cloned().unwrap_or_default();
        (properties, required)
    }

    /// What a contract schema accepts, as zod's `toJSONSchema` with `io: "input"` writes it.
    pub fn input(&mut self, schema: &Schema) -> Value {
        match schema {
            Schema::String(checks) => {
                let mut out = json!({ "type": "string" });
                for check in checks {
                    match check {
                        StringCheck::Min(bound) => out["minLength"] = json!(bound.value),
                        StringCheck::Max(bound) => out["maxLength"] = json!(bound.value),
                        StringCheck::Regex { display, .. } => out["pattern"] = json!(display.trim_matches('/')),
                        StringCheck::StartsWith(prefix) => out["pattern"] = json!(format!("^{}.*", regex::escape(prefix))),
                        StringCheck::Trim | StringCheck::Lowercase => {}
                    }
                }
                out
            }
            Schema::Number { int, checks } => {
                let mut out = json!({ "type": if *int { "integer" } else { "number" } });
                for check in checks {
                    match check {
                        NumberCheck::Min(bound) => out["minimum"] = js_number(bound.value),
                        NumberCheck::Max(bound) => out["maximum"] = js_number(bound.value),
                        NumberCheck::Positive => out["exclusiveMinimum"] = json!(0),
                    }
                }
                out
            }
            Schema::Boolean => json!({ "type": "boolean" }),
            Schema::Unknown => json!({}),
            Schema::Literal(value) => json!({ "type": json_type(value), "const": value }),
            Schema::Enum(values) => json!({ "type": "string", "enum": values }),
            Schema::Array { item, min, max } => {
                let mut out = json!({ "type": "array", "items": self.input(item) });
                if let Some(min) = min {
                    out["minItems"] = json!(min.value);
                }
                if let Some(max) = max {
                    out["maxItems"] = json!(max.value);
                }
                out
            }
            Schema::Record { key, value } => {
                let mut out = json!({ "type": "object", "additionalProperties": self.input(value) });
                if let Some(key) = key {
                    out["propertyNames"] = self.input(key);
                }
                out
            }
            Schema::Object(fields) | Schema::LooseObject(fields) => {
                let mut properties = Map::new();
                let mut required = Vec::new();
                for field in fields {
                    if !matches!(field.schema(), Schema::Optional(_) | Schema::Default(..)) {
                        required.push(json!(field.name()));
                    }
                    properties.insert(field.name().to_string(), self.input(field.schema()));
                }
                let mut out = json!({ "type": "object", "properties": properties });
                if !required.is_empty() {
                    out["required"] = Value::Array(required);
                }
                if matches!(schema, Schema::LooseObject(_)) {
                    out["additionalProperties"] = json!({});
                }
                out
            }
            Schema::Optional(inner) | Schema::Refine(inner, _) | Schema::Coerce(inner) => self.input(inner),
            Schema::Nullable(inner) => json!({ "anyOf": [self.input(inner), { "type": "null" }] }),
            Schema::Default(inner, value) => {
                let mut out = self.input(inner);
                if out.get("$ref").is_some() {
                    out = json!({ "allOf": [out] });
                }
                out["default"] = value.clone();
                out
            }
            Schema::DiscriminatedUnion { key, variants } => {
                let members: Vec<Value> = variants
                    .iter()
                    .map(|(tag, variant)| {
                        let tagged = json!({ "type": "object", "properties": { key: { "type": "string", "const": tag } }, "required": [key] });
                        json!({ "allOf": [tagged, self.input(&Schema::Ref(variant))] })
                    })
                    .collect();
                json!({ "oneOf": members })
            }
            Schema::Union(members) => json!({ "anyOf": members.iter().map(|member| self.input(member)).collect::<Vec<_>>() }),
            Schema::Ref(inner) => match self.by_schema.get(&(*inner as *const Schema as usize)).copied() {
                Some(path) => self.reference(path),
                None => self.input(inner),
            },
        }
    }
}

fn js_number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

fn json_type(value: &Value) -> &'static str {
    match value {
        Value::String(_) => "string",
        Value::Number(_) => "number",
        Value::Bool(_) => "boolean",
        Value::Null => "null",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// A doc comment as one paragraph per blank-line-separated block.
pub fn doc_text(lines: &[&str]) -> String {
    let mut paragraphs: Vec<String> = vec![String::new()];
    for line in lines {
        let line = line.trim();
        if line.is_empty() {
            if !paragraphs.last().unwrap().is_empty() {
                paragraphs.push(String::new());
            }
            continue;
        }
        let current = paragraphs.last_mut().unwrap();
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(line);
    }
    paragraphs.retain(|paragraph| !paragraph.is_empty());
    paragraphs.join("\n\n")
}

/// Adds a description to a schema; a `$ref` is wrapped, since siblings of `$ref` are ignored.
pub fn described(schema: Value, doc: &str) -> Value {
    if doc.is_empty() {
        return schema;
    }
    if schema.get("$ref").is_some() {
        return json!({ "allOf": [schema], "description": doc });
    }
    let mut schema = schema;
    if let Value::Object(map) = &mut schema {
        map.insert("description".into(), json!(doc));
    }
    schema
}

/// A view or contract struct: `{ type: object, properties, required }`.
pub fn object(doc: &str, fields: Vec<(String, Value, bool, String)>, rest: bool) -> Value {
    let mut properties = Map::new();
    let mut required = Vec::new();
    for (name, schema, is_required, field_doc) in fields {
        if is_required {
            required.push(json!(name));
        }
        properties.insert(name, described(schema, &field_doc));
    }
    let mut out = json!({ "type": "object", "properties": properties });
    if !required.is_empty() {
        out["required"] = Value::Array(required);
    }
    if rest {
        out["additionalProperties"] = json!({});
    }
    described(out, doc)
}

/// A contract struct's input schema with its doc comments on the fields.
pub fn documented_input(docs: &mut Docs, schema: &Schema, doc: &str, field_docs: &[(&str, String)]) -> Value {
    let mut out = docs.input(schema);
    if let Some(properties) = out.get_mut("properties").and_then(Value::as_object_mut) {
        for (name, field_doc) in field_docs {
            if let Some(property) = properties.get_mut(*name) {
                *property = described(property.take(), field_doc);
            }
        }
    }
    described(out, doc)
}

pub fn nullable(schema: Value) -> Value {
    json!({ "anyOf": [schema, { "type": "null" }] })
}

macro_rules! leaf {
    ($schema:tt => $($ty:ty),*) => {
        $(impl DocType for $ty {
            fn doc_type(_: &mut Docs) -> Value {
                json!($schema)
            }
        })*
    };
}

leaf!({ "type": "string" } => String, str, &str, std::path::PathBuf);
leaf!({ "type": "boolean" } => bool);
leaf!({ "type": "number" } => f64, f32);
leaf!({ "type": "integer" } => i64, i32, i16, i8, u64, u32, u16, u8, usize, isize);
leaf!({} => Value);

impl<T: DocType + ?Sized> DocType for Box<T> {
    fn doc_type(docs: &mut Docs) -> Value {
        T::doc_type(docs)
    }
}

impl<T: DocType + ?Sized> DocType for std::sync::Arc<T> {
    fn doc_type(docs: &mut Docs) -> Value {
        T::doc_type(docs)
    }
}

impl<T: DocType> DocType for Option<T> {
    fn doc_type(docs: &mut Docs) -> Value {
        nullable(T::doc_type(docs))
    }
}

impl<T: DocType> DocType for Vec<T> {
    fn doc_type(docs: &mut Docs) -> Value {
        json!({ "type": "array", "items": T::doc_type(docs) })
    }
}

impl<T: DocType> DocType for [T] {
    fn doc_type(docs: &mut Docs) -> Value {
        json!({ "type": "array", "items": T::doc_type(docs) })
    }
}

impl<K, V: DocType> DocType for BTreeMap<K, V> {
    fn doc_type(docs: &mut Docs) -> Value {
        json!({ "type": "object", "additionalProperties": V::doc_type(docs) })
    }
}

impl<K, V: DocType, S> DocType for HashMap<K, V, S> {
    fn doc_type(docs: &mut Docs) -> Value {
        json!({ "type": "object", "additionalProperties": V::doc_type(docs) })
    }
}

impl<K, V: DocType, S> DocType for indexmap::IndexMap<K, V, S> {
    fn doc_type(docs: &mut Docs) -> Value {
        json!({ "type": "object", "additionalProperties": V::doc_type(docs) })
    }
}

impl DocType for Map<String, Value> {
    fn doc_type(_: &mut Docs) -> Value {
        json!({ "type": "object", "additionalProperties": {} })
    }
}

impl<A: DocType, B: DocType> DocType for (A, B) {
    fn doc_type(docs: &mut Docs) -> Value {
        let items = vec![A::doc_type(docs), B::doc_type(docs)];
        json!({ "type": "array", "prefixItems": items, "minItems": 2, "maxItems": 2 })
    }
}

/// Everything the docs portal reads from the contracts, as `tools/dev-portal/contracts.json` holds it.
pub fn export() -> Value {
    use crate::{commands, mcp, stream, workspace};
    let mut docs = Docs::new();
    let commands: Vec<Value> = commands::CommandInput::TYPES
        .iter()
        .zip(commands::CommandInput::DOCS)
        .map(|(kind, doc)| {
            let schema = commands::command_payload_schema(kind).expect("every command type has a payload schema");
            json!({ "type": kind, "description": doc_text(&doc.lines().collect::<Vec<_>>()), "payload": docs.input(&Schema::Ref(schema)) })
        })
        .collect();
    let scopes: Vec<Value> = mcp::McpScope::ALL
        .iter()
        .map(|scope| json!({ "scope": scope.as_str(), "label": scope.label(), "default": mcp::MCP_DEFAULT_SCOPES.contains(scope) }))
        .collect();
    let stream: Vec<Value> = stream::STREAM_MESSAGES.iter().map(|message| json!({ "kind": message.kind, "fields": message.fields, "description": message.doc })).collect();
    let mut paths: Vec<&'static str> = docs.names.keys().copied().collect();
    paths.sort_unstable();
    for path in paths {
        docs.reference(path);
    }
    let mut schemas = docs.into_schemas();
    let messages: Vec<Value> = stream::STREAM_MESSAGES
        .iter()
        .map(|message| {
            let mut properties = Map::new();
            properties.insert("kind".into(), json!({ "type": "string", "const": message.kind }));
            for field in message.fields {
                properties.insert((*field).into(), json!({}));
            }
            let mut required = vec![json!("kind")];
            required.extend(message.fields.iter().map(|field| json!(field)));
            described(json!({ "type": "object", "properties": properties, "required": required }), message.doc)
        })
        .collect();
    schemas.insert("StreamMessage".into(), json!({ "description": "What `/api/stream` sends a client.", "oneOf": messages }));
    json!({
        "commands": commands,
        "mcp": { "tools": mcp::mcp_tools(), "scopes": scopes },
        "stream": stream,
        "plugins": {
            "manifestFile": workspace::PLUGIN_MANIFEST_FILE,
            "manifestVersion": workspace::MANIFEST_VERSION,
            "serverApiVersion": workspace::SERVER_PLUGIN_API_VERSION,
            "workerApiVersion": workspace::WORKER_PLUGIN_API_VERSION,
            "contributionKinds": workspace::CONTRIBUTION_KINDS,
            "approvedPermissions": workspace::APPROVED_PERMISSIONS,
            "permissions": {
                "workerExecute": workspace::PERMISSION_WORKER_EXECUTE,
                "agentsExtend": workspace::PERMISSION_AGENTS_EXTEND,
                "tasksWrite": workspace::PERMISSION_TASKS_WRITE,
            },
        },
        "schemas": schemas,
    })
}
