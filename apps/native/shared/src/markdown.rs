//! Agent Markdown as a small block tree a native view can lay out: headings,
//! paragraphs, lists, quotes, fenced code, tables and rules, with bold /
//! italic / strikethrough / inline code / link spans. Raw HTML is kept as text.
//! A reference id (a task, workstream, run, planning action or note) in prose,
//! bold, lists or tables becomes its own span carrying the id, as does an
//! inline code span that holds only ids. Fenced code, a code span that merely
//! contains an id (a command line) and an existing link stay literal.

use crate::refs;
use pulldown_cmark::{
    Alignment as CmarkAlignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd,
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: Option<String>,
    /// A reference: `text` is the raw id, which the renderer resolves.
    pub reference: Option<String>,
}

impl Span {
    fn same_style(&self, other: &Span) -> bool {
        self.bold == other.bold
            && self.italic == other.italic
            && self.strike == other.strike
            && self.code == other.code
            && self.link == other.link
            && self.reference == other.reference
    }
}

/// A table column's alignment, from the delimiter row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Alignment {
    #[default]
    Left,
    Center,
    Right,
}

impl From<CmarkAlignment> for Alignment {
    fn from(alignment: CmarkAlignment) -> Self {
        match alignment {
            CmarkAlignment::Center => Self::Center,
            CmarkAlignment::Right => Self::Right,
            CmarkAlignment::None | CmarkAlignment::Left => Self::Left,
        }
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
    Table {
        alignments: Vec<Alignment>,
        header: Vec<Vec<Span>>,
        rows: Vec<Vec<Vec<Span>>>,
    },
    Rule,
}

#[derive(Default)]
struct TableState {
    alignments: Vec<Alignment>,
    header: Vec<Vec<Span>>,
    rows: Vec<Vec<Vec<Span>>>,
    /// The cells of the row being parsed.
    cells: Vec<Vec<Span>>,
    in_head: bool,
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
    table: Option<TableState>,
    style: Style,
}

impl Builder {
    fn push_block(&mut self, block: Block) {
        if let Some(blocks) = self.stack.last_mut().and_then(Container::blocks) {
            blocks.push(block);
        }
    }

    fn flush(&mut self) {
        let Some((heading, spans)) = self.inline.take() else {
            return;
        };
        let spans = trim_spans(spans);
        if spans.is_empty() {
            return;
        }
        self.push_block(match heading {
            Some(level) => Block::Heading { level, spans },
            None => Block::Paragraph(spans),
        });
    }

