//! Attached images: validating and storing the ones a task starts with or a
//! run publishes, reading one back, and the ones a lease hands its worker.
//! Port of `prepareAttachments`, `insertAttachments`, `readAttachment`,
//! `attachmentMetadata`, `runInputAttachmentIds` and `attachmentPayloads` in
//! `apps/plugin-host/src/domain/attachments.ts`, and `withTicketImages` from
//! `ticket-images.ts`. The bytes live in a content-addressed store under
//! `DATA_DIR/attachments`. The TypeScript API keeps its copies for the
//! commands that attach images there (messages, a reviewer's capture, its
//! in-process run starts) and the backfill of legacy base64 rows.

use std::path::{Path, PathBuf};

use autopilot_contracts::attachments::{MAX_ATTACHMENTS, MAX_ATTACHMENT_BYTES, MAX_ATTACHMENT_TOTAL_BYTES};
use autopilot_contracts::js;
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Row};

use crate::domain::ids::{new_id, random_uuid};

/// One validated image: its metadata, its base64 as given and its decoded bytes.
pub struct PreparedAttachment {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub size: usize,
    pub data: String,
    pub bytes: Vec<u8>,
}

/// An image as a client or a tracker hands it over: a name, a type and base64.
#[derive(Clone)]
pub struct ImageInput {
    pub name: String,
    pub mime_type: String,
    pub data: String,
}

impl PreparedAttachment {
    /// `AttachmentRef`: what the event log may carry.
    pub fn reference(&self) -> Value {
        json!({ "id": self.id, "name": self.name, "mimeType": self.mime_type, "size": self.size })
    }

    fn input(&self) -> ImageInput {
        ImageInput { name: self.name.clone(), mime_type: self.mime_type.clone(), data: self.data.clone() }
    }
}

/// `prepareAttachments`: every image valid, at most `MAX_ATTACHMENTS` and `MAX_ATTACHMENT_TOTAL_BYTES` in all.
pub fn prepare_attachments(inputs: &[ImageInput]) -> Result<Vec<PreparedAttachment>, String> {
    if inputs.len() > MAX_ATTACHMENTS {
        return Err(format!("At most {MAX_ATTACHMENTS} images can be attached"));
    }
    let mut total = 0;
    let mut prepared = Vec::with_capacity(inputs.len());
    for (index, input) in inputs.iter().enumerate() {
        let attachment = prepare_attachment(&input.name, &input.mime_type, &input.data, index)?;
        total += attachment.size;
        if total > MAX_ATTACHMENT_TOTAL_BYTES {
            return Err(format!("Attachments are limited to {} MB in total", MAX_ATTACHMENT_TOTAL_BYTES / (1024 * 1024)));
        }
        prepared.push(attachment);
    }
    Ok(prepared)
}

fn base64_size(data: &str) -> usize {
    let padding = if data.ends_with("==") { 2 } else { usize::from(data.ends_with('=')) };
    (data.len() * 3 / 4).saturating_sub(padding)
}

