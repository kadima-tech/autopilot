//! `autopilot desktop …`: the run's virtual desktop.
//!
//! Each operation posts to `<grant url>/<op>`; the control plane relays it to
//! the worker the run is on, which owns the virtual machine. A screenshot
//! comes back as a PNG and is written to a file the agent can look at and
//! publish with `autopilot image add`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use serde_json::{json, Map, Value};

use super::{post, Auth, ToolOutcome, TOOL_FILE_DIR};

/// The operation and its body, from the words after `desktop`.
pub(super) fn parse(args: &[String]) -> Result<(String, Value, Option<PathBuf>), String> {
    let Some(op) = args.first() else {
        return Err("desktop supports start, status, screenshot, click, type, key, exec, open and stop".into());
    };
    let rest = &args[1..];
    let mut body = Map::new();
    let mut out = None;
    match op.as_str() {
        "start" | "status" | "stop" => {
            if !rest.is_empty() {
                return Err(format!("desktop {op} takes no arguments"));
            }
        }
        "screenshot" => match rest {
            [] => {}
            [flag, path] if flag == "--out" => out = Some(PathBuf::from(path)),
            _ => return Err("desktop screenshot takes only --out FILE".into()),
        },
        "click" => {
            let mut numbers = Vec::new();
            for arg in rest {
                match arg.as_str() {
                    "--right" => {
                        body.insert("button".into(), json!("right"));
                    }
                    "--middle" => {
                        body.insert("button".into(), json!("middle"));
                    }
                    "--double" => {
                        body.insert("double".into(), json!(true));
                    }
                    number => numbers.push(number.parse::<f64>().map_err(|_| format!("{number:?} is not a coordinate"))?),
                }
            }
            let [x, y] = numbers[..] else { return Err("desktop click needs x and y, in the screenshot's pixels".into()) };
            body.insert("x".into(), json!(x));
            body.insert("y".into(), json!(y));
        }
        "type" => {
            let text = rest.join(" ");
            if text.is_empty() {
                return Err("desktop type needs the text to type".into());
            }
            body.insert("text".into(), json!(text));
        }
        "key" => {
            let [key] = rest else { return Err("desktop key needs one key, such as return, ctrl+q or cmd+q".into()) };
            body.insert("key".into(), json!(key));
        }
        "exec" => {
            let mut words = rest;
            if let [flag, seconds, tail @ ..] = words {
                if flag == "--timeout" {
                    let seconds: u64 = seconds.parse().map_err(|_| "--timeout needs a number of seconds".to_owned())?;
                    body.insert("timeoutSeconds".into(), json!(seconds));
                    words = tail;
                }
            }
            if words.first().is_some_and(|word| word == "--") {
                words = &words[1..];
            }
            let command = words.join(" ");
            if command.trim().is_empty() {
                return Err("desktop exec needs a command: autopilot desktop exec -- <command>".into());
            }
            body.insert("command".into(), json!(command));
        }
        "open" => {
            let Some((path, tail)) = rest.split_first() else { return Err("desktop open needs a path in this checkout".into()) };
            body.insert("path".into(), json!(absolute(path)));
            let app_args: &[String] = match tail {
                [] => &[],
                [dashes, args @ ..] if dashes == "--" => args,
                _ => return Err("pass the app's arguments after --: autopilot desktop open <path> -- <args…>".into()),
            };
            if !app_args.is_empty() {
                body.insert("args".into(), json!(app_args));
            }
        }
        other => return Err(format!("unknown desktop operation {other:?}: use start, status, screenshot, click, type, key, exec, open or stop")),
    }
    Ok((op.clone(), Value::Object(body), out))
}

/// A path the agent gave, made absolute against its working directory, which may not be the checkout's root.
fn absolute(path: &str) -> String {
    let raw = Path::new(path);
    if raw.is_absolute() {
        return path.to_owned();
    }
    std::env::current_dir().map(|dir| dir.join(raw).display().to_string()).unwrap_or_else(|_| path.to_owned())
}

/// How long to wait for the control plane: a little longer than the worker may take.
fn wait_for(op: &str, body: &Value) -> Duration {
    let minutes = |n: u64| Duration::from_secs(n * 60);
    match op {
        "start" => minutes(16),
        "open" => minutes(6),
        "exec" => Duration::from_secs(body.get("timeoutSeconds").and_then(Value::as_u64).unwrap_or(120).min(30 * 60) + 60),
        _ => minutes(3),
    }
}

