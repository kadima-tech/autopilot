//! One tool call as a transcript row: its title, its meta text and what it
//! expands into. A lenient reader over the `ToolCallView` the control plane
//! projects (`toolCallView` in `packages/contracts/src/chat.ts`); nothing here
//! reconstructs content the call did not record.

use super::{ChatEntry, WidgetKind};
use crate::present::{count_noun, format_elapsed};
use serde_json::Value;

/// The caption under a read excerpt.
pub const EXCERPT_CAPTION: &str = "Recorded read excerpt · not the entire file";
/// The nested row under an edit's diff.
pub const CHANGE_CONTEXT: &str = "Change context";

/// What a command's output lays out when its row opens, so a
/// 64,000-character output never costs more than this to render.
pub const PREVIEW: Limit = Limit {
    lines: 20,
    chars: 4_000,
};
/// The bound of a read excerpt, and of the output behind the nested
/// "Output" row.
pub const FULL: Limit = Limit {
    lines: 400,
    chars: 24_000,
};
/// The bound of the command itself after `$`.
pub const COMMAND: Limit = Limit {
    lines: 8,
    chars: 1_000,
};
/// Diff rows shown before the rest is counted instead of drawn.
pub const DIFF_ROWS: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limit {
    pub lines: usize,
    pub chars: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolContent {
    /// `output` is what the call printed, even when empty.
    Recorded,
    /// Nothing was captured.
    Missing,
    /// An intent-only surface: command, output, range and edit are absent on
    /// purpose, which is not the same as not recorded.
    Withheld,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolEdit<'a> {
    pub path: &'a str,
    pub additions: i64,
    pub deletions: i64,
    pub diff: &'a str,
}

/// The mono text after a row's title.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolMeta {
    /// `+A −D` of an edit, shown in green and red before `text`.
    pub changes: Option<(i64, i64)>,
    /// `8s · exit 0`, `lines 84–91 · 2s`, `content not recorded`, `running`.
    pub text: String,
    pub failed: bool,
}

/// What a row expands into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolBody<'a> {
    /// Nothing to expand: a withheld call, or one with nothing to show.
    None,
    /// `$ command` and what it printed. `finished` is false while it runs.
    Command {
        command: Option<&'a str>,
        output: &'a str,
        finished: bool,
    },
    /// The lines a read returned, numbered from `start`.
    Excerpt { start: i64, output: &'a str },
    /// A unified diff.
    Edit(ToolEdit<'a>),
    /// The call recorded no content; the sentence says so.
    NotRecorded(String),
}

/// A `tool.call` entry's widget data, read in place.
#[derive(Debug, Clone, Copy)]
pub struct ToolCall<'a> {
    data: &'a Value,
}

fn number(value: Option<&Value>) -> Option<i64> {
    let number = value?.as_f64()?;
    number.is_finite().then(|| number.round() as i64)
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(path)
}

/// `8s`, `1m 24s`; under a second is `<1s`.
pub fn duration_text(ms: i64) -> String {
    match format_elapsed(0, ms / 1000) {
        text if text.is_empty() => "<1s".to_owned(),
        text => text,
    }
}

impl<'a> ToolCall<'a> {
    pub fn of(entry: &'a ChatEntry) -> Option<Self> {
        let widget = entry.widget.as_ref()?;
        (widget.kind == WidgetKind::ToolCall).then_some(Self { data: &widget.data })
    }

    pub fn from_data(data: &'a Value) -> Self {
        Self { data }
    }