/// `withTicketImages`: a ticket's images after the user's own, within the
/// count and total size, skipping one already attached under its name.
pub fn with_ticket_images(attachments: &[PreparedAttachment], images: &[ImageInput]) -> Vec<ImageInput> {
    let mut merged: Vec<ImageInput> = attachments.iter().map(PreparedAttachment::input).collect();
    let key = |image: &ImageInput| format!("{}\n{}", image.name, image.data);
    let mut present: std::collections::HashSet<String> = merged.iter().map(key).collect();
    let mut total: usize = merged.iter().map(|image| base64_size(&image.data)).sum();
    for image in images {
        if merged.len() >= MAX_ATTACHMENTS {
            break;
        }
        if present.contains(&key(image)) {
            continue;
        }
        let size = base64_size(&image.data);
        if total + size > MAX_ATTACHMENT_TOTAL_BYTES {
            continue;
        }
        total += size;
        present.insert(key(image));
        merged.push(image.clone());
    }
    merged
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
    let size = base64_size(&data);
    if size == 0 {
        return Err(format!("\"{name}\" is empty"));
    }
    if size > MAX_ATTACHMENT_BYTES {
        return Err(format!("\"{name}\" is larger than {} MB", MAX_ATTACHMENT_BYTES / (1024 * 1024)));
    }
    let bytes = decode_base64_leniently(&data);
    Ok(PreparedAttachment { id: new_id("att"), name, mime_type, size, data, bytes })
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
/// to the run. An image a run publishes has no `task_id`: a retry's lease
/// reads the task's attachments as input, and an output must not come back as one.
pub async fn insert_attachment(
    tx: &mut PgConnection,
    data_dir: &Path,
    attachment: &PreparedAttachment,
    workstream_id: &str,
    task_id: Option<&str>,
    run_id: Option<&str>,
) -> anyhow::Result<()> {
    insert_scoped(tx, data_dir, attachment, Some(workstream_id), task_id, run_id).await
}

/// An image sent with a chat message that has no workstream: the event log's
/// `user.message` names it, and the turn's lease reads it from there.
pub async fn insert_chat_attachment(tx: &mut PgConnection, data_dir: &Path, attachment: &PreparedAttachment) -> anyhow::Result<()> {
    insert_scoped(tx, data_dir, attachment, None, None, None).await
}

async fn insert_scoped(
    tx: &mut PgConnection,
    data_dir: &Path,
    attachment: &PreparedAttachment,
    workstream_id: Option<&str>,
    task_id: Option<&str>,
    run_id: Option<&str>,
) -> anyhow::Result<()> {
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
         values ($1,$2,$3,$4,$5,$6,$7,'file',$8)",
    )
    .bind(&attachment.id)
    .bind(workstream_id)
    .bind(task_id)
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
    pub name: String,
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
    let Some(row) = sqlx::query("select name, mime_type, storage, sha256, data from attachments where id = $1").bind(id).fetch_optional(db).await? else {
        return Ok(None);
    };
    let name: String = row.try_get("name")?;
    let mime_type: String = row.try_get("mime_type")?;
    let sha256 = row.try_get::<Option<String>, _>("sha256")?.filter(|sha| !sha.is_empty());
    if let (Some("file"), Some(sha256)) = (row.try_get::<Option<String>, _>("storage")?.as_deref(), sha256) {
        return Ok(tokio::fs::read(blob_path(data_dir, &sha256)).await.ok().map(|bytes| StoredAttachment { name, mime_type, bytes }));
    }
    let bytes = decode_base64_leniently(&row.try_get::<Option<String>, _>("data")?.unwrap_or_default());
    Ok((!bytes.is_empty()).then_some(StoredAttachment { name, mime_type, bytes }))
}

/// `attachmentMetadata`: the stored metadata for ids, including bytes that can no longer be read.
pub async fn attachment_metadata(db: &PgPool, ids: &[String]) -> sqlx::Result<Vec<Value>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query("select id, name, mime_type, size from attachments where id = any($1)").bind(ids).fetch_all(db).await?;
    rows.iter()
        .map(|row| {
            Ok(json!({
                "id": row.try_get::<String, _>("id")?,
                "name": row.try_get::<String, _>("name")?,
                "mimeType": row.try_get::<String, _>("mime_type")?,
                "size": row.try_get::<Option<i32>, _>("size")?.unwrap_or(0),
            }))
        })
        .collect()
}

