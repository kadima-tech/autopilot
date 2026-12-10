//! JSON Pointers (RFC 6901), plus paths relative to a template's collection scope.

use serde_json::{Map, Value};

pub type Tokens = Vec<String>;

fn unescape(token: &str) -> String {
    token.replace("~1", "/").replace("~0", "~")
}

pub fn escape(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

pub fn pointer(tokens: &[String]) -> String {
    tokens.iter().map(|t| format!("/{}", escape(t))).collect()
}

/// `""` and `"/"` are the whole document.
pub fn parse_absolute(path: &str) -> Option<Tokens> {
    if path.is_empty() || path == "/" {
        return Some(Vec::new());
    }
    let rest = path.strip_prefix('/')?;
    Some(rest.split('/').map(unescape).collect())
}

/// A path not starting with `/` is relative to the collection scope's item.
pub fn resolve(path: &str, scope: &[String]) -> Tokens {
    if let Some(tokens) = parse_absolute(path).filter(|_| path.starts_with('/')) {
        return tokens;
    }
    let mut tokens: Tokens = scope.to_vec();
    if !path.is_empty() {
        tokens.extend(path.split('/').map(unescape));
    }
    tokens
}

pub fn get<'a>(root: &'a Value, tokens: &[String]) -> Option<&'a Value> {
    let mut at = root;
    for token in tokens {
        at = match at {
            Value::Object(map) => map.get(token)?,
            Value::Array(items) => items.get(token.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(at)
}

/// `false` when the path runs into a scalar or a missing array index.
pub fn set(root: &mut Value, tokens: &[String], value: Value) -> bool {
    let Some((last, parents)) = tokens.split_last() else {
        *root = value;
        return true;
    };
    let mut at = root;
    for token in parents {
        at = match step(at, token) {
            Some(next) => next,
            None => return false,
        };
    }
    match at {
        Value::Object(map) => {
            map.insert(last.clone(), value);
            true
        }
        Value::Array(items) => match last.parse::<usize>() {
            Ok(ix) if ix < items.len() => {
                items[ix] = value;
                true
            }
            Ok(ix) if ix == items.len() => {
                items.push(value);
                true
            }
            _ => false,
        },
        Value::Null => {
            *at = Value::Object(Map::from_iter([(last.clone(), value)]));
            true
        }
        _ => false,
    }
}

fn step<'a>(at: &'a mut Value, token: &str) -> Option<&'a mut Value> {
    if at.is_null() {
        *at = Value::Object(Map::new());
    }
    match at {
        Value::Object(map) => Some(map.entry(token.to_owned()).or_insert(Value::Null)),
        Value::Array(items) => items.get_mut(token.parse::<usize>().ok()?),
        _ => None,
    }
}

/// Removing the empty path empties the document.
pub fn remove(root: &mut Value, tokens: &[String]) {
    let Some((last, parents)) = tokens.split_last() else {
        *root = Value::Object(Map::new());
        return;
    };
    let mut at = root;
    for token in parents {
        at = match at {
            Value::Object(map) => match map.get_mut(token) {
                Some(next) => next,
                None => return,
            },
            Value::Array(items) => match token.parse::<usize>().ok().and_then(|i| items.get_mut(i)) {
                Some(next) => next,
                None => return,
            },
            _ => return,
        };
    }
    match at {
        Value::Object(map) => {
            map.shift_remove(last);
        }
        Value::Array(items) => {
            if let Ok(ix) = last.parse::<usize>() {
                if ix < items.len() {
                    items.remove(ix);
                }
            }
        }
        _ => {}
    }
}

pub fn text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn t(path: &str) -> Tokens {
        parse_absolute(path).unwrap()
    }

    #[test]
    fn pointers_follow_rfc_6901() {
        assert_eq!(t(""), Vec::<String>::new());
        assert_eq!(t("/"), Vec::<String>::new());
        assert_eq!(t("/a~1b/c~0d"), vec!["a/b", "c~d"]);
        assert_eq!(pointer(&["a/b".into(), "c~d".into()]), "/a~1b/c~0d");
        assert!(parse_absolute("name").is_none());
    }

    #[test]
    fn relative_paths_resolve_in_the_collection_scope() {
        let scope = vec!["employees".to_owned(), "1".to_owned()];
        assert_eq!(resolve("name", &scope), vec!["employees", "1", "name"]);
        assert_eq!(resolve("/company", &scope), vec!["company"]);
        assert_eq!(resolve("", &scope), scope);
    }

    #[test]
    fn set_upserts_and_creates_the_path() {
        let mut data = json!({});
        assert!(set(&mut data, &t("/form/rep"), json!("Ada")));
        assert_eq!(data, json!({"form": {"rep": "Ada"}}));
        assert!(set(&mut data, &t("/list"), json!([1])));
        assert!(set(&mut data, &t("/list/1"), json!(2)));
        assert!(!set(&mut data, &t("/list/5"), json!(9)));
        assert!(!set(&mut data, &t("/form/rep/x"), json!(1)));
        assert_eq!(get(&data, &t("/list/1")), Some(&json!(2)));
        assert!(set(&mut data, &[], json!({"fresh": true})));
        assert_eq!(data, json!({"fresh": true}));
    }

    #[test]
    fn remove_deletes_a_key() {
        let mut data = json!({"a": {"b": 1, "c": 2}, "l": [1, 2, 3]});
        remove(&mut data, &t("/a/b"));
        remove(&mut data, &t("/l/0"));
        remove(&mut data, &t("/missing/deep"));
        assert_eq!(data, json!({"a": {"c": 2}, "l": [2, 3]}));
    }

    #[test]
    fn values_read_as_text() {
        assert_eq!(text(&json!(null)), "");
        assert_eq!(text(&json!(1.5)), "1.5");
        assert_eq!(text(&json!(true)), "true");
        assert_eq!(text(&json!([1, "a"])), r#"[1,"a"]"#);
    }
}
