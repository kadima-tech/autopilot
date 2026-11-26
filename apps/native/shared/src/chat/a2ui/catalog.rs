//! The A2UI v1.0 basic catalog as data: its components and functions, and the
//! validation of component and function-call JSON against them.
//!
//! This mirrors `catalogs/basic/v1/catalog.json` in the A2UI repository, plus
//! the envelope rules of `common_types.json` (`DynamicValue`, `Action`,
//! `CheckRule`, `ChildList`, `@`-prefixed keys). It is the only catalog this
//! renderer supports, so it is the only one it advertises
//! ([`CAPABILITIES`](super::transport::capabilities)).

use serde_json::{Map, Value};

/// The basic catalog's identifier.
pub const BASIC_CATALOG_ID: &str = "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json";

/// Where a value is wrong: a JSON Pointer relative to the thing validated,
/// and why.
#[derive(Debug, Clone, PartialEq)]
pub struct Violation {
    pub path: String,
    pub message: String,
}

impl Violation {
    pub fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }

    /// The same violation seen from one level up, under `key`.
    pub fn under(mut self, key: &str) -> Self {
        self.path = format!("/{}{}", super::data::escape(key), self.path);
        self
    }
}

type Check = Result<(), Violation>;

/// What a property or argument may hold.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// `DynamicString`.
    Str,
    /// `DynamicNumber`.
    Num,
    /// `DynamicBoolean`.
    Bool,
    /// `DynamicStringList`.
    StrList,
    /// `DynamicValue`: any literal, a binding or a call.
    Value,
    /// Any JSON, unconstrained (a function argument the catalog leaves open).
    Any,
    /// A literal string.
    Literal,
    /// A literal boolean.
    LiteralBool,
    /// A literal number.
    LiteralNum,
    /// A literal integer, at least this large.
    LiteralInt(i64),
    /// A literal string from a fixed set.
    Enum(&'static [&'static str]),
    /// One child component ID.
    Child,
    /// A static list of IDs or a `{componentId, path}` template.
    ChildList,
    Action,
    ChoiceOptions,
    TabList,
    IconName,
}

pub struct Prop {
    pub name: &'static str,
    pub kind: Kind,
    pub required: bool,
}

const fn req(name: &'static str, kind: Kind) -> Prop {
    Prop {
        name,
        kind,
        required: true,
    }
}

const fn opt(name: &'static str, kind: Kind) -> Prop {
    Prop {
        name,
        kind,
        required: false,
    }
}

pub struct ComponentSpec {
    pub name: &'static str,
    pub props: &'static [Prop],
    /// Whether it carries `@checks`.
    pub checkable: bool,
}

const WEIGHT: Prop = opt("weight", Kind::LiteralNum);
const JUSTIFY: &[&str] = &["center", "end", "spaceAround", "spaceBetween", "spaceEvenly", "start", "stretch"];
const ALIGN: &[&str] = &["start", "center", "end", "stretch"];

pub const ICONS: &[&str] = &[
    "accountCircle", "add", "arrowBack", "arrowForward", "attachFile", "calendarToday", "call", "camera",
    "check", "close", "delete", "download", "edit", "event", "error", "fastForward", "favorite",
    "favoriteOff", "folder", "help", "home", "info", "locationOn", "lock", "lockOpen", "mail", "menu",
    "moreVert", "moreHoriz", "notificationsOff", "notifications", "pause", "payment", "person", "phone",
    "photo", "play", "print", "refresh", "rewind", "search", "send", "settings", "share", "shoppingCart",
    "skipNext", "skipPrevious", "star", "starHalf", "starOff", "stop", "upload", "visibility",
    "visibilityOff", "volumeDown", "volumeMute", "volumeOff", "volumeUp", "warning",
];

