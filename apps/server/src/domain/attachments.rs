//! Attached images: validating and storing one a run publishes, and reading
//! one back. Port of `prepareAttachments`, `insertAttachments` and
//! `readAttachment` in `apps/api/src/domain/attachments.ts`. The bytes live
//! in a content-addressed store under `DATA_DIR/attachments`. The TypeScript
//! API keeps its copies for the commands that attach images there (tasks,
//! messages, a reviewer's capture) and the backfill of legacy base64 rows.

use std::path::{Path, PathBuf};

use autopilot_contracts::attachments::MAX_ATTACHMENT_BYTES;
use autopilot_contracts::js;
use base64::Engine;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Row};

use crate::domain::ids::{new_id, random_uuid};

/// One validated image: its metadata and decoded bytes.
pub struct PreparedAttachment {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub size: usize,
    pub bytes: Vec<u8>,
}

fn is_image_mime(mime_type: &str) -> bool {
    mime_type
        .strip_prefix("image/")
        .is_some_and(|kind| ["png", "jpg", "jpeg", "gif", "webp", "avif"].contains(&kind.to_ascii_lowercase().as_str()))
}

fn is_base64(data: &str) -> bool {
    let letters = data.trim_end_matches('=');
    data.len() - letters.len() <= 2 && !letters.is_empty() && letters.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/')
}

/// Validate one image as `prepareAttachments` does the one at `index`: a
/// supported type, base64 (a data URL is accepted) and within the size limit.
pub fn prepare_attachment(name: &str, mime_type: &str, data: &str, index: usize) -> Result<PreparedAttachment, String> {
    let name = Some(js::truncate(js::trim(name), 200)).filter(|name| !name.is_empty()).unwrap_or_else(|| format!("image-{}", index + 1));
    let mime_type = js::trim(mime_type).to_lowercase();
    if !is_image_mime(&mime_type) {
        return Err(format!("\"{name}\" is not a supported image type (use PNG, JPEG, GIF, WebP, or AVIF)"));
    }
    let data = match data.strip_prefix("data:") {
        Some(rest) => rest.split_once(',').map(|(_, payload)| payload).unwrap_or(""),
        None => data,
    };
    let data: String = data.chars().filter(|&ch| !js::is_whitespace(ch)).collect();
    if !is_base64(&data) {
        return Err(format!("\"{name}\" is not valid image data"));
    }
    let padding = if data.ends_with("==") { 2 } else { usize::from(data.ends_with('=')) };
    let size = (data.len() * 3 / 4).saturating_sub(padding);
    if size == 0 {
        return Err(format!("\"{name}\" is empty"));
    }
    if size > MAX_ATTACHMENT_BYTES {
        return Err(format!("\"{name}\" is larger than {} MB", MAX_ATTACHMENT_BYTES / (1024 * 1024)));
    }
    Ok(PreparedAttachment { id: new_id("att"), name, mime_type, size, bytes: decode_base64_leniently(&data) })
}

/// The content digest a blob is stored under.
pub fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Where the app reads an attachment.
pub fn attachment_url(id: &str) -> String {
    format!("/api/attachments/{}", crate::auth::encode_uri_component(id))
}

/// Write the bytes to the store (once per content) and the row linking them
/// to the run. Not linked to the task: a retry's lease reads the task's
/// attachments as input, and an output image must not come back as one.
pub async fn insert_attachment(tx: &mut PgConnection, data_dir: &Path, attachment: &PreparedAttachment, workstream_id: &str, run_id: &str) -> anyhow::Result<()> {
    let sha256 = digest(&attachment.bytes);
    let target = blob_path(data_dir, &sha256);
    if tokio::fs::metadata(&target).await.is_err() {
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let temporary = target.with_file_name(format!("{sha256}.{}.tmp", random_uuid()));
        tokio::fs::write(&temporary, &attachment.bytes).await?;
        tokio::fs::rename(&temporary, &target).await?;
    }
    sqlx::query(
        "insert into attachments (id, workstream_id, task_id, run_id, name, mime_type, size, storage, sha256)
         values ($1,$2,null,$3,$4,$5,$6,'file',$7)",
    )
    .bind(&attachment.id)
    .bind(workstream_id)
    .bind(run_id)
    .bind(&attachment.name)
    .bind(&attachment.mime_type)
    .bind(attachment.bytes.len() as i32)
    .bind(&sha256)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

pub struct StoredAttachment {
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

/// Where a blob lives: a two-character fan-out keeps directories small.
pub fn blob_path(data_dir: &Path, sha256: &str) -> PathBuf {
    data_dir.join("attachments").join(sha256.chars().take(2).collect::<String>()).join(sha256)
}

/// `Buffer.from(text, "base64")`: URL-safe letters are accepted, anything
/// outside the alphabet is skipped and decoding stops at padding.
fn decode_base64_leniently(text: &str) -> Vec<u8> {
    let mut letters: String = text
        .chars()
        .take_while(|&c| c != '=')
        .filter_map(|c| match c {
            '-' => Some('+'),
            '_' => Some('/'),
            c if c.is_ascii_alphanumeric() || c == '+' || c == '/' => Some(c),
            _ => None,
        })
        .collect();
    if letters.len() % 4 == 1 {
        letters.pop();
    }
    let engine = base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    );
    engine.decode(letters).unwrap_or_default()
}

/// One attachment's bytes, or `None` when the row or its bytes are gone.
/// Rows from before the store still carry base64 in `data`.
pub async fn read_attachment(db: &PgPool, data_dir: &Path, id: &str) -> sqlx::Result<Option<StoredAttachment>> {
    let Some(row) = sqlx::query("select mime_type, storage, sha256, data from attachments where id = $1").bind(id).fetch_optional(db).await? else {
        return Ok(None);
    };
    let mime_type: String = row.try_get("mime_type")?;
    let sha256 = row.try_get::<Option<String>, _>("sha256")?.filter(|sha| !sha.is_empty());
    if let (Some("file"), Some(sha256)) = (row.try_get::<Option<String>, _>("storage")?.as_deref(), sha256) {
        return Ok(tokio::fs::read(blob_path(data_dir, &sha256)).await.ok().map(|bytes| StoredAttachment { mime_type, bytes }));
    }
    let bytes = decode_base64_leniently(&row.try_get::<Option<String>, _>("data")?.unwrap_or_default());
    Ok((!bytes.is_empty()).then_some(StoredAttachment { mime_type, bytes }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_is_read_as_node_reads_it() {
        assert_eq!(decode_base64_leniently("aGVsbG8="), b"hello");
        assert_eq!(decode_base64_leniently("aGVs\nbG8"), b"hello");
        assert_eq!(decode_base64_leniently("-_8"), vec![0xfb, 0xff]);
        assert_eq!(decode_base64_leniently("aGVsbG8=aGVsbG8="), b"hello");
        assert!(decode_base64_leniently("").is_empty());
        assert!(decode_base64_leniently("a").is_empty());
    }
}