    fn text(&self, key: &str) -> &'a str {
        self.data.get(key).and_then(Value::as_str).unwrap_or("")
    }

    pub fn name(&self) -> &'a str {
        match self.text("name") {
            "" => "tool",
            name => name,
        }
    }

    pub fn ok(&self) -> bool {
        self.data.get("ok") != Some(&Value::Bool(false))
    }

    /// The call was announced and its result has not arrived.
    pub fn started(&self) -> bool {
        self.text("status") == "started"
    }

    /// A payload from before the contract carried `content` is recorded when
    /// it has output and missing otherwise.
    pub fn content(&self) -> ToolContent {
        match self.text("content") {
            "recorded" => ToolContent::Recorded,
            "withheld" => ToolContent::Withheld,
            "missing" => ToolContent::Missing,
            _ if self.output().is_empty() && self.edit().is_none() => ToolContent::Missing,
            _ => ToolContent::Recorded,
        }
    }

    pub fn duration_ms(&self) -> Option<i64> {
        number(self.data.get("durationMs")).filter(|ms| *ms >= 0)
    }

    pub fn exit_code(&self) -> Option<i64> {
        number(self.data.get("exitCode"))
    }

    pub fn command(&self) -> Option<&'a str> {
        Some(self.text("command")).filter(|command| !command.is_empty())
    }

    pub fn output(&self) -> &'a str {
        self.text("output")
    }

    /// The 1-based inclusive lines a read returned.
    pub fn range(&self) -> Option<(i64, i64)> {
        let range = self.data.get("range")?;
        let (start, end) = (number(range.get("start"))?, number(range.get("end"))?);
        (start >= 1 && end >= start).then_some((start, end))
    }

    pub fn edit(&self) -> Option<ToolEdit<'a>> {
        let edit = self.data.get("edit").filter(|edit| edit.is_object())?;
        let text = |key: &str| edit.get(key).and_then(Value::as_str).unwrap_or("");
        Some(ToolEdit {
            path: text("path"),
            additions: number(edit.get("additions")).unwrap_or(0),
            deletions: number(edit.get("deletions")).unwrap_or(0),
            diff: text("diff"),
        })
    }

    /// `^read(_?file)?$`, the worker's `READ_TOOL`.
    fn is_read(&self) -> bool {
        matches!(
            self.name().to_ascii_lowercase().as_str(),
            "read" | "readfile" | "read_file"
        )
    }

    /// `Bash · inspect conversation widgets`, or the name alone when the
    /// surface withholds the intent.
    pub fn title(&self) -> String {
        let intent = match self.text("intent").trim() {
            "" => self.edit().map(|edit| basename(edit.path)).unwrap_or(""),
            intent => intent,
        };
        if intent.is_empty() {
            self.name().to_owned()
        } else {
            format!("{} · {intent}", self.name())
        }
    }

    /// `running` is a started call in a burst that is still live; the row
    /// adds the live clock itself.
    pub fn meta(&self, running: bool) -> ToolMeta {
        let content = self.content();
        let changes = self
            .edit()
            .filter(|_| content != ToolContent::Withheld)
            .map(|edit| (edit.additions, edit.deletions));
        if running {
            return ToolMeta {
                changes,
                text: "running".to_owned(),
                failed: false,
            };
        }
        let failed = !self.ok();
        let mut parts: Vec<String> = Vec::new();
        match content {
            ToolContent::Recorded => parts.extend(self.range().map(|(start, end)| {
                if start == end {
                    format!("line {start}")
                } else {
                    format!("lines {start}–{end}")
                }
            })),
            ToolContent::Missing => parts.push("content not recorded".to_owned()),
            ToolContent::Withheld => {}
        }
        parts.extend(self.duration_ms().map(duration_text));
        let exit = self.exit_code();
        parts.extend(exit.map(|code| format!("exit {code}")));
        if failed {
            parts.push("failed".to_owned());
        } else if content == ToolContent::Withheld && exit.is_none() {
            parts.push("completed".to_owned());
        }
        ToolMeta {
            changes,
            text: parts.join(" · "),
            failed,
        }
    }

    pub fn body(&self, running: bool) -> ToolBody<'a> {
        let content = self.content();
        if content == ToolContent::Withheld {
            return ToolBody::None;
        }
        if let Some(edit) = self.edit().filter(|edit| !edit.diff.trim().is_empty()) {
            return ToolBody::Edit(edit);
        }
        let command = self.command();
        if running {
            return match command {
                Some(_) => ToolBody::Command {
                    command,
                    output: "",
                    finished: false,
                },
                None => ToolBody::None,
            };
        }
        if content == ToolContent::Missing {
            return ToolBody::NotRecorded(self.not_recorded());
        }
        let output = self.output();
        match self.range() {
            Some((start, _)) if !output.is_empty() => ToolBody::Excerpt { start, output },
            _ => ToolBody::Command {
                command,
                output,
                finished: true,
            },
        }
    }

    fn not_recorded(&self) -> String {
        if self.is_read() {
            "The activity reports a read, but contains no excerpt. No content reconstructed from the current file.".to_owned()
        } else {
            format!(
                "The activity reports a {} call, but contains no output. No content reconstructed.",
                self.name()
            )
        }
    }

    /// The sentence behind the nested "Output" row.
    pub fn outcome(&self) -> String {
        let subject = if self.command().is_some() {
            "Command"
        } else {
            "Call"
        };
        match (self.ok(), self.exit_code()) {
            (true, _) => format!("{subject} finished successfully."),
            (false, Some(code)) => format!("{subject} failed with exit code {code}."),
            (false, None) => format!("{subject} failed."),
        }
    }

    /// The edited file's full path, when the title shows less than that.
    pub fn change_context(&self) -> Option<&'a str> {
        let path = self.edit()?.path;
        (!path.is_empty() && !self.title().ends_with(path)).then_some(path)
    }
}

