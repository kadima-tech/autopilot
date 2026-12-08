//! The TypeScript this server still runs: the built-in plugin host and each
//! installed plugin's process (`plugin_host`), from the checkout.

use tokio::process::Command;

use crate::config::Config;

/// `node --import <tsx loader> <checkout>/<file>`. tsx's CLI would add a
/// second Node process (about 50 MB) to a memory-capped container.
pub fn typescript_command(config: &Config, file: &str) -> Option<Command> {
    let loader = url::Url::from_file_path(config.repo_root.join("node_modules/tsx/dist/loader.mjs")).ok()?;
    let mut command = Command::new(&config.node);
    command.arg("--import").arg(loader.as_str()).arg(config.repo_root.join(file));
    Some(command)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::auth::AuthConfig;

    #[test]
    fn typescript_runs_in_one_node_process() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
        let config = Config {
            data_dir: PathBuf::from("/tmp/unused"),
            port: 0,
            host: "127.0.0.1".into(),
            database_url: None,
            auth: AuthConfig::default(),
            public_url: "http://127.0.0.1:0".into(),
            repo_root: root.clone(),
            node: PathBuf::from("node"),
            plugin_runner: PathBuf::from("autopilot-plugin-runner"),
        };
        let command = typescript_command(&config, "plugins/host.ts").unwrap();
        let args: Vec<String> = command.as_std().get_args().map(|arg| arg.to_string_lossy().into_owned()).collect();
        let loader = root.join("node_modules/tsx/dist/loader.mjs");
        assert_eq!(
            args,
            ["--import".to_string(), url::Url::from_file_path(&loader).unwrap().to_string(), root.join("plugins/host.ts").display().to_string()]
        );
        if root.join("node_modules/tsx").exists() {
            assert!(loader.is_file(), "tsx no longer ships {}", loader.display());
        }
    }
}