pub(super) async fn run(args: &[String], url: &str, auth: &Auth) -> ToolOutcome {
    let (op, body, out) = match parse(args) {
        Ok(parsed) => parsed,
        Err(message) => return ToolOutcome::usage(&message),
    };
    let auth = Auth { token: auth.token.clone(), timeout: wait_for(&op, &body).max(auth.timeout) };
    let data = match post(&format!("{}/{op}", url.trim_end_matches('/')), &auth, &body).await {
        Ok(data) => data,
        Err(message) => return ToolOutcome::fail(message),
    };
    let result = data.get("result").cloned().unwrap_or(data);
    let output = result.get("output").and_then(Value::as_str).unwrap_or_default().trim_end().to_owned();
    let mut lines = vec![output];
    if let Some(shot) = result.get("screenshot") {
        let name = shot.get("name").and_then(Value::as_str).unwrap_or("desktop.png");
        let Some(data) = shot.get("data").and_then(Value::as_str) else { return ToolOutcome::fail("the desktop returned no picture".into()) };
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data.trim()) else {
            return ToolOutcome::fail("the desktop returned a picture that is not valid base64".into());
        };
        let path = out.unwrap_or_else(|| std::env::current_dir().unwrap_or_default().join(TOOL_FILE_DIR).join(safe_name(name)));
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(error) = std::fs::write(&path, bytes) {
            return ToolOutcome::fail(format!("could not write {}: {error}", path.display()));
        }
        lines.push(format!("Saved {}", path.display()));
    }
    if let Some(code) = result.get("exitCode").and_then(Value::as_i64) {
        if code != 0 {
            return ToolOutcome { stdout: lines, stderr: Vec::new(), code: code.clamp(1, 255) as i32 };
        }
    }
    ToolOutcome::print(lines)
}

fn safe_name(name: &str) -> String {
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '-' }).collect();
    let safe = safe.trim_start_matches('.');
    if safe.is_empty() { "desktop.png".to_owned() } else { safe.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn parses_each_operation() {
        assert_eq!(parse(&words("start")).unwrap().1, json!({}));
        assert_eq!(parse(&words("click 10 20.5 --right --double")).unwrap().1, json!({ "x": 10.0, "y": 20.5, "button": "right", "double": true }));
        assert_eq!(parse(&words("type hello world")).unwrap().1, json!({ "text": "hello world" }));
        assert_eq!(parse(&words("key cmd+q")).unwrap().1, json!({ "key": "cmd+q" }));
        assert_eq!(parse(&words("exec --timeout 30 -- ls -la /tmp")).unwrap().1, json!({ "command": "ls -la /tmp", "timeoutSeconds": 30 }));
        let (_, open, _) = parse(&words("open /abs/App.app -- --api http://h")).unwrap();
        assert_eq!(open, json!({ "path": "/abs/App.app", "args": ["--api", "http://h"] }));
        let (_, _, out) = parse(&words("screenshot --out /tmp/s.png")).unwrap();
        assert_eq!(out, Some(PathBuf::from("/tmp/s.png")));
    }

    #[test]
    fn refuses_what_it_cannot_send() {
        assert!(parse(&[]).is_err());
        assert!(parse(&words("click 10")).is_err());
        assert!(parse(&words("click ten 20")).is_err());
        assert!(parse(&words("key cmd q")).is_err());
        assert!(parse(&words("exec")).is_err());
        assert!(parse(&words("start now")).is_err());
        assert!(parse(&words("open a b")).is_err());
        assert!(parse(&words("reboot")).is_err());
    }

    #[test]
    fn a_relative_path_is_from_the_working_directory() {
        let (_, body, _) = parse(&words("open target/debug/app")).unwrap();
        let path = body["path"].as_str().unwrap();
        assert!(Path::new(path).is_absolute() && path.ends_with("target/debug/app"));
    }

    #[test]
    fn waits_long_enough_for_each_operation() {
        assert_eq!(wait_for("start", &json!({})), Duration::from_secs(16 * 60));
        assert_eq!(wait_for("exec", &json!({ "timeoutSeconds": 30 })), Duration::from_secs(90));
        assert_eq!(wait_for("click", &json!({})), Duration::from_secs(180));
    }
}
