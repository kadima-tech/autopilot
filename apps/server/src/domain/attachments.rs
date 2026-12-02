//! Reading an attached image. Port of `readAttachment` in
//! `apps/api/src/domain/attachments.ts`. The bytes live in a content-addressed
//! store under `DATA_DIR/attachments`; storing them, linking them to a run and
//! the backfill of legacy base64 rows stay in TypeScript with the commands
//! that attach images.

use std::path::{Path, PathBuf};

use base64::Engine;
use sqlx::{PgPool, Row};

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
