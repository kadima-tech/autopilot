//! The `@⟦name⟧(attachment:id)` mention harnesses write into a prompt
//! (`index.ts`). Offsets are byte offsets into the same text: they index the
//! string locally and never travel on the wire.

use std::sync::OnceLock;

use regex::Regex;

use crate::attachments::AttachmentRef;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentMention {
    pub name: String,
    pub attachment_id: Option<String>,
    /// The exact source text, so a renderer can replace it without guessing.
    pub raw: String,
    pub start: usize,
    pub end: usize,
}

fn mention_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"^@⟦([^⟧\n]+)⟧(?:\(attachment:([^)\s]+)\))?").unwrap())
}

/// A mention starting exactly at `start` (a byte offset), if there is one.
pub fn match_attachment_mention(text: &str, start: usize) -> Option<AttachmentMention> {
    let rest = text.get(start..)?;
    if !rest.starts_with("@⟦") {
        return None;
    }
    let captures = mention_pattern().captures(rest)?;
    let raw = captures.get(0)?.as_str();
    Some(AttachmentMention {
        name: crate::js::trim(captures.get(1)?.as_str()).to_string(),
        attachment_id: captures
            .get(2)
            .map(|id| crate::js::trim(id.as_str()).to_string()),
        raw: raw.to_string(),
        start,
        end: start + raw.len(),
    })
}

/// The attachment mentions in a message, in source order.
pub fn parse_attachment_mentions(text: &str) -> Vec<AttachmentMention> {
    let mut mentions = Vec::new();
    let mut index = 0;
    while index < text.len() {
        if text[index..].starts_with("@⟦") {
            if let Some(mention) = match_attachment_mention(text, index) {
                index = mention.end;
                mentions.push(mention);
                continue;
            }
        }
        index += text[index..].chars().next().map_or(1, char::len_utf8);
    }
    mentions
}

/// The canonical wording, which is also safe to paste back into a prompt.
pub fn format_attachment_mention(name: &str, attachment_id: Option<&str>) -> String {
    static PATTERNS: OnceLock<(Regex, Regex)> = OnceLock::new();
    let (newlines, id_junk) = PATTERNS.get_or_init(|| {
        (
            Regex::new(r"[\r\n]+").unwrap(),
            Regex::new(r"[)\s]+").unwrap(),
        )
    });
    let cleaned = newlines.replace_all(name, " ").replace('⟧', "]");
    let safe_name = crate::js::trim(&cleaned);
    let safe_name = if safe_name.is_empty() {
        "image"
    } else {
        safe_name
    };
    let safe_id = id_junk.replace_all(attachment_id.unwrap_or_default(), "");
    let safe_id = crate::js::trim(&safe_id);
    if safe_id.is_empty() {
        format!("@⟦{safe_name}⟧")
    } else {
        format!("@⟦{safe_name}⟧(attachment:{safe_id})")
    }
}

/// Remove mentions while keeping the surrounding sentence; `replacement` may
/// keep a readable stand-in for one that could not be resolved.
pub fn strip_attachment_mentions(
    text: &str,
    replacement: impl Fn(&AttachmentMention) -> String,
) -> String {
    let mentions = parse_attachment_mentions(text);
    if mentions.is_empty() {
        return text.to_string();
    }
    let mut output = String::new();
    let mut cursor = 0;
    for mention in &mentions {
        output.push_str(&text[cursor..mention.start]);
        output.push_str(&replacement(mention));
        cursor = mention.end;
    }
    output.push_str(&text[cursor..]);
    // Collapse the gap a removed marker leaves without touching indentation.
    static PATTERNS: OnceLock<(Regex, Regex)> = OnceLock::new();
    let (gap, trailing) = PATTERNS.get_or_init(|| {
        (
            Regex::new(r"([^\n])[ \t]{2,}").unwrap(),
            Regex::new(r"(?m)[ \t]+$").unwrap(),
        )
    });
    let collapsed = gap.replace_all(&output, "$1 ");
    let collapsed = trailing.replace_all(&collapsed, "");
    crate::js::trim(&collapsed).to_string()
}

/// The attachment a mention points at, by id first and then by name.
pub fn attachment_for_mention<'a>(
    mention: &AttachmentMention,
    attachments: &'a [AttachmentRef],
) -> Option<&'a AttachmentRef> {
    if let Some(id) = &mention.attachment_id {
        if let Some(found) = attachments.iter().find(|attachment| attachment.id == *id) {
            return Some(found);
        }
    }
    attachments
        .iter()
        .find(|attachment| attachment.name == mention.name)
        .or_else(|| {
            attachments
                .iter()
                .find(|attachment| attachment.name.to_lowercase() == mention.name.to_lowercase())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mentions_parse_and_strip() {
        let text = "Look at @⟦shot.png⟧(attachment:a1)  and @⟦other⟧ here";
        let mentions = parse_attachment_mentions(text);
        assert_eq!(mentions.len(), 2);
        assert_eq!(mentions[0].attachment_id.as_deref(), Some("a1"));
        assert_eq!(&text[mentions[1].start..mentions[1].end], "@⟦other⟧");
        assert_eq!(
            strip_attachment_mentions(text, |_| String::new()),
            "Look at and here"
        );
        assert_eq!(
            format_attachment_mention("a\nb⟧", Some("x y)")),
            "@⟦a b]⟧(attachment:xy)"
        );
        assert_eq!(format_attachment_mention("  ", None), "@⟦image⟧");
    }
}
