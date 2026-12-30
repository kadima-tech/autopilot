use std::path::Path;
use std::time::Duration;

use sha2::{Digest as _, Sha256};
use tokio::io::AsyncWriteExt as _;

/// Fetches a file, and keeps it only when it is the one with this SHA-256 digest.
pub async fn fetch(request: reqwest::RequestBuilder, digest: &str, to: &Path, limit: Duration) -> Result<(), String> {
    let folder = to.parent().ok_or("it has no folder to go in")?;
    tokio::fs::create_dir_all(folder).await.map_err(|err| err.to_string())?;
    let (partial, whole) = tempfile::NamedTempFile::new_in(folder).map_err(|err| err.to_string())?.into_parts();
    let getting = async {
        let mut answer = request.send().await.and_then(|answer| answer.error_for_status()).map_err(|err| err.to_string())?;
        let (mut file, mut read) = (tokio::fs::File::from_std(partial), Sha256::new());
        while let Some(piece) = answer.chunk().await.map_err(|err| err.to_string())? {
            read.update(&piece);
            file.write_all(&piece).await.map_err(|err| err.to_string())?;
        }
        file.flush().await.map_err(|err| err.to_string())?;
        Ok::<_, String>(hex(&read.finalize()))
    };
    let found = tokio::time::timeout(limit, getting).await.map_err(|_| format!("it took longer than {} seconds", limit.as_secs()))??;
    if found != digest {
        return Err("the download is not the one this worker expects".into());
    }
    whole.persist(to).map_err(|err| err.to_string())
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
