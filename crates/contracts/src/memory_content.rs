//! The memory write-path boundary (`memory-content.ts`).
//!
//! Memory is a small set of durable claims. Transcripts, ticket text,
//! repository contents, code and secrets are refused before any row is
//! written. This is a deterministic filter rather than a prompt instruction,
//! so neither a worker candidate nor a PM assessment can argue past it.
//!
//! `packages/contracts/src/fixtures/memory-content.json` holds the TypeScript
//! filter's answer for every rule on each side of it; the tests below hold this
//! port to every one. Lengths are UTF-16 units and `\d`/`\w` are ASCII, as in
//! JavaScript.

use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::js;

pub const MAX_MEMORY_STATEMENT: usize = 1200;
pub const MAX_MEMORY_TITLE: usize = 160;
pub const MAX_MEMORY_EVIDENCE: usize = 800;
pub const MAX_MEMORY_TAGS: usize = 8;

/// The search vector expression, kept identical on insert, correction and rebuild.
pub const MEMORY_SEARCH_VECTOR_SQL: &str =
    "to_tsvector('english', coalesce(title,'') || ' ' || statement || ' ' || tags::text)";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SanitizedMemory {
    pub title: String,
    pub statement: String,
    pub tags: Vec<String>,
    pub evidence: String,
}

/// Why a statement was refused; the message is what the caller is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryContentError(pub String);

impl std::fmt::Display for MemoryContentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for MemoryContentError {}

const EMPTY: &str = "A memory needs a concise statement of at least 12 characters.";
const MULTI_LINE: &str = "A memory must be one claim, not a document or a pasted block.";
const TRANSCRIPT: &str = "Memory cannot contain a conversation transcript. Write the durable claim the session established, not the conversation itself.";
const TICKET: &str = "Memory cannot contain ticket text, acceptance criteria or an issue description. Write the reusable lesson the ticket established.";
const REPOSITORY: &str = "Memory cannot contain repository contents, a diff, code, file listings or a command log. Write the reusable lesson, not the code.";
const SECRET: &str = "Memory cannot contain a secret, credential, token, private key or connection string.";
const BINARY: &str = "Memory must be plain text; control characters are not allowed.";

fn too_long() -> String {
    format!("A memory statement can be at most {MAX_MEMORY_STATEMENT} characters.")
}

struct Patterns {
    transcript: Vec<Regex>,
    ticket: Vec<Regex>,
    repository: Vec<Regex>,
    secret: Vec<Regex>,
}

fn compile(sources: &[&str]) -> Vec<Regex> {
    sources.iter().map(|source| Regex::new(source).expect("a memory content pattern compiles")).collect()
}

fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(|| Patterns {
        transcript: compile(&[
            r"(?im)^\s*(?:user|human|assistant|agent|pm|system|ai)\s*(?:\([^)]*\))?\s*[:>]",
            r#"(?i)"(?:role|speaker)"\s*:\s*"(?:user|human|assistant|system|agent|pm)""#,
            r"(?im)^\s*(?:turn|message)\s+[0-9]+\s*[:.]",
            r"(?im)^\s*\[?[0-9]{1,2}:[0-9]{2}(?::[0-9]{2})?\]?\s+\S",
            r"(?im)^\s*(?:transcript|conversation history|chat history)\s*:?\s*$",
        ]),
        ticket: compile(&[
            r"(?im)^\s*#{1,6}\s*(?:acceptance criteria|objective|description|requirements|user story|ticket|issue)\b",
            r"(?i)\b(?:acceptance criteria|definition of done|as a (?:user|developer|pm)|ticket description|issue body|reproduction steps|steps to reproduce)\b",
            r"\b(?:ptask|paction|dreview|dver|ws)_[a-z0-9]{6,}\b|\b[A-Z]{2,10}-[0-9]{1,6}\b",
        ]),
        repository: compile(&[
            r"(?m)^(?:diff --git|@@\s|index [0-9a-f]{7,}|\+\+\+ |--- )",
            r#"(?m)^\s*(?:import\s+.+\s+from\s+['"]|export\s+(?:default\s+)?(?:async\s+)?(?:function|class|const|interface|type)\b|(?:async\s+)?function\s+[A-Za-z0-9_]+\s*\(|(?:pub\s+)?fn\s+[A-Za-z0-9_]+\s*\(|class\s+[A-Za-z0-9_]+\s*[:{])"#,
            r"\b(?:src|apps|packages|workers|node_modules)/[A-Za-z0-9_./-]+\.[A-Za-z0-9]+\b",
            r"(?m)^\s*(?:\$\s+)?(?:pnpm|npm|yarn|cargo|git|docker|kubectl|curl)\s+\S+",
        ]),
        secret: compile(&[
            r"(?i)-----BEGIN [A-Z ]*PRIVATE KEY-----",
            r"\b(?:sk|rk|pk)_(?:live|test|proj)?_?[A-Za-z0-9]{16,}\b",
            r"\bgh[pousr]_[A-Za-z0-9]{20,}\b",
            r"\bxox[baprs]-[A-Za-z0-9-]{10,}\b",
            r"\bAKIA[0-9A-Z]{16}\b",
            r"\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b",
            r"(?i)\b(?:api[_-]?key|secret|password|passwd|access[_-]?token|auth[_-]?token)\s*[:=]\s*\S{6,}",
            r"(?i)\b(?:postgres(?:ql)?|mysql|mongodb(?:\+srv)?|redis)://[^\s]+:[^\s]+@",
            r"\bBearer\s+[A-Za-z0-9._~+/-]{20,}=*",
        ]),
    })
}

