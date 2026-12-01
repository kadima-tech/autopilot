//! The text rules of a project note (`note-text.ts`): the one-line excerpt a
//! list shows and the title a note without one is given.
//!
//! `packages/contracts/src/fixtures/note-text.json` holds the TypeScript answer
//! for Markdown, Unicode, long lines and cuts through surrogate pairs; the test
//! below holds this port to every one. Lengths and cuts are UTF-16 units and
//! whitespace is ECMAScript's, as in JavaScript.

use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

use crate::domain::PROJECT_NOTE_EXCERPT_LENGTH;
use crate::js;

/// What a note with no title and no readable text is called.
pub const UNTITLED_NOTE: &str = "Untitled note";
/// A generated title stays short enough to scan in a list.
pub const GENERATED_NOTE_TITLE_LENGTH: usize = 80;

struct Markdown {
    fences: Regex,
    code: Regex,
    image: Regex,
    link: Regex,
    heading: Regex,
    quote: Regex,
    list: Regex,
    emphasis: Regex,
    letter_or_number: Regex,
}

fn markdown() -> &'static Markdown {
    static MARKDOWN: OnceLock<Markdown> = OnceLock::new();
    MARKDOWN.get_or_init(|| {
        let re = |source: &str| Regex::new(source).expect("a note text pattern compiles");
        Markdown {
            fences: re(r"(?s)```.*?```"),
            code: re(r"`([^`]+)`"),
            image: re(r"!\[([^\]]*)\]\([^)]*\)"),
            link: re(r"\[([^\]]+)\]\([^)]*\)"),
            heading: re(r"(?m)^[ \t]*#{1,6}[ \t]+"),
            quote: re(r"(?m)^[ \t]*>[ \t]?"),
            list: re(r"(?m)^[ \t]*(?:[-*+]|[0-9]+[.)])[ \t]+(?:\[[ xX]\][ \t]+)?"),
            emphasis: re(r"[*_~]"),
            letter_or_number: re(r"[\p{L}\p{N}]"),
        }
    })
}

/// Strip Markdown markers line by line; line breaks are kept.
fn plain_markdown(text: &str) -> String {
    let md = markdown();
    let text = md.fences.replace_all(text, " ");
    let text = md.code.replace_all(&text, "${1}");
    let text = md.image.replace_all(&text, "${1}");
    let text = md.link.replace_all(&text, "${1}");
    let text = md.heading.replace_all(&text, "");
    let text = md.quote.replace_all(&text, "");
    let text = md.list.replace_all(&text, "");
    md.emphasis.replace_all(&text, "").into_owned()
}

/// The first `end` UTF-16 units of `text`, one fewer when the cut would split
/// a surrogate pair: half an emoji is not text.
fn head(text: &str, end: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().take(end).collect();
    let keep = match units.last() {
        Some(&last) if (0xd800..=0xdbff).contains(&last) => units.len() - 1,
        _ => units.len(),
    };
    String::from_utf16(&units[..keep]).expect("no pair is split")
}

/// `text.replace(/\s+/g, " ")` with ECMAScript whitespace.
fn collapse_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_run = false;
    for c in text.chars() {
        if js::is_whitespace(c) {
            if !in_run {
                out.push(' ');
            }
            in_run = true;
        } else {
            out.push(c);
            in_run = false;
        }
    }
    out
}

fn trim_end(text: &str) -> &str {
    text.trim_end_matches(js::is_whitespace)
}

/// Cut one line to `max` characters, at a word boundary when one is near.
fn clip(line: &str, max: usize) -> String {
    if js::length(line) <= max {
        return line.to_string();
    }
    let cut = head(line, max.saturating_sub(1));
    // `lastIndexOf(" ")` in UTF-16 units.
    let space = cut.encode_utf16().collect::<Vec<u16>>().iter().rposition(|&unit| unit == u16::from(b' '));
    let kept = match space {
        Some(at) if at as f64 >= max as f64 / 2.0 => js::slice(&cut, 0, at),
        _ => cut,
    };
    let kept = kept.trim_end_matches(|c: char| js::is_whitespace(c) || ",;:.-".contains(c));
    format!("{kept}…")
}

/// One readable line of at most `max` characters, without shipping the body.
pub fn project_note_excerpt(body: &str, max: Option<usize>) -> String {
    let max = max.unwrap_or(PROJECT_NOTE_EXCERPT_LENGTH);
    let plain = collapse_whitespace(&plain_markdown(body));
    let plain = js::trim(&plain);
    if js::length(plain) <= max {
        return plain.to_string();
    }
    format!("{}…", trim_end(&head(plain, max.saturating_sub(1))))
}

/// The title a note is stored with: the one given, else one generated from
/// the body's first readable line. `title` and `body` are read as JavaScript's
/// `String(value ?? "")` reads them.
pub fn project_note_title(title: Option<&Value>, body: Option<&Value>) -> String {
    let given = js::to_string(title).unwrap_or_default();
    let given = js::trim(&given);
    if !given.is_empty() {
        return given.to_string();
    }
    let body = js::to_string(body).unwrap_or_default();
    plain_markdown(&body)
        .split('\n')
        .map(|part| js::trim(&collapse_whitespace(part)).to_string())
        .find(|part| markdown().letter_or_number.is_match(part))
        .map_or_else(|| UNTITLED_NOTE.to_string(), |line| clip(&line, GENERATED_NOTE_TITLE_LENGTH))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    const VECTORS: &str = include_str!("../../../packages/contracts/src/fixtures/note-text.json");

    #[derive(Deserialize)]
    struct Vectors {
        excerpts: Vec<Excerpt>,
        titles: Vec<Title>,
    }

    #[derive(Deserialize)]
    struct Excerpt {
        body: String,
        max: Option<usize>,
        excerpt: String,
    }

    #[derive(Deserialize)]
    struct Title {
        title: Option<Value>,
        body: Option<Value>,
        result: String,
    }

    #[test]
    fn every_vector_gets_the_typescript_answer() {
        let vectors: Vectors = serde_json::from_str(VECTORS).expect("note-text.json parses");
        let mut failures = Vec::new();
        for case in &vectors.excerpts {
            let got = project_note_excerpt(&case.body, case.max);
            if got != case.excerpt {
                failures.push(format!("excerpt of {:?} (max {:?}): got {got:?}, expected {:?}", case.body, case.max, case.excerpt));
            }
        }
        for case in &vectors.titles {
            let got = project_note_title(case.title.as_ref(), case.body.as_ref());
            if got != case.result {
                failures.push(format!("title of {:?}/{:?}: got {got:?}, expected {:?}", case.title, case.body, case.result));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }
}
