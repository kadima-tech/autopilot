//! Images already on the control plane: the `AttachmentRef` / `ImageOutput`
//! references chat entries carry, `/api/attachments/:id`, the user message's
//! `@⟦name⟧(attachment:id)` mentions (`parseAttachmentMentions`,
//! `attachmentForMention` and `UserMessage.tsx`), the viewer's wrap-around
//! stepping (`ImagePreview.tsx`) and thumbnail sizing.

use crate::api::{encode, ApiClient, ApiError, ApiResult};
use serde_json::Value;

/// An `AttachmentRef`, plus the caption an agent gave an `ImageOutput`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AttachmentRef {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub size: u64,
    pub caption: String,
}

impl AttachmentRef {
    /// A reference with at least an id; the rest default.
    pub fn from_value(value: &Value) -> Option<Self> {
        let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or("");
        let id = text("id").trim();
        if id.is_empty() {
            return None;
        }
        Some(Self {
            id: id.to_owned(),
            name: text("name").to_owned(),
            mime_type: text("mimeType").to_owned(),
            size: value.get("size").and_then(Value::as_u64).unwrap_or(0),
            caption: text("caption").to_owned(),
        })
    }

    /// `parseImageOutput`: id, name, type and size are all required.
    pub fn image_output(value: &Value) -> Option<Self> {
        let complete = ["name", "mimeType"]
            .iter()
            .all(|key| value.get(*key).is_some_and(Value::is_string))
            && value.get("size").is_some_and(Value::is_number);
        complete.then(|| Self::from_value(value)).flatten()
    }

    /// The viewer's title: the caption, else the file name.
    pub fn title(&self) -> &str {
        if self.caption.is_empty() {
            &self.name
        } else {
            &self.caption
        }
    }

    pub fn path(&self) -> String {
        attachment_path(&self.id)
    }
}

/// The attachments recorded on a user message or a task.
pub fn attachment_refs(values: &[Value]) -> Vec<AttachmentRef> {
    values
        .iter()
        .filter_map(AttachmentRef::from_value)
        .collect()
}

/// `parseImageOutputs`: malformed entries and repeated ids are dropped.
pub fn image_outputs(value: Option<&Value>) -> Vec<AttachmentRef> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    let mut out: Vec<AttachmentRef> = Vec::new();
    for image in items.iter().filter_map(AttachmentRef::image_output) {
        if !out.iter().any(|seen| seen.id == image.id) {
            out.push(image);
        }
    }
    out
}

/// The web's `attachmentUrl`.
pub fn attachment_path(id: &str) -> String {
    format!("/api/attachments/{}", encode(id))
}

/// Where an image's bytes come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageSource {
    /// A path on the control plane (`/api/attachments/…`), read with the
    /// client's token.
    Api(String),
    /// An absolute URL, read without credentials.
    Remote(String),
    /// A `data:` URI's own bytes (a generated image carried inline).
    Inline(Vec<u8>),
}

/// The bytes of a base64 `data:image/…` URI.
fn data_uri_bytes(url: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    let rest = url.strip_prefix("data:image/")?;
    let (meta, data) = rest.split_once(',')?;
    if !meta.ends_with(";base64") {
        return None;
    }
    base64::engine::general_purpose::STANDARD
        .decode(data.trim())
        .ok()
}

pub fn image_source(url: &str) -> Option<ImageSource> {
    let url = url.trim();
    if url.starts_with('/') && !url.starts_with("//") {
        Some(ImageSource::Api(url.to_owned()))
    } else if url.starts_with("https://") || url.starts_with("http://") {
        Some(ImageSource::Remote(url.to_owned()))
    } else if url.starts_with("data:") {
        data_uri_bytes(url).map(ImageSource::Inline)
    } else {
        None
    }
}

/// The image type of `bytes`, by signature.
pub fn image_kind(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        let head = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]);
        head.contains("<svg").then_some("svg")
    }
}

