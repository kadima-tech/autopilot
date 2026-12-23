use autopilot_contracts::needs::parse_rules;
use serde_json::{json, Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub field: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub prose: bool,
}

pub const ENTRIES: [Entry; 11] = [
    Entry {
        field: "setup",
        label: "Install dependencies",
        hint: "Run in every fresh checkout before the agent starts, and again when the lockfile changes. Left unset, it is worked out from the lockfile.",
        prose: false,
    },
    Entry { field: "run", label: "Run the application", hint: "One command, run without a shell in the checkout.", prose: false },
    Entry { field: "runFake", label: "Run with fake data", hint: "The same, started on seeded data.", prose: false },
    Entry { field: "runReal", label: "Run with real data", hint: "The same, against real data.", prose: false },
    Entry { field: "build", label: "Build it", hint: "How to build the project.", prose: false },
    Entry { field: "test", label: "Run the tests", hint: "One command that exits non-zero when a test fails.", prose: false },
    Entry {
        field: "capture",
        label: "Take a screenshot",
        hint: "Writes one PNG to {out}; {route} is the screen to show. It must work with the screen locked or asleep.",
        prose: false,
    },
    Entry { field: "toolchains", label: "Toolchains", hint: "Compilers, package managers and system tools the project needs.", prose: true },
    Entry {
        field: "needs",
        label: "What the computer must have",
        hint: "One rule a line: docker for all work here, or apps/ios/** -> macos, xcode>=16 for work in one folder. Work waits for a computer that has it.",
        prose: true,
    },
    Entry { field: "rules", label: "Rules for agents", hint: "What every agent working in this project follows.", prose: true },
    Entry {
        field: "release",
        label: "Release runbook",
        hint: "How a release happens here, step by step: what to check, how the version is cut and published, how it is deployed. The Release button's agent checks first and then follows these steps; without them there is nothing to release by.",
        prose: true,
    },
];

pub const TITLE: &str = "Playbook";
pub const INTRO: &str = "How to run, test and screenshot this project. Every agent starts a run with it, and the Check tab runs these commands in a workstream's checkout. An agent that works out a missing command records it here; an entry it recorded says so until you change it.";
pub const UNSET: &str = "Not set";
pub const CHANGES_TITLE: &str = "Recent changes";
pub const RECENT_CHANGES: usize = 5;
pub const SAVE: &str = "Save playbook";
pub const SAVED: &str = "Playbook saved. Runs started from now on begin with it.";
pub const SAVE_FAILED: &str = "Could not save the playbook.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    pub by_pm: bool,
    pub run_id: String,
    pub at: String,
    pub note: Option<String>,
}

fn playbook(configuration: &Map<String, Value>) -> Option<&Map<String, Value>> {
    configuration.get("playbook").and_then(Value::as_object)
}

pub fn text(configuration: &Map<String, Value>, field: &str) -> String {
    playbook(configuration)
        .and_then(|playbook| playbook.get(field))
        .and_then(Value::as_str)
        .map(|text| text.trim().to_owned())
        .unwrap_or_default()
}

pub fn recorded(configuration: &Map<String, Value>, field: &str) -> Option<Recorded> {
    let mark = playbook(configuration)?
        .get("recorded")?
        .get(field)?
        .as_object()?;
    let by_pm = match mark.get("by").and_then(Value::as_str)? {
        "agent" => false,
        "pm" => true,
        _ => return None,
    };
    Some(Recorded {
        by_pm,
        run_id: mark.get("runId")?.as_str()?.to_owned(),
        at: mark.get("at")?.as_str()?.to_owned(),
        note: mark
            .get("note")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|note| !note.is_empty())
            .map(str::to_owned),
    })
}

pub fn recorded_line(recorded: &Recorded, when: &str) -> String {
    let who = if recorded.by_pm {
        "the project manager"
    } else {
        "an agent"
    };
    let base = format!("Recorded by {who} ({}) {when}.", recorded.run_id);
    match &recorded.note {
        Some(note) => format!("{base} Its note: {note}"),
        None => base,
    }
}

