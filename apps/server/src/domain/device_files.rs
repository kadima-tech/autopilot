use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::domain::git_http::same_token;
use crate::domain::ids::random_uuid;

const KEPT: Duration = Duration::from_secs(60 * 60);
const FOLDER: &str = "device-files";
const ROUTE: &str = "/api/agent/tools/device-files";

/// Files on their way between a run and a phone that is connected to another computer. Each has its own token.
#[derive(Default)]
pub struct DeviceFiles(Mutex<HashMap<String, (String, Instant)>>);

impl DeviceFiles {
    pub fn open(&self) -> (String, String) {
        let (id, token) = (random_uuid(), random_uuid());
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(id.clone(), (token.clone(), Instant::now()));
        (id, token)
    }

    pub fn token(&self, id: &str) -> Option<String> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(id).map(|(token, _)| token.clone())
    }

    /// Where the file is, for whoever has its token.
    pub fn path(&self, data_dir: &Path, id: &str, token: &str) -> Option<PathBuf> {
        self.token(id).filter(|known| same_token(known, token)).map(|_| data_dir.join(FOLDER).join(id))
    }

    pub fn url(id: &str) -> String {
        format!("{ROUTE}/{id}")
    }

    pub async fn drop_old(&self, data_dir: &Path) {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).retain(|_, (_, opened)| opened.elapsed() < KEPT);
        let Ok(mut entries) = tokio::fs::read_dir(data_dir.join(FOLDER)).await else { return };
        while let Ok(Some(entry)) = entries.next_entry().await {
            if entry.file_name().to_str().is_none_or(|id| self.token(id).is_none()) {
                let _ = tokio::fs::remove_file(entry.path()).await;
            }
        }
    }
}