/// The character an icon is drawn as. The native toolkit has no icon font,
/// so the catalog's names map to Unicode symbols.
pub fn icon_glyph(name: &str) -> &'static str {
    match name {
        "accountCircle" | "person" => "◉",
        "add" => "+",
        "arrowBack" => "←",
        "arrowForward" => "→",
        "attachFile" => "⎘",
        "calendarToday" | "event" => "▦",
        "call" | "phone" => "✆",
        "camera" | "photo" => "▣",
        "check" => "✓",
        "close" => "✕",
        "delete" => "⌫",
        "download" => "⇩",
        "edit" => "✎",
        "error" | "warning" => "⚠",
        "fastForward" | "skipNext" => "⏭",
        "favorite" => "♥",
        "favoriteOff" => "♡",
        "folder" => "▤",
        "help" => "?",
        "home" => "⌂",
        "info" => "ⓘ",
        "locationOn" => "⌖",
        "lock" => "🔒",
        "lockOpen" => "🔓",
        "mail" => "✉",
        "menu" => "☰",
        "moreVert" => "⋮",
        "moreHoriz" => "⋯",
        "notifications" => "🔔",
        "notificationsOff" => "🔕",
        "pause" => "⏸",
        "payment" => "▭",
        "play" => "▶",
        "print" => "⎙",
        "refresh" => "↻",
        "rewind" | "skipPrevious" => "⏮",
        "search" => "⌕",
        "send" => "➤",
        "settings" => "⚙",
        "share" => "⤴",
        "shoppingCart" => "🛒",
        "star" => "★",
        "starHalf" => "⯪",
        "starOff" => "☆",
        "stop" => "■",
        "upload" => "⇧",
        "visibility" => "◔",
        "visibilityOff" => "◌",
        "volumeDown" | "volumeMute" => "🔉",
        "volumeOff" => "🔇",
        "volumeUp" => "🔊",
        _ => "◇",
    }
}

pub const COMPONENTS: &[ComponentSpec] = &[
    ComponentSpec {
        name: "Text",
        checkable: false,
        props: &[req("text", Kind::Str), opt("variant", Kind::Enum(&["caption", "body"])), WEIGHT],
    },
    ComponentSpec {
        name: "Image",
        checkable: false,
        props: &[
            req("url", Kind::Str),
            opt("description", Kind::Str),
            opt("fit", Kind::Enum(&["contain", "cover", "fill", "none", "scaleDown"])),
            opt(
                "variant",
                Kind::Enum(&["icon", "avatar", "smallFeature", "mediumFeature", "largeFeature", "header"]),
            ),
            WEIGHT,
        ],
    },
    ComponentSpec {
        name: "Icon",
        checkable: false,
        props: &[req("name", Kind::IconName), WEIGHT],
    },
    ComponentSpec {
        name: "Video",
        checkable: false,
        props: &[req("url", Kind::Str), opt("posterUrl", Kind::Str), WEIGHT],
    },
    ComponentSpec {
        name: "AudioPlayer",
        checkable: false,
        props: &[req("url", Kind::Str), opt("description", Kind::Str), WEIGHT],
    },
    ComponentSpec {
        name: "Row",
        checkable: false,
        props: &[
            req("children", Kind::ChildList),
            opt("justify", Kind::Enum(JUSTIFY)),
            opt("align", Kind::Enum(ALIGN)),
            WEIGHT,
        ],
    },
    ComponentSpec {
        name: "Column",
        checkable: false,
        props: &[
            req("children", Kind::ChildList),
            opt("justify", Kind::Enum(JUSTIFY)),
            opt("align", Kind::Enum(ALIGN)),
            WEIGHT,
        ],
    },
    ComponentSpec {
        name: "List",
        checkable: false,
        props: &[
            req("children", Kind::ChildList),
            opt("direction", Kind::Enum(&["vertical", "horizontal"])),
            opt("align", Kind::Enum(ALIGN)),
            WEIGHT,
        ],
    },
    ComponentSpec {
        name: "Card",
        checkable: false,
        props: &[req("child", Kind::Child), WEIGHT],
    },
    ComponentSpec {
        name: "Tabs",
        checkable: false,
        props: &[req("tabs", Kind::TabList), WEIGHT],
    },
    ComponentSpec {
        name: "Modal",
        checkable: false,
        props: &[req("trigger", Kind::Child), req("content", Kind::Child), WEIGHT],
    },
    ComponentSpec {
        name: "Divider",
        checkable: false,
        props: &[opt("axis", Kind::Enum(&["horizontal", "vertical"])), WEIGHT],
    },
    ComponentSpec {
        name: "Button",
        checkable: true,
        props: &[
            req("child", Kind::Child),
            opt("variant", Kind::Enum(&["default", "primary", "borderless"])),
            req("action", Kind::Action),
            WEIGHT,
        ],
    },
    ComponentSpec {
        name: "TextField",
        checkable: true,
        props: &[
            req("label", Kind::Str),
            req("value", Kind::Str),
            opt("placeholder", Kind::Str),
            opt("variant", Kind::Enum(&["longText", "number", "shortText", "obscured"])),
            WEIGHT,
        ],
    },
    ComponentSpec {
        name: "CheckBox",
        checkable: true,
        props: &[req("label", Kind::Str), req("value", Kind::Bool), WEIGHT],
    },
    ComponentSpec {
        name: "ChoicePicker",
        checkable: true,
        props: &[
            opt("label", Kind::Str),
            opt("variant", Kind::Enum(&["multipleSelection", "mutuallyExclusive"])),
            req("options", Kind::ChoiceOptions),
            req("value", Kind::StrList),
            opt("displayStyle", Kind::Enum(&["checkbox", "chips"])),
            opt("filterable", Kind::LiteralBool),
            WEIGHT,
        ],
    },
    ComponentSpec {
        name: "Slider",
        checkable: true,
        props: &[
            opt("label", Kind::Str),
            opt("min", Kind::LiteralNum),
            req("max", Kind::LiteralNum),
            req("value", Kind::Num),
            opt("steps", Kind::LiteralInt(1)),
            WEIGHT,
        ],
    },
    ComponentSpec {
        name: "DateTimeInput",
        checkable: true,
        props: &[
            req("value", Kind::Str),
            opt("enableDate", Kind::LiteralBool),
            opt("enableTime", Kind::LiteralBool),
            opt("min", Kind::Str),
            opt("max", Kind::Str),
            opt("label", Kind::Str),
            WEIGHT,
        ],
    },
];

