//! Agent Markdown as a small block tree a native view can lay out: headings,
//! paragraphs, lists, quotes, fenced code and rules, with bold / italic /
//! strikethrough / inline code / link spans. Raw HTML is kept as text.

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: Option<String>,
}

impl Span {
    fn same_style(&self, other: &Span) -> bool {
        self.bold == other.bold
            && self.italic == other.italic
            && self.strike == other.strike
            && self.code == other.code
            && self.link == other.link
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Heading {
        level: u8,
        spans: Vec<Span>,
    },
    Paragraph(Vec<Span>),
    Code {
        lang: Option<String>,
        text: String,
    },
    Quote(Vec<Block>),
    List {
        start: Option<u64>,
        items: Vec<Vec<Block>>,
    },
    Rule,
}

/// Plain text of a run of spans, e.g. for tests and accessibility.
pub fn plain(spans: &[Span]) -> String {
    spans.iter().map(|span| span.text.as_str()).collect()
}

enum Container {
    Root(Vec<Block>),
    Quote(Vec<Block>),
    List {
        start: Option<u64>,
        items: Vec<Vec<Block>>,
    },
    Item(Vec<Block>),
}

impl Container {
    fn blocks(&mut self) -> Option<&mut Vec<Block>> {
        match self {
            Container::Root(blocks) | Container::Quote(blocks) | Container::Item(blocks) => {
                Some(blocks)
            }
            Container::List { .. } => None,
        }
    }
}

#[derive(Default)]
struct Style {
    bold: usize,
    italic: usize,
    strike: usize,
    links: Vec<String>,
}

struct Builder {
    stack: Vec<Container>,
    inline: Option<(Option<u8>, Vec<Span>)>,
    code: Option<(Option<String>, String)>,
    style: Style,
}

impl Builder {
    fn push_block(&mut self, block: Block) {
        if let Some(blocks) = self.stack.last_mut().and_then(Container::blocks) {
            blocks.push(block);
        }
    }

    fn flush(&mut self) {
        if let Some((heading, mut spans)) = self.inline.take() {
            if let Some(last) = spans.last_mut() {
                let trimmed = last.text.trim_end().len();
                last.text.truncate(trimmed);
            }
            spans.retain(|span| !span.text.is_empty());
            if spans.is_empty() {
                return;
            }
            self.push_block(match heading {
                Some(level) => Block::Heading { level, spans },
                None => Block::Paragraph(spans),
            });
        }
    }

    fn text(&mut self, text: &str, code: bool) {
        if let Some((_, buffer)) = self.code.as_mut() {
            buffer.push_str(text);
            return;
        }
        let span = Span {
            text: text.to_owned(),
            bold: self.style.bold > 0,
            italic: self.style.italic > 0,
            strike: self.style.strike > 0,
            code,
            link: self.style.links.last().cloned(),
        };
        let (_, spans) = self.inline.get_or_insert_with(|| (None, Vec::new()));
        match spans.last_mut() {
            Some(last) if last.same_style(&span) => last.text.push_str(&span.text),
            _ => spans.push(span),
        }
    }
}

pub fn parse(markdown: &str) -> Vec<Block> {
    let mut b = Builder {
        stack: vec![Container::Root(Vec::new())],
        inline: None,
        code: None,
        style: Style::default(),
    };
    let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    for event in Parser::new_ext(markdown, options) {
        match event {
            Event::Start(Tag::Paragraph) => {
                b.flush();
                b.inline = Some((None, Vec::new()));
            }
            Event::Start(Tag::Heading { level, .. }) => {
                b.flush();
                let level = match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    HeadingLevel::H4 => 4,
                    HeadingLevel::H5 => 5,
                    HeadingLevel::H6 => 6,
                };
                b.inline = Some((Some(level), Vec::new()));
            }
            Event::End(TagEnd::Paragraph | TagEnd::Heading(_)) => b.flush(),
            Event::Start(Tag::CodeBlock(kind)) => {
                b.flush();
                let lang = match kind {
                    CodeBlockKind::Fenced(lang) => {
                        let lang = lang.split_whitespace().next().unwrap_or("").to_owned();
                        (!lang.is_empty()).then_some(lang)
                    }
                    CodeBlockKind::Indented => None,
                };
                b.code = Some((lang, String::new()));
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some((lang, mut text)) = b.code.take() {
                    if text.ends_with('\n') {
                        text.pop();
                    }
                    b.push_block(Block::Code { lang, text });
                }
            }
            Event::Start(Tag::BlockQuote(_)) => {
                b.flush();
                b.stack.push(Container::Quote(Vec::new()));
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                b.flush();
                if let Some(Container::Quote(blocks)) = b.stack.pop() {
                    b.push_block(Block::Quote(blocks));
                }
            }
            Event::Start(Tag::List(start)) => {
                b.flush();
                b.stack.push(Container::List {
                    start,
                    items: Vec::new(),
                });
            }
            Event::End(TagEnd::List(_)) => {
                b.flush();
                if let Some(Container::List { start, items }) = b.stack.pop() {
                    b.push_block(Block::List { start, items });
                }
            }
            Event::Start(Tag::Item) => {
                b.flush();
                b.stack.push(Container::Item(Vec::new()));
            }
            Event::End(TagEnd::Item) => {
                b.flush();
                if let Some(Container::Item(blocks)) = b.stack.pop() {
                    if let Some(Container::List { items, .. }) = b.stack.last_mut() {
                        items.push(blocks);
                    }
                }
            }
            Event::Start(Tag::Emphasis) => b.style.italic += 1,
            Event::End(TagEnd::Emphasis) => b.style.italic = b.style.italic.saturating_sub(1),
            Event::Start(Tag::Strong) => b.style.bold += 1,
            Event::End(TagEnd::Strong) => b.style.bold = b.style.bold.saturating_sub(1),
            Event::Start(Tag::Strikethrough) => b.style.strike += 1,
            Event::End(TagEnd::Strikethrough) => b.style.strike = b.style.strike.saturating_sub(1),
            Event::Start(Tag::Link { dest_url, .. }) => b.style.links.push(dest_url.to_string()),
            Event::End(TagEnd::Link) => {
                b.style.links.pop();
            }
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => b.text(&text, false),
            Event::Code(text) => b.text(&text, true),
            Event::SoftBreak => b.text(" ", false),
            Event::HardBreak => b.text("\n", false),
            Event::TaskListMarker(done) => b.text(if done { "☑ " } else { "☐ " }, false),
            Event::Rule => {
                b.flush();
                b.push_block(Block::Rule);
            }
            _ => {}
        }
    }
    b.flush();
    match b.stack.into_iter().next() {
        Some(Container::Root(blocks)) => blocks,
        _ => Vec::new(),
    }
}

