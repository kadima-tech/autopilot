use std::path::{Path, PathBuf};

use autopilot_worker_kit::env::{raw_var, var, INSIDE_RUN_ENV};
use autopilot_worker_kit::paths::home_dir;

pub struct Config {
    pub control_url: String,
    pub runtime_id: String,
    pub token: String,
    pub name: Option<String>,
    pub max_concurrent: i64,
    pub data_dir: PathBuf,
    pub force_git: bool,
    /// Set in a device that a host made: lets it enrol once.
    pub ticket: Option<String>,
}

pub const HEARTBEAT_MS: u64 = 5000;
pub const HARNESS_RESCAN_MS: u64 = 45_000;

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let control_url = raw_var("CONTROL_URL").unwrap_or_else(|| "ws://127.0.0.1:3001/api/worker".into());
        let runtime_id = raw_var("RUNTIME_ID").unwrap_or_else(|| "rt_local".into());
        let token = match raw_var("RUNTIME_TOKEN_FILE") {
            Some(file) => std::fs::read_to_string(&file).map_err(|err| anyhow::anyhow!("could not read RUNTIME_TOKEN_FILE {file}: {err}"))?.trim().to_owned(),
            None => raw_var("RUNTIME_TOKEN").unwrap_or_else(|| "dev-local-token".into()),
        };
        let max_concurrent = raw_var("AUTOPILOT_MAX_CONCURRENT_RUNS").and_then(|v| v.trim().parse::<f64>().ok()).map(|v| v.floor() as i64).unwrap_or(0);
        let data_dir = data_dir(
            var("AUTOPILOT_WORKER_DATA_DIR"),
            var("DATA_DIR"),
            var(INSIDE_RUN_ENV).is_some(),
            &runtime_id,
            &home_dir(),
        )?;
        let data_dir = if data_dir.is_absolute() { data_dir } else { std::env::current_dir()?.join(data_dir) };
        Ok(Self {
            control_url,
            runtime_id,
            token,
            name: var("RUNTIME_NAME"),
            max_concurrent: max_concurrent.max(0),
            data_dir,
            force_git: var("AUTOPILOT_WORKER_TRANSPORT").as_deref() == Some("git"),
            ticket: None,
        })
    }

    /// The worker inside a device that a host made: one run at a time, a token it chose itself, and nothing shared.
    pub fn of_device() -> anyhow::Result<Self> {
        let config = Self::from_env()?;
        let token = device_token(&config.data_dir)?;
        Ok(Self { token, max_concurrent: 1, force_git: true, ticket: raw_var(crate::devices::TICKET_ENV), ..config })
    }
}

fn device_token(data_dir: &Path) -> anyhow::Result<String> {
    let file = data_dir.join("device-token");
    if let Some(token) = std::fs::read_to_string(&file).ok().filter(|token| !token.is_empty()) {
        return Ok(token);
    }
    let token = autopilot_contracts::harness_credentials::create_vault_key().map_err(anyhow::Error::msg)?;
    autopilot_worker_kit::private_file::write(&file, token.as_bytes())?;
    Ok(token)
}

fn data_dir(worker_dir: Option<String>, data_dir: Option<String>, inside_run: bool, runtime_id: &str, home: &Path) -> anyhow::Result<PathBuf> {
    if let Some(dir) = worker_dir {
        return Ok(PathBuf::from(dir));
    }
    if let Some(dir) = data_dir {
        return Ok(PathBuf::from(dir).join("runtimes").join(runtime_id));
    }
    if inside_run {
        anyhow::bail!(
            "this worker was started inside an Autopilot run, so it will not use this computer's own runtime directory ({}). \
             Give it its own DATA_DIR (or AUTOPILOT_WORKER_DATA_DIR) and RUNTIME_ID.",
            home.join(".autopilot").join("runtimes").join(runtime_id).display()
        );
    }
    Ok(home.join(".autopilot").join("runtimes").join(runtime_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_data_directory_comes_from_the_environment_in_order() {
        let home = Path::new("/home/me");
        let explicit = data_dir(Some("/w".into()), Some("/d".into()), true, "rt_x", home).unwrap();
        assert_eq!(explicit, PathBuf::from("/w"));
        let shared = data_dir(None, Some("/d".into()), true, "rt_x", home).unwrap();
        assert_eq!(shared, PathBuf::from("/d/runtimes/rt_x"));
        let own = data_dir(None, None, false, "rt_local", home).unwrap();
        assert_eq!(own, PathBuf::from("/home/me/.autopilot/runtimes/rt_local"));
    }

    #[test]
    fn a_device_keeps_the_token_it_chose() {
        let dir = tempfile::tempdir().unwrap();
        let token = device_token(dir.path()).unwrap();
        assert!(token.len() >= 32);
        assert_eq!(device_token(dir.path()).unwrap(), token);
    }

    #[test]
    fn a_worker_started_inside_a_run_does_not_take_this_computers_runtime_directory() {
        let refused = data_dir(None, None, true, "rt_local", Path::new("/home/me")).unwrap_err();
        assert!(refused.to_string().contains("inside an Autopilot run"), "{refused}");
    }
}