pub fn component(name: &str) -> Option<&'static ComponentSpec> {
    COMPONENTS.iter().find(|spec| spec.name == name)
}

/// Who may call a function, from `allowedCallers` in its catalog definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Callers {
    RendererOnly,
    AgentOnly,
    RendererOrAgent,
}

pub struct FunctionSpec {
    pub name: &'static str,
    pub args: &'static [Prop],
    /// Of these, at least one must be given (`anyOf` in the catalog).
    pub one_of: &'static [&'static str],
    pub callers: Callers,
    pub requires_user_activation: bool,
}

const fn function(name: &'static str, args: &'static [Prop]) -> FunctionSpec {
    FunctionSpec {
        name,
        args,
        one_of: &[],
        callers: Callers::RendererOnly,
        requires_user_activation: false,
    }
}

pub const FUNCTIONS: &[FunctionSpec] = &[
    function("required", &[req("value", Kind::Any)]),
    function("regex", &[req("value", Kind::Str), req("pattern", Kind::Literal)]),
    FunctionSpec {
        one_of: &["min", "max"],
        ..function(
            "length",
            &[req("value", Kind::Str), opt("min", Kind::LiteralInt(0)), opt("max", Kind::LiteralInt(0))],
        )
    },
    FunctionSpec {
        one_of: &["min", "max"],
        ..function(
            "numeric",
            &[req("value", Kind::Num), opt("min", Kind::LiteralNum), opt("max", Kind::LiteralNum)],
        )
    },
    function("email", &[req("value", Kind::Str)]),
    function("formatString", &[req("value", Kind::Str)]),
    function(
        "formatNumber",
        &[req("value", Kind::Num), opt("decimals", Kind::Num), opt("grouping", Kind::Bool)],
    ),
    function(
        "formatCurrency",
        &[
            req("value", Kind::Num),
            req("currency", Kind::Str),
            opt("decimals", Kind::Num),
            opt("grouping", Kind::Bool),
        ],
    ),
    function("formatDate", &[req("value", Kind::Value), req("format", Kind::Str)]),
    function(
        "pluralize",
        &[
            req("value", Kind::Num),
            opt("zero", Kind::Str),
            opt("one", Kind::Str),
            opt("two", Kind::Str),
            opt("few", Kind::Str),
            opt("many", Kind::Str),
            req("other", Kind::Str),
        ],
    ),
    FunctionSpec {
        requires_user_activation: true,
        ..function("openUrl", &[req("url", Kind::Str)])
    },
    function("and", &[req("values", Kind::Bool)]),
    function("or", &[req("values", Kind::Bool)]),
    function("not", &[req("value", Kind::Bool)]),
];