pub fn recent_changes(
    configuration: &Map<String, Value>,
    limit: usize,
    when: impl Fn(&str) -> String,
) -> Vec<String> {
    let Some(history) = playbook(configuration)
        .and_then(|playbook| playbook.get("history"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    history
        .iter()
        .rev()
        .filter_map(|change| {
            let field = change.get("field")?.as_str()?;
            let label = ENTRIES
                .iter()
                .find(|entry| entry.field == field)
                .map_or(field, |entry| entry.label);
            let who = match change.get("by")?.as_str()? {
                "pm" => "the project manager",
                "agent" => "an agent",
                _ => "you",
            };
            let verb = change.get("change")?.as_str()?;
            let shown = |key: &str| {
                change
                    .get(key)
                    .and_then(Value::as_str)
                    .map_or_else(|| "nothing".to_owned(), |text| format!("\"{}\"", clip(text)))
            };
            let detail = if change.get("before").is_some() || change.get("after").is_some() {
                format!(": {} → {}", shown("before"), shown("after"))
            } else {
                String::new()
            };
            Some(format!(
                "{label}: {verb} by {who} {}{detail}",
                when(change.get("at")?.as_str()?)
            ))
        })
        .take(limit)
        .collect()
}

const CLIP: usize = 80;

pub fn clip(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    if line.chars().count() > CLIP || text.trim().lines().count() > 1 {
        format!("{}…", line.chars().take(CLIP).collect::<String>())
    } else {
        line.to_owned()
    }
}

pub fn dirty(configuration: &Map<String, Value>, drafts: &[String]) -> bool {
    ENTRIES
        .iter()
        .zip(drafts)
        .any(|(entry, draft)| draft.trim() != text(configuration, entry.field))
}

pub fn problem(drafts: &[String]) -> Option<String> {
    ENTRIES.iter().zip(drafts).find_map(|(entry, draft)| match entry.field {
        "capture" if !draft.trim().is_empty() && !draft.contains("{out}") => Some("The screenshot command must contain {out}, the PNG it writes.".to_owned()),
        "needs" => parse_rules(draft).err(),
        _ => None,
    })
}

pub fn save_payload(project_id: &str, configuration: &Map<String, Value>, drafts: &[String]) -> Value {
    let mut configuration = configuration.clone();
    let mut playbook = playbook(&configuration).cloned().unwrap_or_default();
    for (entry, draft) in ENTRIES.iter().zip(drafts) {
        let draft = draft.trim();
        if draft.is_empty() {
            playbook.remove(entry.field);
        } else {
            playbook.insert(entry.field.to_owned(), Value::String(draft.to_owned()));
        }
    }
    configuration.insert("playbook".to_owned(), Value::Object(playbook));
    json!({ "projectId": project_id, "configuration": configuration })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    fn drafts(configuration: &Map<String, Value>) -> Vec<String> {
        ENTRIES.iter().map(|entry| text(configuration, entry.field)).collect()
    }

    fn set(drafts: &mut [String], field: &str, value: &str) {
        let index = ENTRIES.iter().position(|entry| entry.field == field).unwrap();
        drafts[index] = value.to_owned();
    }

    #[test]
    fn entries_read_from_the_configuration() {
        let configuration = config(json!({ "playbook": { "test": " pnpm test ", "runFake": 3 } }));
        assert_eq!(text(&configuration, "test"), "pnpm test");
        assert_eq!(text(&configuration, "runFake"), "");
        assert_eq!(text(&config(json!({})), "test"), "");
    }

    #[test]
    fn an_agents_mark_is_read_and_worded() {
        let configuration = config(json!({ "playbook": {
            "capture": "app --capture {out}",
            "recorded": {
                "capture": { "by": "agent", "runId": "run_7", "workstreamId": "ws_1", "at": "2026-11-19T10:00:00Z", "note": " No title bar. " },
                "test": { "by": "operator", "runId": "x", "at": "y" }
            }
        } }));
        let mark = recorded(&configuration, "capture").unwrap();
        assert_eq!(mark.run_id, "run_7");
        assert_eq!(
            recorded_line(&mark, "2 hours ago"),
            "Recorded by an agent (run_7) 2 hours ago. Its note: No title bar."
        );
        assert_eq!(recorded(&configuration, "test"), None);
        assert_eq!(recorded(&configuration, "run"), None);
        let bare = Recorded {
            by_pm: false,
            run_id: "run_1".into(),
            at: String::new(),
            note: None,
        };
        assert_eq!(
            recorded_line(&bare, "just now"),
            "Recorded by an agent (run_1) just now."
        );
    }

    #[test]
    fn the_pms_mark_and_the_recent_changes_are_worded() {
        let configuration = config(json!({ "playbook": {
            "recorded": { "run": { "by": "pm", "runId": "turn_3", "at": "2026-12-01T10:00:00Z" } },
            "history": [
                { "field": "run", "change": "added", "by": "pm", "at": "2026-12-01T10:00:00Z" },
                { "field": "test", "change": "replaced", "by": "user", "at": "2026-12-02T10:00:00Z" }
            ]
        } }));
        assert_eq!(
            recorded_line(&recorded(&configuration, "run").unwrap(), "now"),
            "Recorded by the project manager (turn_3) now."
        );
        assert_eq!(
            recent_changes(&configuration, 5, |at| format!("at {at}")),
            vec![
                "Run the tests: replaced by you at 2026-12-02T10:00:00Z",
                "Run the application: added by the project manager at 2026-12-01T10:00:00Z"
            ]
        );
        assert_eq!(
            recent_changes(&configuration, 1, |_| String::new()).len(),
            1
        );
        assert!(recent_changes(&config(json!({})), 5, |_| String::new()).is_empty());
        let replaced = config(json!({ "playbook": { "history": [
            { "field": "test", "change": "replaced", "by": "pm", "at": "t", "before": "make check", "after": "cargo test" }
        ] } }));
        assert_eq!(
            recent_changes(&replaced, 5, |_| "now".into()),
            vec!["Run the tests: replaced by the project manager now: \"make check\" → \"cargo test\""]
        );
    }

    #[test]
    fn unchanged_drafts_are_clean_and_an_edit_is_dirty() {
        let configuration = config(json!({ "playbook": { "test": "pnpm test" } }));
        let mut edited = drafts(&configuration);
        assert!(!dirty(&configuration, &edited));
        set(&mut edited, "test", "pnpm test ");
        assert!(!dirty(&configuration, &edited), "whitespace is not a change");
        set(&mut edited, "run", "pnpm dev");
        assert!(dirty(&configuration, &edited));
    }

    #[test]
    fn a_capture_without_its_output_is_a_problem() {
        let mut edited = drafts(&config(json!({})));
        assert_eq!(problem(&edited), None);
        set(&mut edited, "capture", "screencapture shot.png");
        assert!(problem(&edited).unwrap().contains("{out}"));
        set(&mut edited, "capture", "app --capture {out}");
        assert_eq!(problem(&edited), None);
    }

    #[test]
    fn a_need_nobody_can_read_is_a_problem() {
        let mut edited = drafts(&config(json!({})));
        set(&mut edited, "needs", "docker\napps/ios/** -> macos, xcode>=16");
        assert_eq!(problem(&edited), None);
        set(&mut edited, "needs", "Use a Mac for iOS");
        assert!(problem(&edited).unwrap().contains("is not a need"));
    }

    #[test]
    fn saving_replaces_the_entries_and_keeps_everything_else() {
        let configuration = config(json!({
            "harness": { "id": "claude" },
            "playbook": { "test": "pnpm test", "build": "pnpm build", "recorded": { "test": { "by": "agent", "runId": "r", "at": "t" } } }
        }));
        let mut edited = drafts(&configuration);
        set(&mut edited, "build", "");
        set(&mut edited, "capture", " app --capture {out} ");
        assert_eq!(
            save_payload("proj_1", &configuration, &edited),
            json!({ "projectId": "proj_1", "configuration": {
                "harness": { "id": "claude" },
                "playbook": {
                    "test": "pnpm test",
                    "recorded": { "test": { "by": "agent", "runId": "r", "at": "t" } },
                    "capture": "app --capture {out}"
                }
            } })
        );
    }
}
