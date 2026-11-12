//! Images attached to a command before it is sent: the limits, wording and
//! payload of the web's `useAttachments` (`apps/web/src/components/Attachments.tsx`)
//! and `MAX_ATTACHMENT*` from `packages/contracts`.

use serde_json::{json, Value};
use std::path::Path;

pub const MAX_ATTACHMENTS: usize = 6;
pub const MAX_ATTACHMENT_BYTES: usize = 6 * 1024 * 1024;
pub const MAX_ATTACHMENT_TOTAL_BYTES: usize = 16 * 1024 * 1024;

/// A file or pasted image the user offered, before the limits are applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub name: String,
    /// `image/…` (or another type) as a browser would report it; empty when unknown.
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

impl Candidate {
    pub fn from_file(path: &Path, bytes: Vec<u8>) -> Self {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self {
            mime_type: mime_for(&name).to_owned(),
            name,
            bytes,
        }
    }

    fn is_image(&self) -> bool {
        self.mime_type.starts_with("image/")
    }

    fn accepted(&self) -> bool {
        matches!(
            self.mime_type.as_str(),
            "image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/webp" | "image/avif"
        )
    }
}

/// The type a browser reports for a file name, by extension.
pub fn mime_for(name: &str) -> &'static str {
    let ext = Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "svg" => "image/svg+xml",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "ico" => "image/x-icon",
        _ => "",
    }
}

/// An image accepted into the draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    pub name: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

impl Attachment {
    pub fn size(&self) -> usize {
        self.bytes.len()
    }

    /// `ImageAttachmentInput`: the bare base64 payload.
    pub fn payload(&self) -> Value {
        json!({ "name": self.name, "mimeType": self.mime_type, "data": base64(&self.bytes) })
    }
}

pub fn payload(items: &[Attachment]) -> Value {
    Value::Array(items.iter().map(Attachment::payload).collect())
}

/// `useAttachments().add`: the candidates that fit beside `existing`, and
/// the last refusal in the web's words. `None` keeps the current message.
pub fn admit(
    existing: &[Attachment],
    candidates: Vec<Candidate>,
) -> (Vec<Attachment>, Option<Option<String>>) {
    let offered = candidates.len();
    let images: Vec<Candidate> = candidates.into_iter().filter(Candidate::is_image).collect();
    if images.is_empty() {
        let error = (offered > 0).then(|| Some("Only images can be attached.".to_owned()));
        return (Vec::new(), error);
    }
    let mut error = None;
    let mut next = Vec::new();
    let mut total: usize = existing.iter().map(Attachment::size).sum();
    for file in images {
        if existing.len() + next.len() >= MAX_ATTACHMENTS {
            error = Some(format!("You can attach up to {MAX_ATTACHMENTS} images."));
            break;
        }
        if !file.accepted() {
            error = Some(format!(
                "{}: use a PNG, JPEG, GIF, WebP, or AVIF image.",
                file.name
            ));
            continue;
        }
        if file.bytes.len() > MAX_ATTACHMENT_BYTES {
            error = Some(format!(
                "{} is larger than {}.",
                file.name,
                format_size(MAX_ATTACHMENT_BYTES)
            ));
            continue;
        }
        if total + file.bytes.len() > MAX_ATTACHMENT_TOTAL_BYTES {
            error = Some(format!(
                "Attachments are limited to {} in total.",
                format_size(MAX_ATTACHMENT_TOTAL_BYTES)
            ));
            break;
        }
        total += file.bytes.len();
        next.push(Attachment {
            name: if file.name.is_empty() {
                "pasted-image".to_owned()
            } else {
                file.name
            },
            mime_type: file.mime_type.to_lowercase(),
            bytes: file.bytes,
        });
    }
    (next, Some(error))
}

/// `formatSize`.
pub fn format_size(bytes: usize) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    if bytes < 1024 * 1024 {
        return format!("{} KB", (bytes as f64 / 1024.0).round());
    }
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

pub fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16
            | (*chunk.get(1).unwrap_or(&0) as u32) << 8
            | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(TABLE[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(name: &str, size: usize) -> Candidate {
        Candidate {
            name: name.into(),
            mime_type: mime_for(name).into(),
            bytes: vec![0; size],
        }
    }

    #[test]
    fn base64_matches_the_standard_alphabet_and_padding() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(&[0xff, 0xfe, 0x00]), "//4A");
    }

    #[test]
    fn sizes_read_like_the_web() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536), "2 KB");
        assert_eq!(format_size(MAX_ATTACHMENT_BYTES), "6.0 MB");
        assert_eq!(format_size(16 * 1024 * 1024), "16.0 MB");
    }

    #[test]
    fn types_come_from_the_extension() {
        assert_eq!(mime_for("Shot.PNG"), "image/png");
        assert_eq!(mime_for("a.jpeg"), "image/jpeg");
        assert_eq!(mime_for("a.heic"), "image/heic");
        assert_eq!(mime_for("notes.txt"), "");
        let file = Candidate::from_file(Path::new("/tmp/x/shot.webp"), vec![1]);
        assert_eq!(
            (file.name.as_str(), file.mime_type.as_str()),
            ("shot.webp", "image/webp")
        );
    }

    #[test]
    fn admit_applies_the_limits_with_the_web_wording() {
        let (added, error) = admit(&[], vec![image("notes.txt", 3)]);
        assert!(added.is_empty());
        assert_eq!(error, Some(Some("Only images can be attached.".into())));
        assert_eq!(admit(&[], Vec::new()), (Vec::new(), None));

        let (added, error) = admit(
            &[],
            vec![image("a.png", 10), image("b.heic", 10), image("c.gif", 10)],
        );
        assert_eq!(added.len(), 2);
        assert_eq!(
            error,
            Some(Some(
                "b.heic: use a PNG, JPEG, GIF, WebP, or AVIF image.".into()
            ))
        );

        let (_, error) = admit(&[], vec![image("big.png", MAX_ATTACHMENT_BYTES + 1)]);
        assert_eq!(error, Some(Some("big.png is larger than 6.0 MB.".into())));

        let (fine, error) = admit(&[], vec![image("a.png", 1)]);
        assert_eq!(error, Some(None));
        let full: Vec<Attachment> = (0..MAX_ATTACHMENTS).map(|_| fine[0].clone()).collect();
        let (added, error) = admit(&full, vec![image("x.png", 1)]);
        assert!(added.is_empty());
        assert_eq!(error, Some(Some("You can attach up to 6 images.".into())));

        let heavy = Attachment {
            bytes: vec![0; MAX_ATTACHMENT_TOTAL_BYTES - 5],
            ..fine[0].clone()
        };
        let (added, error) = admit(&[heavy], vec![image("y.png", 10)]);
        assert!(added.is_empty());
        assert_eq!(
            error,
            Some(Some("Attachments are limited to 16.0 MB in total.".into()))
        );
    }

    #[test]
    fn the_payload_is_name_type_and_bare_base64() {
        let item = Attachment {
            name: "a.png".into(),
            mime_type: "image/png".into(),
            bytes: b"foo".to_vec(),
        };
        assert_eq!(
            payload(&[item]),
            json!([{ "name": "a.png", "mimeType": "image/png", "data": "Zm9v" }])
        );
    }
}