pub fn function_spec(name: &str) -> Option<&'static FunctionSpec> {
    FUNCTIONS.iter().find(|spec| spec.name == name)
}

// ---- validation --------------------------------------------------------------

fn fail(message: impl Into<String>) -> Check {
    Err(Violation::new("", message))
}

fn object<'a>(value: &'a Value, what: &str) -> Result<&'a Map<String, Value>, Violation> {
    value
        .as_object()
        .ok_or_else(|| Violation::new("", format!("{what} must be an object")))
}

/// Whether a key is one of the reserved `@` directives (a single leading `@`).
fn reserved_key(key: &str) -> bool {
    key.strip_prefix('@').is_some_and(|rest| !rest.starts_with('@'))
}

/// An identifier per UAX #31 (approximated by Unicode letters, digits and `_`).
pub fn is_identifier(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || c == '_')
}

fn is_binding(map: &Map<String, Value>) -> bool {
    map.contains_key("@path")
}

fn is_call(map: &Map<String, Value>) -> bool {
    map.contains_key("@call")
}

fn check_binding(map: &Map<String, Value>) -> Check {
    if map.len() != 1 || !map.get("@path").is_some_and(Value::is_string) {
        return fail("a data binding is exactly {\"@path\": <string>}");
    }
    Ok(())
}

/// Validate a `FunctionCall`.
pub fn check_call(map: &Map<String, Value>) -> Check {
    if let Some(extra) = map.keys().find(|k| !matches!(k.as_str(), "@call" | "catalogId" | "args")) {
        return Err(Violation::new(format!("/{extra}"), format!("`{extra}` is not part of a function call")));
    }
    let name = map
        .get("@call")
        .and_then(Value::as_str)
        .ok_or_else(|| Violation::new("/@call", "`@call` must be a string"))?;
    if let Some(id) = map.get("catalogId") {
        if id.as_str() != Some(BASIC_CATALOG_ID) {
            return Err(Violation::new("/catalogId", "this renderer only supports the basic catalog"));
        }
    }
    let args = match map.get("args") {
        None => None,
        Some(args) => Some(object(args, "`args`").map_err(|v| v.under("args"))?),
    };
    if name == "@index" {
        let allowed: &[Prop] = &[opt("offset", Kind::Num)];
        return check_props(args, allowed, &[], "args", true);
    }
    let spec = function_spec(name)
        .ok_or_else(|| Violation::new("/@call", format!("`{name}` is not a function of the basic catalog")))?;
    check_props(args, spec.args, spec.one_of, "args", true)
}

/// Validate an object of properties against `props`.
fn check_props(
    values: Option<&Map<String, Value>>,
    props: &[Prop],
    one_of: &[&str],
    under: &str,
    strict: bool,
) -> Check {
    let empty = Map::new();
    let values = values.unwrap_or(&empty);
    for prop in props {
        match values.get(prop.name) {
            Some(value) => check_kind(value, prop.kind)
                .map_err(|v| v.under(prop.name))
                .map_err(|v| if under.is_empty() { v } else { v.under(under) })?,
            None if prop.required => {
                return Err(Violation::new(
                    format!("/{under}"),
                    format!("`{}` is required", prop.name),
                ));
            }
            None => {}
        }
    }
    if !one_of.is_empty() && !one_of.iter().any(|name| values.contains_key(*name)) {
        return Err(Violation::new(
            format!("/{under}"),
            format!("one of {} is required", one_of.join(", ")),
        ));
    }
    if strict {
        if let Some(extra) = values.keys().find(|k| !props.iter().any(|p| p.name == k.as_str())) {
            return Err(Violation::new(format!("/{under}/{extra}"), format!("`{extra}` is not allowed here")));
        }
    }
    Ok(())
}