/// `Output · 2 lines`, the nested row under a command block.
pub fn output_summary(output: &str) -> String {
    match output.lines().count() {
        0 => "Output · empty".to_owned(),
        lines => format!("Output · {}", count_noun(lines, "line")),
    }
}

/// Text cut to what a block lays out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Clipped {
    pub text: String,
    /// Whole lines left out.
    pub more_lines: usize,
    /// The last shown line was cut short.
    pub cut: bool,
}

impl Clipped {
    /// The line that says what was left out, if anything was.
    pub fn note(&self) -> Option<String> {
        if self.more_lines > 0 {
            Some(format!("… {}", count_noun(self.more_lines, "more line")))
        } else if self.cut {
            Some("… rest of the line not shown".to_owned())
        } else {
            None
        }
    }
}

/// The first lines of `text` within `limit`, with tabs as four spaces.
pub fn clip(text: &str, limit: Limit) -> Clipped {
    let mut clipped = Clipped::default();
    let (mut shown, mut budget) = (0usize, limit.chars);
    let mut lines = text.lines();
    for line in lines.by_ref() {
        if shown == limit.lines || budget == 0 {
            clipped.more_lines = 1;
            break;
        }
        if shown > 0 {
            clipped.text.push('\n');
        }
        let line = line.replace('\t', "    ");
        let length = line.chars().count();
        shown += 1;
        if length > budget {
            clipped.text.extend(line.chars().take(budget));
            clipped.text.push('…');
            clipped.cut = true;
            break;
        }
        clipped.text.push_str(&line);
        budget -= length;
    }
    clipped.more_lines += lines.count();
    clipped
}

/// `84→let x`, `84\tlet x`, `84|let x`, `84: let x`: the worker's
/// `NUMBERED_LINE`.
fn numbered(line: &str) -> Option<(i64, &str)> {
    let rest = line.trim_start();
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let number = rest[..digits].parse().ok()?;
    let mut after = rest[digits..].chars();
    matches!(after.next()?, '→' | '|' | ':' | '\t').then(|| (number, after.as_str()))
}

/// A read's lines with their file line numbers. Output a read tool already
/// numbered keeps its own numbers; anything else counts up from `start`.
pub fn excerpt(start: i64, output: &str) -> Vec<(i64, &str)> {
    let own_numbers = output
        .lines()
        .find(|line| !line.trim().is_empty())
        .and_then(numbered)
        .is_some_and(|(first, _)| first == start);
    let mut next = start;
    output
        .lines()
        .map(|line| {
            let (number, text) = match numbered(line).filter(|_| own_numbers) {
                Some(numbered) => numbered,
                None => (next, line),
            };
            next = number + 1;
            (number, text)
        })
        .collect()
}