impl ApiClient {
    /// An image's bytes, capped at 32 MB.
    pub fn image_bytes(&self, source: &ImageSource) -> ApiResult<Vec<u8>> {
        use std::io::Read;
        if let ImageSource::Inline(bytes) = source {
            return Ok(bytes.clone());
        }
        let agent = ureq::AgentBuilder::new()
            .timeout(std::time::Duration::from_secs(30))
            .build();
        let request = match source {
            ImageSource::Api(path) => self.request_on(&agent, "GET", path),
            ImageSource::Remote(url) => agent.get(url),
            ImageSource::Inline(_) => unreachable!("answered above"),
        };
        let response = request.call().map_err(|error| match error {
            ureq::Error::Status(401, _) => ApiError::Unauthorized {
                token_sent: self.has_token(),
            },
            ureq::Error::Status(status, _) => ApiError::Status {
                status,
                message: "The image could not be loaded.".to_owned(),
            },
            other => ApiError::Unreachable(other.to_string()),
        })?;
        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(32 * 1024 * 1024)
            .read_to_end(&mut bytes)
            .map_err(|error| ApiError::Decode(error.to_string()))?;
        Ok(bytes)
    }

    /// `GET /api/attachments/:id`.
    pub fn attachment(&self, id: &str) -> ApiResult<Vec<u8>> {
        self.image_bytes(&ImageSource::Api(attachment_path(id)))
    }
}

/// An `@⟦name⟧` or `@⟦name⟧(attachment:id)` mention, at byte offsets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentMention {
    pub name: String,
    pub attachment_id: Option<String>,
    pub start: usize,
    pub end: usize,
}

const OPEN: &str = "@⟦";
const CLOSE: char = '⟧';
const ID_PREFIX: &str = "(attachment:";

fn mention_at(text: &str, start: usize) -> Option<AttachmentMention> {
    let rest = text[start..].strip_prefix(OPEN)?;
    let close = rest.find([CLOSE, '\n']).filter(|ix| *ix > 0)?;
    if !rest[close..].starts_with(CLOSE) {
        return None;
    }
    let name = rest[..close].trim().to_owned();
    let mut end = start + OPEN.len() + close + CLOSE.len_utf8();
    let mut attachment_id = None;
    if let Some(after) = text[end..].strip_prefix(ID_PREFIX) {
        let len = after
            .find(|c: char| c == ')' || c.is_whitespace())
            .unwrap_or(after.len());
        if len > 0 && after[len..].starts_with(')') {
            attachment_id = Some(after[..len].to_owned());
            end += ID_PREFIX.len() + len + 1;
        }
    }
    Some(AttachmentMention {
        name,
        attachment_id,
        start,
        end,
    })
}

/// `parseAttachmentMentions`: the mentions in `text`, in source order.
pub fn parse_mentions(text: &str) -> Vec<AttachmentMention> {
    let mut out = Vec::new();
    let mut index = 0;
    while let Some(found) = text[index..].find(OPEN) {
        let start = index + found;
        match mention_at(text, start) {
            Some(mention) => {
                index = mention.end;
                out.push(mention);
            }
            None => index = start + 1,
        }
    }
    out
}

/// `attachmentForMention`: by id, then by exact name, then ignoring case.
pub fn attachment_for_mention(
    mention: &AttachmentMention,
    images: &[AttachmentRef],
) -> Option<usize> {
    if let Some(id) = &mention.attachment_id {
        if let Some(ix) = images.iter().position(|image| image.id == *id) {
            return Some(ix);
        }
    }
    images
        .iter()
        .position(|image| image.name == mention.name)
        .or_else(|| {
            let lower = mention.name.to_lowercase();
            images
                .iter()
                .position(|image| image.name.to_lowercase() == lower)
        })
}

/// A piece of a paragraph that holds mentions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    Text(String),
    /// A mention chip; `image` indexes the message's attachments, `None` when
    /// the file is not available.
    Mention {
        name: String,
        image: Option<usize>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptBlock {
    Markdown(String),
    /// A paragraph with mention chips inline.
    Inline(Vec<Inline>),
}

/// How a user message lays out: its blocks, and the attachments (by index)
/// still shown in the thumbnail row because no mention showed them inline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptLayout {
    pub blocks: Vec<PromptBlock>,
    pub rest: Vec<usize>,
}