fn check_child_id(value: &Value) -> Check {
    match value.as_str() {
        Some(id) if !id.is_empty() => Ok(()),
        _ => fail("a child must be a component ID string"),
    }
}

/// Validate one value of the given kind.
pub fn check_kind(value: &Value, kind: Kind) -> Check {
    match kind {
        Kind::Any => Ok(()),
        Kind::Literal => value.is_string().then_some(()).ok_or_else(|| Violation::new("", "must be a string")),
        Kind::LiteralBool => value.is_boolean().then_some(()).ok_or_else(|| Violation::new("", "must be a boolean")),
        Kind::LiteralNum => value.is_number().then_some(()).ok_or_else(|| Violation::new("", "must be a number")),
        Kind::LiteralInt(min) => match value.as_i64() {
            Some(n) if n >= min => Ok(()),
            _ => fail(format!("must be an integer of at least {min}")),
        },
        Kind::Enum(allowed) => match value.as_str() {
            Some(s) if allowed.contains(&s) => Ok(()),
            _ => fail(format!("must be one of: {}", allowed.join(", "))),
        },
        Kind::Child => check_child_id(value),
        Kind::ChildList => match value {
            Value::Array(items) => items
                .iter()
                .enumerate()
                .try_for_each(|(ix, item)| check_child_id(item).map_err(|v| v.under(&ix.to_string()))),
            Value::Object(map) => {
                let template = map.get("componentId").zip(map.get("path"));
                match template {
                    Some((id, path))
                        if map.len() == 2 && id.as_str().is_some_and(|s| !s.is_empty()) && path.is_string() =>
                    {
                        Ok(())
                    }
                    _ => fail("a child template is exactly {\"componentId\": <id>, \"path\": <string>}"),
                }
            }
            _ => fail("children must be a list of IDs or a template"),
        },
        Kind::Str | Kind::Num | Kind::Bool | Kind::StrList | Kind::Value => check_dynamic(value, kind),
        Kind::Action => check_action(value),
        Kind::ChoiceOptions => {
            let items = value.as_array().ok_or_else(|| Violation::new("", "options must be an array"))?;
            for (ix, item) in items.iter().enumerate() {
                let one = |v: Violation| v.under(&ix.to_string());
                let map = object(item, "an option").map_err(one)?;
                let valid = map.len() == 2
                    && map.get("value").is_some_and(Value::is_string)
                    && map.get("label").is_some_and(|label| check_dynamic(label, Kind::Str).is_ok());
                if !valid {
                    return Err(one(Violation::new("", "an option is exactly {\"label\": <string>, \"value\": <string>}")));
                }
            }
            Ok(())
        }
        Kind::TabList => {
            let items = value.as_array().filter(|a| !a.is_empty()).ok_or_else(|| Violation::new("", "tabs must be a non-empty array"))?;
            for (ix, item) in items.iter().enumerate() {
                let one = |v: Violation| v.under(&ix.to_string());
                let map = object(item, "a tab").map_err(one)?;
                let valid = map.len() == 2
                    && map.get("child").is_some_and(|c| check_child_id(c).is_ok())
                    && map.get("title").is_some_and(|t| check_dynamic(t, Kind::Str).is_ok());
                if !valid {
                    return Err(one(Violation::new("", "a tab is exactly {\"title\": <string>, \"child\": <id>}")));
                }
            }
            Ok(())
        }
        Kind::IconName => match value {
            Value::String(name) if ICONS.contains(&name.as_str()) => Ok(()),
            Value::String(_) => fail("not an icon of the basic catalog"),
            Value::Object(map) if is_binding(map) => check_binding(map),
            Value::Object(map) if map.len() == 1 && map.contains_key("svgPath") => {
                check_dynamic(&map["svgPath"], Kind::Str).map_err(|v| v.under("svgPath"))
            }
            _ => fail("an icon name is a catalog name, a binding or {\"svgPath\": …}"),
        },
    }
}

