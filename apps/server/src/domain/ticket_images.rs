//! Images embedded in a tracker ticket's description (`ticket-images.ts`).
//!
//! A bug report carries its screenshot as a link that only the tracker's
//! credential can open, and an agent's sandbox has neither the network nor
//! the token. When work starts on a ticket the control plane downloads those
//! images with the connection's credential and hands them to the run as
//! ordinary attachments (`attachments::with_ticket_images`). A tracker says
//! which URLs it will send its credential to; every other URL is skipped.

use std::sync::LazyLock;
use std::time::Duration;

use autopilot_contracts::attachments::{MAX_ATTACHMENTS, MAX_ATTACHMENT_BYTES};
use autopilot_contracts::js;
use base64::Engine;
use futures_util::future::join_all;
use regex::Regex;
use serde_json::{json, Value};

/// One image a ticket body embeds: its URL, and the alt text or file name the agent is told it is.
#[derive(Debug, PartialEq)]
pub struct TicketImageReference {
    pub url: String,
    pub name: String,
}

/// How a tracker fetches one image: the URL and its credential headers.
pub struct ImageRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
}

static MARKDOWN_IMAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"!\[([^\]]*)\]\(\s*<?([^\s)>]+)>?(?:\s+["'][^"']*["'])?\s*\)"#).unwrap());
static HTML_IMAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<img\b[^>]*>").unwrap());

fn attribute(tag: &str, name: &str) -> String {
    let pattern = Regex::new(&format!(r#"(?i)\b{name}\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#)).unwrap();
    pattern
        .captures(tag)
        .and_then(|found| found.get(1).or_else(|| found.get(2)).or_else(|| found.get(3)))
        .map_or_else(String::new, |value| js::trim(value.as_str()).to_string())
}

fn decode_entities(value: &str) -> String {
    value.replace("&amp;", "&").replace("&quot;", "\"").replace("&#39;", "'")
}

fn name_for(url: &url::Url, alt: &str) -> String {
    let label = alt.split_whitespace().collect::<Vec<_>>().join(" ");
    if !label.is_empty() {
        return js::slice(&label, 0, 200);
    }
    let file = url.path_segments().and_then(|segments| segments.rev().find(|segment| !segment.is_empty())).unwrap_or_default();
    let file = crate::auth::decode_uri_component(file).unwrap_or_else(|| file.to_string());
    let file = js::slice(&file, 0, 200);
    if file.is_empty() {
        "image".into()
    } else {
        file
    }
}

/// `ticketImageReferences`: the http(s) images a ticket body embeds, in order, without duplicates.
pub fn ticket_image_references(markdown: &str) -> Vec<TicketImageReference> {
    let mut found: Vec<(usize, String, String)> = MARKDOWN_IMAGE
        .captures_iter(markdown)
        .map(|captures| (captures.get(0).map_or(0, |all| all.start()), captures[2].to_string(), captures[1].to_string()))
        .collect();
    for tag in HTML_IMAGE.find_iter(markdown) {
        found.push((tag.start(), decode_entities(&attribute(tag.as_str(), "src")), decode_entities(&attribute(tag.as_str(), "alt"))));
    }
    found.sort_by_key(|(index, _, _)| *index);
    let mut references: Vec<TicketImageReference> = Vec::new();
    for (_, raw, alt) in found {
        let Ok(url) = url::Url::parse(&raw) else { continue };
        if url.scheme() != "https" && url.scheme() != "http" {
            continue;
        }
        if references.iter().any(|known| known.url == url.as_str()) {
            continue;
        }
        references.push(TicketImageReference { name: name_for(&url, &alt), url: url.into() });
    }
    references
}

/// The image type the bytes are; SVG is excluded, as for user attachments, because it can carry script.
pub fn sniff_image_type(bytes: &[u8]) -> Option<&'static str> {
    let at = |range: std::ops::Range<usize>| bytes.get(range).unwrap_or_default();
    if at(0..8) == [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a] {
        Some("image/png")
    } else if at(0..3) == [0xff, 0xd8, 0xff] {
        Some("image/jpeg")
    } else if at(0..6) == b"GIF87a" || at(0..6) == b"GIF89a" {
        Some("image/gif")
    } else if at(0..4) == b"RIFF" && at(8..12) == b"WEBP" {
        Some("image/webp")
    } else if at(4..8) == b"ftyp" && (at(8..12) == b"avif" || at(8..12) == b"avis") {
        Some("image/avif")
    } else {
        None
    }
}

/// `downloadTicketImage`: one image as `{ name, mimeType, data }`, or `None`
/// for anything that is not a supported image within the attachment limit. A
/// broken link must not stop the work from starting. The type comes from the
/// bytes, not the response header.
async fn download(request: ImageRequest, name: String) -> Option<Value> {
    let mut builder = crate::http::client().get(&request.url).timeout(Duration::from_secs(15));
    for (header, value) in &request.headers {
        builder = builder.header(header, value);
    }
    let response = builder.send().await.ok().filter(|response| response.status().is_success())?;
    if response.content_length().is_some_and(|declared| declared as usize > MAX_ATTACHMENT_BYTES) {
        return None;
    }
    let bytes = response.bytes().await.ok()?;
    if bytes.is_empty() || bytes.len() > MAX_ATTACHMENT_BYTES {
        return None;
    }
    let mime_type = sniff_image_type(&bytes)?;
    Some(json!({ "name": name, "mimeType": mime_type, "data": base64::engine::general_purpose::STANDARD.encode(&bytes) }))
}

/// `downloadTicketImages`: the images a ticket body embeds, at most as many
/// as can be attached, each fetched as `request_for` asks or skipped.
pub async fn download_ticket_images(markdown: &str, request_for: impl Fn(&str) -> Option<ImageRequest>) -> Vec<Value> {
    let downloads = ticket_image_references(markdown)
        .into_iter()
        .take(MAX_ATTACHMENTS)
        .filter_map(|reference| request_for(&reference.url).map(|request| download(request, reference.name)));
    join_all(downloads).await.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_and_html_images_are_found_in_order_once_each() {
        let body = r#"Steps. ![Login screen](https://uploads.linear.app/a/shot.png "title")
<img alt="Second &amp; last" src='https://example.com/x/two%20words.jpg'> and again ![](https://uploads.linear.app/a/shot.png)
![local](./relative.png) ![](https://example.com/files/)"#;
        let found = ticket_image_references(body);
        assert_eq!(
            found,
            [
                TicketImageReference { url: "https://uploads.linear.app/a/shot.png".into(), name: "Login screen".into() },
                TicketImageReference { url: "https://example.com/x/two%20words.jpg".into(), name: "Second & last".into() },
                TicketImageReference { url: "https://example.com/files/".into(), name: "files".into() },
            ]
        );
    }

    #[test]
    fn only_supported_image_bytes_are_kept() {
        assert_eq!(sniff_image_type(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0]), Some("image/png"));
        assert_eq!(sniff_image_type(&[0xff, 0xd8, 0xff, 0xe0]), Some("image/jpeg"));
        assert_eq!(sniff_image_type(b"GIF89a..."), Some("image/gif"));
        assert_eq!(sniff_image_type(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff_image_type(b"\0\0\0\x1cftypavif"), Some("image/avif"));
        assert_eq!(sniff_image_type(b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"), None);
        assert_eq!(sniff_image_type(b""), None);
    }
}