/// `UserMessage`: mentions become inline chips where the user wrote them
/// (outside code fences), and an image shown inline is not repeated.
pub fn prompt_layout(text: &str, images: &[AttachmentRef]) -> PromptLayout {
    let mentions = parse_mentions(text);
    let referenced: Vec<usize> = mentions
        .iter()
        .filter_map(|mention| attachment_for_mention(mention, images))
        .collect();
    let rest = (0..images.len())
        .filter(|ix| !referenced.contains(ix))
        .collect();
    if mentions.is_empty() {
        let blocks = if text.trim().is_empty() {
            Vec::new()
        } else {
            vec![PromptBlock::Markdown(text.to_owned())]
        };
        return PromptLayout { blocks, rest };
    }

    let mut blocks = Vec::new();
    let mut markdown = String::new();
    let flush_markdown = |markdown: &mut String, blocks: &mut Vec<PromptBlock>| {
        let text = std::mem::take(markdown);
        if !text.trim().is_empty() {
            blocks.push(PromptBlock::Markdown(text.trim_end().to_owned()));
        }
    };
    for (chunk, fenced) in paragraphs(text) {
        let mentions = if fenced {
            Vec::new()
        } else {
            parse_mentions(&chunk)
        };
        if mentions.is_empty() {
            markdown.push_str(&chunk);
            markdown.push_str("\n\n");
            continue;
        }
        flush_markdown(&mut markdown, &mut blocks);
        let mut inline = Vec::new();
        let mut cursor = 0;
        for mention in mentions {
            push_text(&mut inline, &chunk[cursor..mention.start]);
            inline.push(Inline::Mention {
                image: attachment_for_mention(&mention, images),
                name: mention.name,
            });
            cursor = mention.end;
        }
        push_text(&mut inline, &chunk[cursor..]);
        blocks.push(PromptBlock::Inline(inline));
    }
    flush_markdown(&mut markdown, &mut blocks);
    PromptLayout { blocks, rest }
}

fn push_text(inline: &mut Vec<Inline>, text: &str) {
    let text = text.trim();
    if !text.is_empty() {
        inline.push(Inline::Text(text.to_owned()));
    }
}

/// Blank-line separated paragraphs, keeping fenced code whole; each with
/// whether it is (or holds) a fence.
fn paragraphs(text: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut lines: Vec<&str> = Vec::new();
    let mut fenced = false;
    let mut in_fence = false;
    for line in text.split('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            fenced = true;
        } else if !in_fence && line.trim().is_empty() {
            if !lines.is_empty() {
                out.push((lines.join("\n"), fenced));
            }
            lines.clear();
            fenced = false;
            continue;
        }
        lines.push(line);
    }
    if !lines.is_empty() {
        out.push((lines.join("\n"), fenced));
    }
    out
}

/// `nextImageIndex`: the viewer wraps, so it never dead-ends.
pub fn next_index(index: usize, count: usize) -> usize {
    if count == 0 {
        0
    } else {
        (index + 1) % count
    }
}

/// `previousImageIndex`.
pub fn previous_index(index: usize, count: usize) -> usize {
    if count == 0 {
        0
    } else {
        (index % count + count - 1) % count
    }
}

/// Previews a result gallery shows at once for the content width: 2 at 900px,
/// 3 at 1320px, 4 at 1600px and wider.
pub fn gallery_visible(width: f32) -> usize {
    if width >= 1600. {
        4
    } else if width >= 1320. {
        3
    } else {
        2
    }
}

/// The range of previews a gallery shows: the window starting at `first`,
/// clamped so it never runs past the end. A single image shows no controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GalleryWindow {
    pub start: usize,
    pub end: usize,
    pub total: usize,
}

impl GalleryWindow {
    pub fn new(first: usize, total: usize, visible: usize) -> Self {
        let visible = visible.max(1);
        let start = first.min(total.saturating_sub(visible));
        Self { start, end: (start + visible).min(total), total }
    }