    /// End a table cell: keep its inline spans, even when the cell is empty,
    /// so columns stay aligned across rows.
    fn finish_cell(&mut self) {
        let spans = match self.inline.take() {
            Some((_, spans)) => trim_spans(spans),
            None => Vec::new(),
        };
        if let Some(table) = self.table.as_mut() {
            table.cells.push(spans);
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
            reference: None,
        };
        let (_, spans) = self.inline.get_or_insert_with(|| (None, Vec::new()));
        match spans.last_mut() {
            Some(last) if last.same_style(&span) => last.text.push_str(&span.text),
            _ => spans.push(span),
        }
    }
}

fn trim_spans(mut spans: Vec<Span>) -> Vec<Span> {
    if let Some(last) = spans.last_mut() {
        let trimmed = last.text.trim_end().len();
        last.text.truncate(trimmed);
    }
    spans.retain(|span| !span.text.is_empty());
    split_references(spans)
}

/// Give every reference id a span of its own. Runs on the merged spans, so
/// an id the parser emitted in pieces is still found whole. A code span that
/// is only ids (as agents write them: `` `ptask_…` ``) reads as prose, so its
/// ids resolve like any other; one with anything else in it stays code.
fn split_references(spans: Vec<Span>) -> Vec<Span> {
    let mut out = Vec::with_capacity(spans.len());
    for mut span in spans {
        let found = if span.link.is_some() || span.reference.is_some() {
            Vec::new()
        } else if span.code {
            if refs::only_references(&span.text) {
                span.code = false;
                refs::find(&span.text)
            } else {
                Vec::new()
            }
        } else {
            refs::find(&span.text)
        };
        if found.is_empty() {
            out.push(span);
            continue;
        }
        let mut at = 0;
        for range in found {
            if range.start > at {
                out.push(Span {
                    text: span.text[at..range.start].to_owned(),
                    ..span.clone()
                });
            }
            let id = span.text[range.clone()].to_owned();
            out.push(Span {
                text: id.clone(),
                reference: Some(id),
                ..span.clone()
            });
            at = range.end;
        }
        if at < span.text.len() {
            out.push(Span {
                text: span.text[at..].to_owned(),
                ..span
            });
        }
    }
    out
}

pub fn parse(markdown: &str) -> Vec<Block> {
    let mut b = Builder {
        stack: vec![Container::Root(Vec::new())],
        inline: None,
        code: None,
        table: None,
        style: Style::default(),
    };
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_TABLES;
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
            Event::Start(Tag::Table(alignments)) => {
                b.flush();
                b.table = Some(TableState {
                    alignments: alignments.into_iter().map(Alignment::from).collect(),
                    ..TableState::default()
                });
            }
            Event::Start(Tag::TableHead) => {
                b.flush();
                if let Some(table) = b.table.as_mut() {
                    table.in_head = true;
                    table.cells.clear();
                }
            }
            Event::End(TagEnd::TableHead) => {
                b.flush();
                if let Some(table) = b.table.as_mut() {
                    table.header = std::mem::take(&mut table.cells);
                    table.in_head = false;
                }
            }
            Event::Start(Tag::TableRow) => {
                b.flush();
                if let Some(table) = b.table.as_mut() {
                    table.cells.clear();
                }
            }
            Event::End(TagEnd::TableRow) => {
                b.flush();
                if let Some(table) = b.table.as_mut() {
                    if !table.in_head {
                        table.rows.push(std::mem::take(&mut table.cells));
                    }
                }
            }
            Event::Start(Tag::TableCell) => {
                b.flush();
                b.inline = Some((None, Vec::new()));
            }
            Event::End(TagEnd::TableCell) => b.finish_cell(),
            Event::End(TagEnd::Table) => {
                b.flush();
                if let Some(table) = b.table.take() {
                    b.push_block(Block::Table {
                        alignments: table.alignments,
                        header: table.header,
                        rows: table.rows,
                    });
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
    fn tables_keep_alignment_header_and_inline_styles() {
        let blocks = parse(
            "| Left | Center | Right |\n| :--- | :---: | ---: |\n| **a** | `b` | [c](https://x.dev) |\n| d | e | f |",
        );
        assert_eq!(blocks.len(), 1);
        let Block::Table {
            alignments,
            header,
            rows,
        } = &blocks[0]
        else {
            panic!("{blocks:?}")
        };
        assert_eq!(
            alignments,
            &[Alignment::Left, Alignment::Center, Alignment::Right]
        );
        assert_eq!(header.len(), 3);
        assert_eq!(plain(&header[0]), "Left");
        assert_eq!(plain(&header[2]), "Right");
        assert_eq!(rows.len(), 2);
        assert_eq!(plain(&rows[0][0]), "a");
        assert!(rows[0][0][0].bold);
        assert!(rows[0][1][0].code);
        assert_eq!(rows[0][2][0].link.as_deref(), Some("https://x.dev"));
        assert_eq!(plain(&rows[1][2]), "f");
    }

    #[test]
    fn a_table_inside_a_quote_is_still_a_table() {
        let blocks = parse("> | A | B |\n> | --- | --- |\n> | 1 | 2 |");
        let Block::Quote(inner) = &blocks[0] else {
            panic!("{blocks:?}")
        };
        assert!(matches!(&inner[0], Block::Table { rows, .. } if rows.len() == 1));
    }

    #[test]
    fn malformed_tables_and_unknown_syntax_stay_readable_text() {
        let blocks = parse("| a | b |\n| c | d |\n\n:::unknown:::");
        assert_eq!(blocks.len(), 2);
        let Block::Paragraph(spans) = &blocks[0] else {
            panic!("{blocks:?}")
        };
        assert!(plain(spans).contains("| a | b |"));
        assert!(plain(spans).contains("| c | d |"));
        let Block::Paragraph(spans) = &blocks[1] else {
            panic!("{blocks:?}")
        };
        assert_eq!(plain(spans), ":::unknown:::");
    }

    #[test]
    fn an_unclosed_fence_keeps_its_contents_as_code() {
        let blocks = parse("Before\n\n```ts\nconst x = 1;\n\nstill code?");
        let Block::Paragraph(spans) = &blocks[0] else {
            panic!("{blocks:?}")
        };
        assert_eq!(plain(spans), "Before");
        let Block::Code { lang, text } = &blocks[1] else {
            panic!("{blocks:?}")
        };
        assert_eq!(lang.as_deref(), Some("ts"));
        assert!(text.contains("const x = 1;"));
        assert!(text.contains("still code?"));
    }

    #[test]
    fn raw_html_is_text_and_unsafe_links_stay_inert() {
        let blocks = parse(
            "<script>alert(1)</script>\n\n[bad](javascript:alert(1)) [file](file:///etc/passwd) [ok](https://x.dev)",
        );
        let Block::Paragraph(spans) = &blocks[0] else {
            panic!("{blocks:?}")
        };
        assert_eq!(plain(spans), "<script>alert(1)</script>");
        let Block::Paragraph(spans) = &blocks[1] else {
            panic!("{blocks:?}")
        };
        let links: Vec<_> = spans
            .iter()
            .filter_map(|span| span.link.as_deref())
            .collect();
        assert_eq!(
            links,
            ["javascript:alert(1)", "file:///etc/passwd", "https://x.dev"]
        );
        assert_eq!(
            links
                .into_iter()
                .filter(|url| is_openable(url))
                .collect::<Vec<_>>(),
            ["https://x.dev"]
        );
    }

    fn reference_ids(spans: &[Span]) -> Vec<&str> {
        spans
            .iter()
            .filter_map(|s| s.reference.as_deref())
            .collect()
    }

    #[test]
    fn task_ids_in_prose_become_reference_spans() {
        let blocks = parse("Done: ptask_92e782f4a3, then (ptask_ab12cd34ef). **ptask_b0**!");
        let Block::Paragraph(spans) = &blocks[0] else {
            panic!("{blocks:?}")
        };
        assert_eq!(
            reference_ids(spans),
            ["ptask_92e782f4a3", "ptask_ab12cd34ef", "ptask_b0"]
        );
        assert_eq!(
            plain(spans),
            "Done: ptask_92e782f4a3, then (ptask_ab12cd34ef). ptask_b0!"
        );
        assert!(spans
            .iter()
            .any(|s| s.reference.as_deref() == Some("ptask_b0") && s.bold));
        assert!(spans
            .iter()
            .any(|s| s.reference.is_none() && s.text == ", then ("));
    }

    /// How a PM or worker writes ids: in code spans, bold, lists, of every
    /// kind. Each is a reference, and a code span of only ids is no longer code.
    #[test]
    fn agent_written_ids_of_every_kind_become_references() {
        let blocks = parse(concat!(
            "Created `ptask_e6b7833df3` and proposed **paction_0a1b2c3d4e**.\n\n",
            "- Workstream `ws_40d8bfa532`, run `run_1f2e3d4c5b`\n",
            "- Note pnote_3580a4c83a\n",
        ));
        let Block::Paragraph(spans) = &blocks[0] else {
            panic!("{blocks:?}")
        };
        assert_eq!(
            reference_ids(spans),
            ["ptask_e6b7833df3", "paction_0a1b2c3d4e"]
        );
        assert!(spans
            .iter()
            .filter(|s| s.reference.is_some())
            .all(|s| !s.code));
        let Block::List { items, .. } = &blocks[1] else {
            panic!("{blocks:?}")
        };
        let item_ids: Vec<&str> = items
            .iter()
            .flat_map(|item| match &item[0] {
                Block::Paragraph(spans) => reference_ids(spans),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            item_ids,
            ["ws_40d8bfa532", "run_1f2e3d4c5b", "pnote_3580a4c83a"]
        );
    }

    #[test]
    fn commands_fenced_code_and_links_stay_literal() {
        let blocks = parse(
            "Run `autopilot task show ptask_aa11` or [ptask_bb22](https://x.dev/ptask_cc33).\n\n```\nptask_dd44\n```\n\n| A |\n| --- |\n| ptask_ee55 |",
        );
        let Block::Paragraph(spans) = &blocks[0] else {
            panic!("{blocks:?}")
        };
        assert!(reference_ids(spans).is_empty());
        assert_eq!(
            plain(spans),
            "Run autopilot task show ptask_aa11 or ptask_bb22."
        );
        assert!(spans.iter().any(|s| s.code));
        assert_eq!(
            spans.iter().find_map(|s| s.link.as_deref()),
            Some("https://x.dev/ptask_cc33")
        );
        assert_eq!(
            blocks[1],
            Block::Code {
                lang: None,
                text: "ptask_dd44".into()
            }
        );
        let Block::Table { rows, .. } = &blocks[2] else {
            panic!("{blocks:?}")
        };
        assert_eq!(reference_ids(&rows[0][0]), ["ptask_ee55"]);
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