/// Only web links are opened from agent text; anything else stays inert.
pub fn is_openable(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_paragraphs_and_inline_styles() {
        let blocks =
            parse("## Plan\n\nUse **bold**, *it*, `code` and [docs](https://x.dev).\nNext line.");
        assert_eq!(blocks.len(), 2);
        let Block::Heading { level, spans } = &blocks[0] else {
            panic!("{blocks:?}")
        };
        assert_eq!((*level, plain(spans).as_str()), (2, "Plan"));
        let Block::Paragraph(spans) = &blocks[1] else {
            panic!("{blocks:?}")
        };
        assert_eq!(plain(spans), "Use bold, it, code and docs. Next line.");
        assert!(spans.iter().any(|s| s.bold && s.text == "bold"));
        assert!(spans.iter().any(|s| s.italic && s.text == "it"));
        assert!(spans.iter().any(|s| s.code && s.text == "code"));
        assert!(spans
            .iter()
            .any(|s| s.link.as_deref() == Some("https://x.dev") && s.text == "docs"));
    }

    #[test]
    fn nested_lists_and_ordered_starts() {
        let blocks = parse("- one\n- two\n  1. inner\n  2. more\n\n3. three");
        let Block::List { start, items } = &blocks[0] else {
            panic!("{blocks:?}")
        };
        assert_eq!(*start, None);
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0],
            vec![Block::Paragraph(vec![Span {
                text: "one".into(),
                ..Default::default()
            }])]
        );
        let Block::List {
            start,
            items: inner,
        } = &items[1][1]
        else {
            panic!("{:?}", items[1])
        };
        assert_eq!((*start, inner.len()), (Some(1), 2));
        assert!(matches!(&blocks[1], Block::List { start: Some(3), .. }));
    }

    #[test]
    fn fenced_code_keeps_whitespace_and_language() {
        let blocks = parse("```rust\nfn main() {\n    println!(\"**not bold**\");\n}\n```");
        assert_eq!(
            blocks,
            vec![Block::Code {
                lang: Some("rust".into()),
                text: "fn main() {\n    println!(\"**not bold**\");\n}".into()
            }]
        );
    }

    #[test]
    fn quotes_rules_tasks_and_html() {
        let blocks = parse("> quoted *text*\n\n---\n\n- [x] done\n- [ ] todo\n\n<b>raw</b>");
        assert!(
            matches!(&blocks[0], Block::Quote(inner) if matches!(&inner[0], Block::Paragraph(_)))
        );
        assert_eq!(blocks[1], Block::Rule);
        let Block::List { items, .. } = &blocks[2] else {
            panic!("{blocks:?}")
        };
        let Block::Paragraph(spans) = &items[0][0] else {
            panic!()
        };
        assert_eq!(plain(spans), "☑ done");
        assert!(blocks
            .iter()
            .any(|b| matches!(b, Block::Paragraph(s) if plain(s).contains("raw"))));
    }

    #[test]
    fn only_web_links_open() {
        assert!(is_openable("https://github.com/o/r/pull/1"));
        assert!(is_openable(" HTTP://x "));
        assert!(!is_openable("file:///etc/passwd"));
        assert!(!is_openable("javascript:alert(1)"));
        assert!(!is_openable("src/main.rs"));
    }
}
