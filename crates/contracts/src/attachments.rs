//! Ids and image references (`attachments.ts`).

use serde_json::Value;

use crate::contract;

/// Images are attached when a task is created or a steering message is sent.
pub const MAX_ATTACHMENTS: usize = 6;
pub const MAX_ATTACHMENT_BYTES: usize = 6 * 1024 * 1024;
pub const MAX_ATTACHMENT_TOTAL_BYTES: usize = 16 * 1024 * 1024;
/// A run may publish a gallery's worth of screenshots, but not an unlimited dump.
pub const MAX_RUN_IMAGES: usize = 12;

/// A stored image, referenced by id from the event log.
#[contract]
pub struct AttachmentRef {
    #[contract(id)]
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub size: f64,
}

/// An attachment plus the base64 payload, sent to the worker with a lease.
#[contract]
pub struct AttachmentData {
    #[contract(flatten)]
    pub attachment: AttachmentRef,
    pub data: String,
}

/// An image produced by an agent run rather than supplied by the user. The
/// caption is what makes a screenshot readable on a completed task.
#[contract]
pub struct ImageOutput {
    #[contract(flatten)]
    pub attachment: AttachmentRef,
    #[contract(default)]
    pub caption: String,
}

/// Read one image reference from an untrusted event payload.
pub fn parse_image_output(value: &Value) -> Option<ImageOutput> {
    crate::parse_opt(value)
}

/// Read a gallery of image references from an untrusted event payload.
///
/// Malformed entries are dropped rather than failing the whole run, and a
/// duplicate id never paints the same image twice.
pub fn parse_image_outputs(value: &Value) -> Vec<ImageOutput> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let mut seen = std::collections::HashSet::new();
    let mut images = Vec::new();
    for item in items {
        let Some(image) = parse_image_output(item) else {
            continue;
        };
        if seen.insert(image.attachment.id.clone()) {
            images.push(image);
        }
    }
    images
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn image_outputs_drop_malformed_and_duplicate_entries() {
        let images = parse_image_outputs(&json!([
            { "id": "a", "name": "one.png", "mimeType": "image/png", "size": 10 },
            { "id": "a", "name": "dup.png", "mimeType": "image/png", "size": 10 },
            { "id": "", "name": "bad.png", "mimeType": "image/png", "size": 1 },
            { "id": "b", "name": "two.png", "mimeType": "image/png", "size": 2, "caption": "after" },
        ]));
        assert_eq!(images.len(), 2);
        assert_eq!(images[0].caption, "");
        assert_eq!(images[1].caption, "after");
        assert_eq!(
            serde_json::to_value(&images[1]).unwrap(),
            json!({ "id": "b", "name": "two.png", "mimeType": "image/png", "size": 2, "caption": "after" })
        );
    }
}