    /// Whether to show the arrows and the range at all.
    pub fn scrolls(&self) -> bool {
        self.total > 1 && self.total > self.end - self.start
    }

    pub fn can_previous(&self) -> bool {
        self.start > 0
    }

    pub fn can_next(&self) -> bool {
        self.end < self.total
    }

    /// "1–2 of 6", or "1 of 2" for a single preview.
    pub fn range(&self) -> String {
        if self.end - self.start <= 1 {
            format!("{} of {}", self.start + 1, self.total)
        } else {
            format!("{}–{} of {}", self.start + 1, self.end, self.total)
        }
    }
}

/// The pixel size of a PNG, GIF, JPEG or WebP, from its header.
pub fn image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let be16 = |at: usize| Some(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?) as u32);
    let le16 = |at: usize| Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?) as u32);
    let le24 = |at: usize| {
        let b = bytes.get(at..at + 3)?;
        Some(b[0] as u32 | (b[1] as u32) << 8 | (b[2] as u32) << 16)
    };
    let size = match image_kind(bytes)? {
        "png" => {
            let w = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
            let h = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
            (w, h)
        }
        "gif" => (le16(6)?, le16(8)?),
        "jpeg" => {
            let mut pos = 2;
            loop {
                while *bytes.get(pos)? != 0xff {
                    pos += 1;
                }
                while *bytes.get(pos)? == 0xff {
                    pos += 1;
                }
                let marker = *bytes.get(pos)?;
                let at = pos - 1;
                match marker {
                    0xc0..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc) => {
                        break (be16(at + 7)?, be16(at + 5)?);
                    }
                    0xd0..=0xd9 | 0x01 => pos += 1,
                    _ => pos = at + 2 + be16(at + 2)? as usize,
                }
            }
        }
        "webp" => match bytes.get(12..16)? {
            b"VP8 " => (le16(26)? & 0x3fff, le16(28)? & 0x3fff),
            b"VP8L" => {
                let b = bytes.get(21..25)?;
                let (b0, b1, b2, b3) = (b[0] as u32, b[1] as u32, b[2] as u32, b[3] as u32);
                (
                    1 + (((b1 & 0x3f) << 8) | b0),
                    1 + (((b3 & 0x0f) << 10) | (b2 << 2) | ((b1 & 0xc0) >> 6)),
                )
            }
            b"VP8X" => (1 + le24(24)?, 1 + le24(27)?),
            _ => return None,
        },
        _ => return None,
    };
    (size.0 > 0 && size.1 > 0).then_some(size)
}