/// `runInputAttachmentIds`: the images a run works from, the workstream's
/// earlier tasks' first (oldest first, within `MAX_ATTACHMENT_TOTAL_BYTES`),
/// then its own task's.
pub async fn run_input_attachment_ids(db: &PgPool, task_id: &str) -> sqlx::Result<Vec<String>> {
    let rows = sqlx::query(
        "select a.id, a.task_id, a.size
           from attachments a
           join tasks t on t.id = a.task_id
           join tasks current on current.id = $1
          where t.workstream_id = current.workstream_id
            and (t.id = current.id or t.created_at < current.created_at)
          order by t.created_at asc, a.created_at asc",
    )
    .bind(task_id)
    .fetch_all(db)
    .await?;
    let mut own = Vec::new();
    let mut earlier = Vec::new();
    let mut total: i64 = 0;
    for row in &rows {
        let id: String = row.try_get("id")?;
        if row.try_get::<Option<String>, _>("task_id")?.as_deref() == Some(task_id) {
            own.push(id);
            continue;
        }
        let size = i64::from(row.try_get::<Option<i32>, _>("size")?.unwrap_or(0));
        if total + size > MAX_ATTACHMENT_TOTAL_BYTES as i64 {
            continue;
        }
        total += size;
        earlier.push(id);
    }
    earlier.extend(own);
    Ok(earlier)
}

fn attachment_ref(value: &Value) -> Option<Value> {
    use autopilot_contracts::schema::Contract;
    autopilot_contracts::attachments::AttachmentRef::schema().parse(value).ok()
}

/// `attachmentRefsForTurn`: the images a turn's user message recorded.
pub async fn attachment_refs_for_turn(db: &PgPool, surface: &str, chat_id: &str, turn_id: &str) -> sqlx::Result<Vec<Value>> {
    let attachments: Option<Option<Value>> = sqlx::query_scalar(
        "select payload->'attachments' from events
          where chat_surface = $1 and chat_id = $2 and turn_id = $3 and type = 'user.message'
          order by seq desc limit 1",
    )
    .bind(surface)
    .bind(chat_id)
    .bind(turn_id)
    .fetch_optional(db)
    .await?;
    Ok(match attachments.flatten() {
        Some(Value::Array(items)) => items.iter().filter_map(attachment_ref).collect(),
        _ => Vec::new(),
    })
}

/// `attachmentRefsBeforeTurn`: the images sent in a chat's other turns, oldest first, each once.
pub async fn attachment_refs_before_turn(db: &PgPool, surface: &str, chat_id: &str, turn_id: &str) -> sqlx::Result<Vec<Value>> {
    let rows: Vec<Option<Value>> = sqlx::query_scalar(
        "select payload->'attachments' from events
          where chat_surface = $1 and chat_id = $2 and turn_id <> $3 and type = 'user.message'
          order by seq asc",
    )
    .bind(surface)
    .bind(chat_id)
    .bind(turn_id)
    .fetch_all(db)
    .await?;
    let mut seen = std::collections::HashSet::new();
    Ok(rows
        .into_iter()
        .flatten()
        .filter_map(|value| match value {
            Value::Array(items) => Some(items),
            _ => None,
        })
        .flatten()
        .filter_map(|value| attachment_ref(&value))
        .filter(|reference| seen.insert(reference["id"].as_str().unwrap_or_default().to_string()))
        .collect())
}

/// The images a chat turn's user message recorded, as base64 for its lease (`attachmentPayloadsForTurn`).
pub async fn attachment_payloads_for_turn(db: &PgPool, data_dir: &Path, surface: &str, chat_id: &str, turn_id: &str) -> sqlx::Result<Vec<Value>> {
    let ids: Vec<String> = attachment_refs_for_turn(db, surface, chat_id, turn_id)
        .await?
        .iter()
        .filter_map(|reference| reference["id"].as_str().map(str::to_string))
        .collect();
    attachment_payloads(db, data_dir, &ids).await
}

/// `attachmentPayloads`: what a lease hands its worker, as base64; an unreadable one is left out.
pub async fn attachment_payloads(db: &PgPool, data_dir: &Path, ids: &[String]) -> sqlx::Result<Vec<Value>> {
    let mut payloads = Vec::new();
    for id in ids {
        let Some(stored) = read_attachment(db, data_dir, id).await? else { continue };
        payloads.push(json!({
            "id": id,
            "name": stored.name,
            "mimeType": stored.mime_type,
            "size": stored.bytes.len(),
            "data": base64::engine::general_purpose::STANDARD.encode(&stored.bytes),
        }));
    }
    Ok(payloads)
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