/// Validate a dynamic value of kind `Str`, `Num`, `Bool`, `StrList` or `Value`.
pub fn check_dynamic(value: &Value, kind: Kind) -> Check {
    if let Value::Object(map) = value {
        if is_binding(map) {
            return check_binding(map);
        }
        if is_call(map) {
            return check_call(map);
        }
        if let Some(key) = map.keys().find(|k| reserved_key(k)) {
            return fail(format!("`{key}` is reserved; write a literal `@` as `@@`"));
        }
        if kind == Kind::Value {
            return Ok(());
        }
        return fail("expected a literal, a data binding or a function call");
    }
    let literal = match kind {
        Kind::Str => value.is_string(),
        Kind::Num => value.is_number(),
        Kind::Bool => value.is_boolean(),
        Kind::StrList => value.as_array().is_some_and(|items| items.iter().all(Value::is_string)),
        _ => value.is_string() || value.is_number() || value.is_boolean() || value.is_array(),
    };
    if literal {
        Ok(())
    } else {
        fail(match kind {
            Kind::Str => "must be a string, a data binding or a function call",
            Kind::Num => "must be a number, a data binding or a function call",
            Kind::Bool => "must be a boolean, a data binding or a function call",
            Kind::StrList => "must be a list of strings, a data binding or a function call",
            _ => "must be a literal, a data binding or a function call",
        })
    }
}

fn check_action(value: &Value) -> Check {
    let map = object(value, "an action")?;
    if map.len() != 1 {
        return fail("an action is exactly one of {\"event\": …} or {\"functionCall\": …}");
    }
    if let Some(call) = map.get("functionCall") {
        let call = object(call, "`functionCall`").map_err(|v| v.under("functionCall"))?;
        return check_call(call).map_err(|v| v.under("functionCall"));
    }
    let event = map
        .get("event")
        .ok_or_else(|| Violation::new("", "an action is exactly one of {\"event\": …} or {\"functionCall\": …}"))?;
    let at = |v: Violation| v.under("event");
    let event = object(event, "`event`").map_err(at)?;
    if let Some(extra) = event.keys().find(|k| !matches!(k.as_str(), "name" | "userMessage" | "context")) {
        return Err(at(Violation::new(format!("/{extra}"), format!("`{extra}` is not part of an event"))));
    }
    if !event.get("name").is_some_and(Value::is_string) {
        return Err(at(Violation::new("/name", "`name` is required")));
    }
    if let Some(message) = event.get("userMessage") {
        check_dynamic(message, Kind::Str).map_err(|v| at(v.under("userMessage")))?;
    }
    if let Some(context) = event.get("context") {
        let context = object(context, "`context`").map_err(|v| at(v.under("context")))?;
        for (key, value) in context {
            check_dynamic(value, Kind::Value).map_err(|v| at(v.under(key).under("context")))?;
        }
    }
    Ok(())
}

fn check_checks(value: &Value) -> Check {
    let items = value.as_array().ok_or_else(|| Violation::new("", "`@checks` must be an array"))?;
    for (ix, item) in items.iter().enumerate() {
        let one = |v: Violation| v.under(&ix.to_string());
        let map = object(item, "a check").map_err(one)?;
        if let Some(extra) = map.keys().find(|k| !matches!(k.as_str(), "condition" | "message")) {
            return Err(one(Violation::new(format!("/{extra}"), format!("`{extra}` is not part of a check"))));
        }
        let condition = map.get("condition").ok_or_else(|| one(Violation::new("", "`condition` is required")))?;
        match condition {
            Value::Object(c) if is_binding(c) => check_binding(c),
            Value::Object(c) if is_call(c) => check_call(c),
            _ => fail("a condition is a data binding or a function call"),
        }
        .map_err(|v| one(v.under("condition")))?;
        if map.get("message").is_some_and(|m| !m.is_string()) {
            return Err(one(Violation::new("/message", "`message` must be a string")));
        }
    }
    Ok(())
}