fn any(patterns: &[Regex], text: &str) -> bool {
    patterns.iter().any(|pattern| pattern.is_match(text))
}

fn has_control_character(text: &str) -> bool {
    text.chars().any(|c| matches!(c, '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}'))
}

/// A long mixed token with no word breaks is much more likely a credential
/// than prose; prose keeps spaces and punctuation.
fn looks_high_entropy(token: &str) -> bool {
    let length = js::length(token);
    if !(32..=200).contains(&length) {
        return false;
    }
    if !token.chars().any(|c| c.is_ascii_alphabetic()) || !token.chars().any(|c| c.is_ascii_digit()) {
        return false;
    }
    if token.chars().all(|c| c.is_ascii_alphabetic() || c == '-') {
        return false;
    }
    token.chars().all(|c| c.is_ascii_alphanumeric() || "_+/=-".contains(c))
}

/// `String(value ?? "")`.
fn text_of(value: Option<&Value>) -> String {
    js::to_string(value).unwrap_or_default()
}

fn lines(text: &str) -> usize {
    text.split('\n').count()
}

/// Clean a memory's statement, title, evidence and tags, or refuse it.
pub fn sanitize_memory_statement(
    raw: Option<&Value>,
    title: Option<&Value>,
    evidence: Option<&Value>,
    tags: Option<&Value>,
) -> Result<SanitizedMemory, MemoryContentError> {
    let statement = js::trim(&text_of(raw).replace("\r\n", "\n")).to_string();
    let title = js::truncate(js::trim(&text_of(title)), MAX_MEMORY_TITLE);
    let evidence = js::truncate(js::trim(&text_of(evidence)), MAX_MEMORY_EVIDENCE);
    let refuse = |message: &str| Err(MemoryContentError(message.to_string()));

    let length = js::length(&statement);
    if length < 12 {
        return refuse(EMPTY);
    }
    if length > MAX_MEMORY_STATEMENT {
        return refuse(&too_long());
    }
    if has_control_character(&statement) || has_control_character(&evidence) {
        return refuse(BINARY);
    }
    // A claim may be two or three lines, but a pasted block is not a claim.
    if lines(&statement) > 6 || (length > 900 && lines(&statement) > 3) {
        return refuse(MULTI_LINE);
    }
    let found = patterns();
    if any(&found.transcript, &statement) {
        return refuse(TRANSCRIPT);
    }
    if any(&found.ticket, &statement) {
        return refuse(TICKET);
    }
    if any(&found.repository, &statement) {
        return refuse(REPOSITORY);
    }
    if any(&found.secret, &statement) || any(&found.secret, &evidence) {
        return refuse(SECRET);
    }
    if statement.split(js::is_whitespace).any(looks_high_entropy) {
        return refuse(SECRET);
    }
    Ok(SanitizedMemory { title, statement, tags: normalize_tags(tags), evidence })
}

/// Lower-case words and hyphens, at most 40 characters each, no repeats, at most eight.
pub fn normalize_tags(tags: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(raw)) = tags else { return Vec::new() };
    let mut out: Vec<String> = Vec::new();
    for value in raw {
        let lowered = js::trim(&text_of(Some(value))).to_lowercase();
        let kept: String = lowered.chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || " _-".contains(*c)).collect();
        let joined = kept.trim().split(' ').filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-");
        let tag = js::truncate(&joined, 40);
        if !tag.is_empty() && !out.contains(&tag) {
            out.push(tag);
        }
        if out.len() >= MAX_MEMORY_TAGS {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const VECTORS: &str = include_str!("../../../packages/contracts/src/fixtures/memory-content.json");

    #[derive(Deserialize)]
    struct Vectors {
        sanitize: Vec<SanitizeCase>,
        tags: Vec<TagCase>,
    }

    #[derive(Deserialize)]
    struct SanitizeCase {
        name: String,
        statement: Option<Value>,
        title: Option<Value>,
        evidence: Option<Value>,
        tags: Option<Value>,
        result: Option<SanitizedMemory>,
        refusal: Option<String>,
    }

    #[derive(Deserialize)]
    struct TagCase {
        input: Value,
        result: Vec<String>,
    }

    #[test]
    fn every_vector_gets_the_typescript_answer() {
        let vectors: Vectors = serde_json::from_str(VECTORS).expect("memory-content.json parses");
        assert!(vectors.sanitize.len() > 40, "the vectors cover every rule");
        let mut failures = Vec::new();
        for case in &vectors.sanitize {
            let got = sanitize_memory_statement(case.statement.as_ref(), case.title.as_ref(), case.evidence.as_ref(), case.tags.as_ref());
            let expected = match (&case.result, &case.refusal) {
                (Some(result), _) => Ok(result.clone()),
                (None, Some(refusal)) => Err(MemoryContentError(refusal.clone())),
                _ => panic!("{}: a vector has a result or a refusal", case.name),
            };
            if got != expected {
                failures.push(format!("{}: got {got:?}, expected {expected:?}", case.name));
            }
        }
        for case in &vectors.tags {
            let got = normalize_tags(Some(&case.input));
            if got != case.result {
                failures.push(format!("tags {}: got {got:?}, expected {:?}", case.input, case.result));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }
}