/// The excerpt as one block of text: `84  let nested = ctx.nested();`.
pub fn excerpt_text(start: i64, output: &str) -> String {
    let lines = excerpt(start, output);
    let width = lines
        .last()
        .map(|(number, _)| number.to_string().len())
        .unwrap_or(1);
    lines
        .iter()
        .map(|(number, text)| format!("{number:>width$}  {text}"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn meta(data: Value, running: bool) -> ToolMeta {
        ToolCall::from_data(&data).meta(running)
    }

    #[test]
    fn meta_text_for_each_call_kind_and_state() {
        let bash = json!({ "name": "Bash", "ok": true, "status": "completed", "content": "recorded",
            "durationMs": 8200, "exitCode": 0, "command": "rg x", "output": "a\nb" });
        assert_eq!(meta(bash, false).text, "8s · exit 0");

        let read = json!({ "name": "Read", "ok": true, "status": "completed", "content": "recorded",
            "durationMs": 2000, "output": "x", "range": { "start": 84, "end": 91 } });
        assert_eq!(meta(read, false).text, "lines 84–91 · 2s");

        let one_line = json!({ "name": "Read", "content": "recorded", "output": "x",
            "range": { "start": 7, "end": 7 } });
        assert_eq!(meta(one_line, false).text, "line 7");

        let write = json!({ "name": "Write", "ok": true, "status": "completed", "content": "recorded",
            "durationMs": 84_000,
            "edit": { "path": "a/b.html", "additions": 2, "deletions": 1, "diff": "@@ -1 +1,2 @@\n-a\n+b\n+c" } });
        let write = meta(write, false);
        assert_eq!(write.changes, Some((2, 1)));
        assert_eq!(write.text, "1m 24s");

        let missing =
            json!({ "name": "Read", "ok": true, "status": "completed", "content": "missing" });
        assert_eq!(meta(missing, false).text, "content not recorded");

        let quick = json!({ "name": "Glob", "content": "recorded", "durationMs": 40 });
        assert_eq!(meta(quick, false).text, "<1s");
    }

    #[test]
    fn a_failed_call_says_so_in_words() {
        let failed = json!({ "name": "Bash", "ok": false, "status": "completed", "content": "recorded",
            "durationMs": 3000, "exitCode": 1 });
        let failed = meta(failed, false);
        assert_eq!(failed.text, "3s · exit 1 · failed");
        assert!(failed.failed);
        let no_code = json!({ "name": "Fetch", "ok": false, "content": "recorded" });
        assert_eq!(meta(no_code, false).text, "failed");
    }

    #[test]
    fn a_running_call_has_no_exit_code_or_duration() {
        let started = json!({ "name": "Bash", "ok": true, "status": "started", "content": "missing",
            "command": "pnpm test", "exitCode": 0 });
        assert_eq!(meta(started.clone(), true).text, "running");
        let call = ToolCall::from_data(&started);
        assert!(call.started());
        assert_eq!(
            call.body(true),
            ToolBody::Command {
                command: Some("pnpm test"),
                output: "",
                finished: false
            }
        );
        // The burst ended without a result: no longer running, nothing recorded.
        assert_eq!(call.meta(false).text, "content not recorded · exit 0");
        assert!(matches!(call.body(false), ToolBody::NotRecorded(_)));
        let bare = json!({ "name": "Read", "status": "started", "content": "missing" });
        assert_eq!(ToolCall::from_data(&bare).body(true), ToolBody::None);
    }

    #[test]
    fn withheld_missing_and_recorded_are_three_different_rows() {
        let withheld = json!({ "name": "Bash", "ok": true, "status": "completed", "content": "withheld",
            "durationMs": 2000, "exitCode": 0 });
        let call = ToolCall::from_data(&withheld);
        assert_eq!(call.content(), ToolContent::Withheld);
        assert_eq!(call.title(), "Bash");
        assert_eq!(call.meta(false).text, "2s · exit 0");
        assert_eq!(call.body(false), ToolBody::None);
        let plain = json!({ "name": "Read", "content": "withheld", "durationMs": 1000 });
        assert_eq!(meta(plain, false).text, "1s · completed");
        let failed = json!({ "name": "Read", "ok": false, "content": "withheld" });
        assert_eq!(meta(failed, false).text, "failed");

        let missing = json!({ "name": "Read", "content": "missing", "intent": "composer.rs" });
        let call = ToolCall::from_data(&missing);
        assert_eq!(call.content(), ToolContent::Missing);
        assert_eq!(call.title(), "Read · composer.rs");
        assert_eq!(
            call.body(false),
            ToolBody::NotRecorded(
                "The activity reports a read, but contains no excerpt. No content reconstructed from the current file."
                    .into()
            )
        );
        let other = json!({ "name": "Grep", "content": "missing" });
        assert_eq!(
            ToolCall::from_data(&other).body(false),
            ToolBody::NotRecorded(
                "The activity reports a Grep call, but contains no output. No content reconstructed."
                    .into()
            )
        );

        let recorded =
            json!({ "name": "Bash", "content": "recorded", "command": "true", "output": "" });
        let call = ToolCall::from_data(&recorded);
        assert_eq!(call.content(), ToolContent::Recorded);
        assert_eq!(
            call.body(false),
            ToolBody::Command {
                command: Some("true"),
                output: "",
                finished: true
            }
        );
    }

    #[test]
    fn a_payload_without_content_is_read_from_what_it_carries() {
        let old = json!({ "name": "bash", "ok": true, "output": "hi" });
        assert_eq!(ToolCall::from_data(&old).content(), ToolContent::Recorded);
        let empty = json!({ "name": "bash", "ok": true, "output": "" });
        assert_eq!(ToolCall::from_data(&empty).content(), ToolContent::Missing);
        assert_eq!(ToolCall::from_data(&Value::Null).name(), "tool");
    }

    #[test]
    fn bodies_follow_what_was_recorded() {
        let read = json!({ "name": "Read", "content": "recorded", "output": "a\nb",
            "range": { "start": 84, "end": 85 } });
        assert_eq!(
            ToolCall::from_data(&read).body(false),
            ToolBody::Excerpt {
                start: 84,
                output: "a\nb"
            }
        );
        let write = json!({ "name": "Write", "content": "recorded", "intent": "b.html",
            "edit": { "path": "apps/a/b.html", "additions": 1, "deletions": 0, "diff": "@@ -0,0 +1 @@\n+x" } });
        let call = ToolCall::from_data(&write);
        assert!(matches!(call.body(false), ToolBody::Edit(edit) if edit.additions == 1));
        assert_eq!(call.change_context(), Some("apps/a/b.html"));
        let bare = json!({ "name": "Write", "content": "recorded",
            "edit": { "path": "b.html", "additions": 1, "deletions": 0, "diff": "" } });
        let call = ToolCall::from_data(&bare);
        assert_eq!(call.title(), "Write · b.html");
        assert_eq!(call.change_context(), None);
        assert!(matches!(call.body(false), ToolBody::Command { .. }));
    }

    #[test]
    fn outcome_and_output_summary_wording() {
        let ok = json!({ "command": "ls", "ok": true });
        assert_eq!(
            ToolCall::from_data(&ok).outcome(),
            "Command finished successfully."
        );
        let failed = json!({ "command": "ls", "ok": false, "exitCode": 2 });
        assert_eq!(
            ToolCall::from_data(&failed).outcome(),
            "Command failed with exit code 2."
        );
        let call = json!({ "ok": false });
        assert_eq!(ToolCall::from_data(&call).outcome(), "Call failed.");
        assert_eq!(output_summary(""), "Output · empty");
        assert_eq!(output_summary("a"), "Output · 1 line");
        assert_eq!(output_summary("a\nb\n"), "Output · 2 lines");
    }

    #[test]
    fn excerpt_lines_are_numbered_from_the_range() {
        assert_eq!(
            excerpt(84, "let a;\n\nlet b;"),
            [(84, "let a;"), (85, ""), (86, "let b;")]
        );
        assert_eq!(excerpt_text(9, "a\nb"), " 9  a\n10  b");
    }

    #[test]
    fn a_read_that_numbered_its_own_lines_keeps_them() {
        assert_eq!(
            excerpt(84, "    84→let a;\n    85→let b;"),
            [(84, "let a;"), (85, "let b;")]
        );
        assert_eq!(excerpt(3, "3\tx\n4\ty"), [(3, "x"), (4, "y")]);
        // `12: foo` in a file that starts elsewhere is content, not numbering.
        assert_eq!(excerpt(1, "12: foo"), [(1, "12: foo")]);
    }

    #[test]
    fn long_output_is_cut_with_a_count_of_what_is_left() {
        let limit = Limit {
            lines: 3,
            chars: 100,
        };
        let short = clip("a\n\tb", limit);
        assert_eq!((short.text.as_str(), short.note()), ("a\n    b", None));

        let many = clip("1\n2\n3\n4\n5\n", limit);
        assert_eq!(many.text, "1\n2\n3");
        assert_eq!(many.note().as_deref(), Some("… 2 more lines"));
        assert_eq!(
            clip("1\n2\n3\n4", limit).note().as_deref(),
            Some("… 1 more line")
        );

        let wide = clip(
            &"x".repeat(64_000),
            Limit {
                lines: 3,
                chars: 10,
            },
        );
        assert_eq!(wide.text, format!("{}…", "x".repeat(10)));
        assert_eq!(wide.note().as_deref(), Some("… rest of the line not shown"));

        let both = clip(
            &format!("ab\n{}\nc\nd", "y".repeat(50)),
            Limit { lines: 9, chars: 6 },
        );
        assert_eq!(both.text, "ab\nyyyy…");
        assert_eq!(both.note().as_deref(), Some("… 2 more lines"));

        let huge = "line\n".repeat(12_800);
        let preview = clip(&huge, PREVIEW);
        assert_eq!(preview.text.lines().count(), PREVIEW.lines);
        assert_eq!(preview.more_lines, 12_800 - PREVIEW.lines);
    }
}