fn check_extensions(value: &Value) -> Check {
    let map = object(value, "`@metadata`")?;
    if let Some(extra) = map.keys().find(|k| *k != "extensions") {
        return Err(Violation::new(format!("/{extra}"), "only `extensions` is allowed"));
    }
    if let Some(extensions) = map.get("extensions") {
        let extensions = object(extensions, "`extensions`").map_err(|v| v.under("extensions"))?;
        if let Some(bad) = extensions.keys().find(|k| !is_identifier(k)) {
            return Err(Violation::new(format!("/extensions/{bad}"), "extension keys must be identifiers"));
        }
    }
    Ok(())
}

/// Validate one component object of an `updateComponents`/`createSurface`
/// list, including its envelope keys. The catalog is resolved by the caller.
pub fn check_component(value: &Value) -> Check {
    let map = object(value, "a component")?;
    let id = map
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| Violation::new("/id", "`id` must be a string"))?;
    if !is_identifier(id) {
        return Err(Violation::new("/id", "a component ID must be an identifier (letters, digits, `_`)"));
    }
    let name = map
        .get("component")
        .and_then(Value::as_str)
        .ok_or_else(|| Violation::new("/component", "`component` must be a string"))?;
    if name == "Surface" {
        return Err(Violation::new("/component", "`Surface` is reserved and cannot be sent"));
    }
    let spec = component(name)
        .ok_or_else(|| Violation::new("/component", format!("`{name}` is not a component of the basic catalog")))?;
    if let Some(id) = map.get("@catalogId") {
        if id.as_str() != Some(BASIC_CATALOG_ID) {
            return Err(Violation::new("/@catalogId", "this renderer only supports the basic catalog"));
        }
    }
    if let Some(accessibility) = map.get("@accessibility") {
        check_accessibility(accessibility).map_err(|v| v.under("@accessibility"))?;
    }
    if let Some(metadata) = map.get("@metadata") {
        check_extensions(metadata).map_err(|v| v.under("@metadata"))?;
    }
    if let Some(checks) = map.get("@checks") {
        if !spec.checkable {
            return Err(Violation::new("/@checks", format!("`{name}` has no checks")));
        }
        check_checks(checks).map_err(|v| v.under("@checks"))?;
    }
    for prop in spec.props {
        match map.get(prop.name) {
            Some(value) => check_kind(value, prop.kind).map_err(|v| v.under(prop.name))?,
            None if prop.required => {
                return Err(Violation::new("", format!("`{}` is required on {name}", prop.name)));
            }
            None => {}
        }
    }
    if let Some(extra) = map.keys().find(|k| {
        !matches!(k.as_str(), "id" | "component" | "@catalogId" | "@accessibility" | "@metadata" | "@checks")
            && !spec.props.iter().any(|p| p.name == k.as_str())
    }) {
        return Err(Violation::new(format!("/{extra}"), format!("`{extra}` is not a property of {name}")));
    }
    Ok(())
}