/// `size` scaled down (never up) to fit `max_w` × `max_h`, like
/// `max-width` / `max-height` with `object-fit: contain`.
pub fn fit_within(size: (u32, u32), max_w: f32, max_h: f32) -> (f32, f32) {
    let (w, h) = (size.0.max(1) as f32, size.1.max(1) as f32);
    let scale = (max_w / w).min(max_h / h).min(1.);
    (w * scale, h * scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gallery_shows_more_previews_as_the_width_grows() {
        assert_eq!(gallery_visible(900.), 2);
        assert_eq!(gallery_visible(1320.), 3);
        assert_eq!(gallery_visible(1600.), 4);
    }

    #[test]
    fn the_gallery_window_clamps_and_disables_the_ends() {
        let first = GalleryWindow::new(0, 6, 2);
        assert_eq!(first.range(), "1–2 of 6");
        assert!(!first.can_previous() && first.can_next() && first.scrolls());
        let last = GalleryWindow::new(9, 6, 2);
        assert_eq!(last.range(), "5–6 of 6");
        assert!(last.can_previous() && !last.can_next());
        let one = GalleryWindow::new(0, 1, 2);
        assert!(!one.scrolls());
        assert!(!GalleryWindow::new(0, 2, 2).scrolls());
    }
    use serde_json::json;

    fn image(id: &str, name: &str) -> AttachmentRef {
        AttachmentRef {
            id: id.into(),
            name: name.into(),
            mime_type: "image/png".into(),
            ..Default::default()
        }
    }

    #[test]
    fn references_parse_leniently_and_outputs_strictly() {
        let refs = attachment_refs(&[
            json!({ "id": "att_1", "name": "a.png", "mimeType": "image/png", "size": 3 }),
            json!({ "name": "no id" }),
            json!({ "id": "att_2" }),
        ]);
        assert_eq!(refs.len(), 2);
        assert_eq!((refs[0].size, refs[1].name.as_str()), (3, ""));

        let outputs = image_outputs(Some(&json!([
            { "id": "i1", "name": "shot.png", "mimeType": "image/png", "size": 9, "caption": "Before" },
            { "id": "i1", "name": "again.png", "mimeType": "image/png", "size": 9 },
            { "id": "i2", "name": "bad.png" },
            { "id": "i3", "name": "after.png", "mimeType": "image/png", "size": 1 },
        ])));
        let ids: Vec<_> = outputs.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["i1", "i3"]);
        assert_eq!(outputs[0].title(), "Before");
        assert_eq!(outputs[1].title(), "after.png");
        assert!(image_outputs(Some(&json!({}))).is_empty());
        assert!(image_outputs(None).is_empty());
    }

    #[test]
    fn the_attachment_path_encodes_the_id() {
        assert_eq!(attachment_path("att_1"), "/api/attachments/att_1");
        assert_eq!(attachment_path("a b/c"), "/api/attachments/a%20b%2Fc");
        assert_eq!(image("x", "y").path(), "/api/attachments/x");
        assert_eq!(
            image_source(&attachment_path("a")),
            Some(ImageSource::Api("/api/attachments/a".into()))
        );
    }

    #[test]
    fn a_base64_data_uri_carries_its_own_bytes() {
        assert_eq!(
            image_source("data:image/png;base64,iVBORw0KGgo="),
            Some(ImageSource::Inline(b"\x89PNG\r\n\x1a\n".to_vec()))
        );
        assert_eq!(image_source("data:image/svg+xml,<svg/>"), None, "only base64 is read");
        assert_eq!(image_source("data:text/html;base64,PGI+"), None);
    }

    #[test]
    fn mentions_parse_like_the_contract() {
        let text = "See @⟦shot.png⟧(attachment:att_9) and @⟦ other.png ⟧, not @⟦broken\n⟧ or @⟦⟧.";
        let mentions = parse_mentions(text);
        assert_eq!(mentions.len(), 2);
        assert_eq!(mentions[0].name, "shot.png");
        assert_eq!(mentions[0].attachment_id.as_deref(), Some("att_9"));
        assert_eq!(
            &text[mentions[0].start..mentions[0].end],
            "@⟦shot.png⟧(attachment:att_9)"
        );
        assert_eq!(mentions[1].name, "other.png");
        assert_eq!(mentions[1].attachment_id, None);
        assert_eq!(&text[mentions[1].start..mentions[1].end], "@⟦ other.png ⟧");
        let open = parse_mentions("@⟦a⟧(attachment:x y)");
        assert_eq!(open[0].attachment_id, None, "an id stops at whitespace");
        assert_eq!(open[0].end, "@⟦a⟧".len());
        assert!(parse_mentions("plain @ text ⟦⟧").is_empty());
    }

    #[test]
    fn a_mention_finds_its_attachment_by_id_then_name() {
        let images = [image("a1", "Shot.png"), image("a2", "other.png")];
        let mention = |name: &str, id: Option<&str>| AttachmentMention {
            name: name.into(),
            attachment_id: id.map(str::to_owned),
            start: 0,
            end: 0,
        };
        assert_eq!(
            attachment_for_mention(&mention("x", Some("a2")), &images),
            Some(1)
        );
        assert_eq!(
            attachment_for_mention(&mention("Shot.png", Some("gone")), &images),
            Some(0)
        );
        assert_eq!(
            attachment_for_mention(&mention("shot.PNG", None), &images),
            Some(0)
        );
        assert_eq!(
            attachment_for_mention(&mention("missing", None), &images),
            None
        );
        assert_eq!(
            attachment_for_mention(&mention("Shot.png", None), &[]),
            None
        );
    }

    #[test]
    fn the_prompt_shows_mentioned_images_inline_and_the_rest_in_the_row() {
        let images = [image("a1", "one.png"), image("a2", "two.png")];
        let plain = prompt_layout("Just text", &images);
        assert_eq!(plain.blocks, [PromptBlock::Markdown("Just text".into())]);
        assert_eq!(plain.rest, [0, 1]);
        assert!(prompt_layout("  ", &images).blocks.is_empty());

        let text = "# Title\n\nCompare @⟦one.png⟧(attachment:a1) with @⟦gone.png⟧ please\n\n```\n@⟦two.png⟧\n```";
        let layout = prompt_layout(text, &images);
        assert_eq!(
            layout.rest,
            Vec::<usize>::new(),
            "the fenced mention still counts"
        );
        assert_eq!(
            layout.blocks,
            [
                PromptBlock::Markdown("# Title".into()),
                PromptBlock::Inline(vec![
                    Inline::Text("Compare".into()),
                    Inline::Mention {
                        name: "one.png".into(),
                        image: Some(0)
                    },
                    Inline::Text("with".into()),
                    Inline::Mention {
                        name: "gone.png".into(),
                        image: None
                    },
                    Inline::Text("please".into()),
                ]),
                PromptBlock::Markdown("```\n@⟦two.png⟧\n```".into()),
            ]
        );

        let fence = "```\nline\n\nmore\n```\n\n@⟦one.png⟧";
        let layout = prompt_layout(fence, &images);
        assert_eq!(
            layout.blocks[0],
            PromptBlock::Markdown("```\nline\n\nmore\n```".into())
        );
        assert_eq!(layout.rest, [1]);
    }

    #[test]
    fn the_viewer_wraps_both_ways() {
        assert_eq!(next_index(0, 3), 1);
        assert_eq!(next_index(2, 3), 0);
        assert_eq!(previous_index(0, 3), 2);
        assert_eq!(previous_index(2, 3), 1);
        assert_eq!(next_index(0, 1), 0);
        assert_eq!(previous_index(0, 1), 0);
        assert_eq!((next_index(4, 0), previous_index(4, 0)), (0, 0));
    }

    #[test]
    fn dimensions_come_from_the_header() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend(640u32.to_be_bytes());
        png.extend(480u32.to_be_bytes());
        assert_eq!(image_dimensions(&png), Some((640, 480)));

        let mut gif = b"GIF89a".to_vec();
        gif.extend(300u16.to_le_bytes());
        gif.extend(200u16.to_le_bytes());
        assert_eq!(image_dimensions(&gif), Some((300, 200)));

        let mut jpeg = vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0x00, 0x00];
        jpeg.extend([0xff, 0xc0, 0x00, 0x11, 0x08]);
        jpeg.extend(120u16.to_be_bytes());
        jpeg.extend(160u16.to_be_bytes());
        assert_eq!(image_dimensions(&jpeg), Some((160, 120)));

        let mut webp = b"RIFF\0\0\0\0WEBPVP8X".to_vec();
        webp.extend([0; 8]);
        webp.extend([0x1f, 0x03, 0x00, 0xdf, 0x01, 0x00]);
        assert_eq!(image_dimensions(&webp), Some((800, 480)));

        assert_eq!(image_dimensions(b"\x89PNG\r\n\x1a\n"), None);
        assert_eq!(image_dimensions(b"not an image"), None);
    }

    #[test]
    fn thumbnails_shrink_to_fit_but_never_grow() {
        assert_eq!(fit_within((480, 320), 240., 160.), (240., 160.));
        assert_eq!(fit_within((1000, 100), 240., 160.), (240., 24.));
        assert_eq!(fit_within((100, 1000), 240., 160.), (16., 160.));
        assert_eq!(fit_within((50, 40), 240., 160.), (50., 40.));
    }
}