fn check_accessibility(value: &Value) -> Check {
    let map = object(value, "`@accessibility`")?;
    for (key, value) in map {
        match key.as_str() {
            "label" | "description" => check_dynamic(value, Kind::Str),
            "hidden" => check_dynamic(value, Kind::Bool),
            "live" => check_kind(value, Kind::Enum(&["off", "polite", "assertive"])),
            _ => fail(format!("`{key}` is not an accessibility attribute")),
        }
        .map_err(|v| v.under(key))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_valid_component_passes() {
        let ok = json!({"id": "name_field", "component": "TextField", "label": "Name",
            "value": {"@path": "/form/name"}, "variant": "shortText",
            "@checks": [{"condition": {"@call": "required", "args": {"value": {"@path": "/form/name"}}}, "message": "Required"}],
            "@accessibility": {"label": "Your name", "live": "polite"}});
        assert_eq!(check_component(&ok), Ok(()));
    }

    #[test]
    fn components_are_checked_against_the_catalog() {
        let cases = [
            (json!({"id": "a", "component": "Carousel"}), "/component"),
            (json!({"id": "a", "component": "Text"}), ""),
            (json!({"id": "a", "component": "Text", "text": 5}), "/text"),
            (json!({"id": "a", "component": "Text", "text": "x", "colour": "red"}), "/colour"),
            (json!({"id": "a", "component": "Text", "text": "x", "variant": "h1"}), "/variant"),
            (json!({"id": "a", "component": "Text", "text": "x", "@checks": []}), "/@checks"),
            (json!({"id": "a-b", "component": "Text", "text": "x"}), "/id"),
            (json!({"id": "a", "component": "Surface"}), "/component"),
            (json!({"id": "a", "component": "TextField", "label": "L"}), ""),
            (json!({"id": "a", "component": "Row", "children": {"componentId": "x"}}), "/children"),
            (json!({"id": "a", "component": "Text", "text": {"@path": "/a", "x": 1}}), "/text"),
            (json!({"id": "a", "component": "Text", "text": {"@oops": 1}}), "/text"),
            (json!({"id": "a", "component": "Text", "text": {"@call": "nope"}}), "/text/@call"),
            (
                json!({"id": "a", "component": "Button", "child": "t", "action": {"event": {"name": "x", "extra": 1}}}),
                "/action/event/extra",
            ),
            (json!({"id": "a", "component": "Text", "text": "x", "@catalogId": "other"}), "/@catalogId"),
            (json!({"id": "a", "component": "Icon", "name": "nope"}), "/name"),
        ];
        for (component, path) in cases {
            let violation = check_component(&component).expect_err(&component.to_string());
            assert_eq!(violation.path, path, "{component}: {}", violation.message);
        }
    }

    #[test]
    fn function_calls_are_checked_against_their_definitions() {
        let ok = |call: Value| check_call(call.as_object().unwrap());
        assert!(ok(json!({"@call": "formatString", "args": {"value": "Hi ${/n}"}})).is_ok());
        assert!(ok(json!({"@call": "@index", "args": {"offset": 1}})).is_ok());
        assert!(ok(json!({"@call": "length", "args": {"value": "x"}})).is_err());
        assert!(ok(json!({"@call": "length", "args": {"value": "x", "min": 1}})).is_ok());
        assert!(ok(json!({"@call": "regex", "args": {"value": "x"}})).is_err());
        assert!(ok(json!({"@call": "pluralize", "args": {"value": 1, "one": "a"}})).is_err());
        assert!(ok(json!({"@call": "not", "args": {"value": true, "x": 1}})).is_err());
    }

    #[test]
    fn literal_objects_escape_a_leading_at() {
        assert!(check_dynamic(&json!({"@@path": 1, "plain": 2}), Kind::Value).is_ok());
        assert!(check_dynamic(&json!({"@path": "/a"}), Kind::Value).is_ok());
        assert!(check_dynamic(&json!({"path": "/a"}), Kind::Value).is_ok());
        assert!(check_dynamic(&json!({"@x": 1}), Kind::Value).is_err());
    }

    #[test]
    fn every_basic_component_and_function_is_declared() {
        assert_eq!(COMPONENTS.len(), 18);
        assert_eq!(FUNCTIONS.len(), 14);
        assert!(FUNCTIONS.iter().all(|f| f.callers == Callers::RendererOnly));
        assert!(function_spec("openUrl").is_some_and(|f| f.requires_user_activation));
    }

    #[test]
    fn every_catalog_icon_has_a_glyph() {
        assert!(ICONS.iter().all(|name| icon_glyph(name) != "◇"), "an icon has no glyph");
        assert_eq!(icon_glyph("not-an-icon"), "◇");
    }
}
