//! Which files in a checkout look like local configuration worth keeping in
//! the project vault: the rules, and the scan that applies them to the files
//! git does not track. This is the one place those rules live.

use super::checkout::{run_git, CheckoutError};
use autopilot_contracts::project_vault::{
    project_vault_path_error, PROJECT_VAULT_MAX_FILES, PROJECT_VAULT_MAX_FILE_BYTES,
    PROJECT_VAULT_MAX_TOTAL_BYTES,
};
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

const SCAN_TIMEOUT: Duration = Duration::from_secs(30);

/// Why a file looks like local configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Dotenv,
    LocalOverride,
    RegistryCredentials,
    Key,
    Credentials,
    Secrets,
    TerraformVariables,
}

impl Kind {
    /// The reason shown beside the file.
    pub fn reason(self) -> &'static str {
        match self {
            Kind::Dotenv => "environment file",
            Kind::LocalOverride => "local override",
            Kind::RegistryCredentials => "registry or network credentials",
            Kind::Key => "key or certificate",
            Kind::Credentials => "credentials file",
            Kind::Secrets => "secrets file",
            Kind::TerraformVariables => "Terraform variables",
        }
    }

    /// Environment files are what a run most often cannot start without.
    pub fn ticked_by_default(self) -> bool {
        self == Kind::Dotenv
    }

    /// Key and certificate containers are stored even when they are binary.
    fn may_be_binary(self) -> bool {
        self == Kind::Key
    }
}

/// Directories whose contents are dependencies, build output or caches.
const SKIPPED_DIRECTORIES: &[&str] = &[
    "node_modules",
    "target",
    "dist",
    "build",
    ".git",
    ".next",
    "vendor",
    ".venv",
    "venv",
    "virtualenv",
    ".virtualenv",
    ".tox",
    "__pycache__",
    ".cache",
    ".pnpm-store",
    ".yarn",
    ".gradle",
    ".turbo",
    ".parcel-cache",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".terraform",
    ".autopilot",
];

/// Committed stand-ins for an environment file, never the real values.
const TEMPLATE_SUFFIXES: &[&str] = &["example", "sample", "template"];

/// Whether a path is under a dependency, build-output or cache directory.
pub fn skipped(path: &str) -> bool {
    let mut segments: Vec<&str> = path.split('/').collect();
    segments.pop();
    segments
        .iter()
        .any(|segment| SKIPPED_DIRECTORIES.contains(segment))
}

/// The rule a relative path matches, by its file name.
pub fn classify(path: &str) -> Option<Kind> {
    if skipped(path) {
        return None;
    }
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    let parts: Vec<&str> = name.split('.').collect();
    let extension = parts.last().copied().unwrap_or_default();
    if name == ".env" || name.starts_with(".env.") {
        let template = parts.iter().any(|part| TEMPLATE_SUFFIXES.contains(part));
        return (!template).then_some(Kind::Dotenv);
    }
    if name == ".npmrc" || name == ".netrc" {
        return Some(Kind::RegistryCredentials);
    }
    if parts.len() > 1 && ["pem", "key", "p12"].contains(&extension) {
        return Some(Kind::Key);
    }
    if extension == "json"
        && (name.starts_with("credentials") || name.starts_with("service-account"))
    {
        return Some(Kind::Credentials);
    }
    if name.starts_with("secrets.") && name.len() > "secrets.".len() {
        return Some(Kind::Secrets);
    }
    if name == "terraform.tfvars" || name.ends_with(".auto.tfvars") {
        return Some(Kind::TerraformVariables);
    }
    // `*.local` and `*.local.*`: a file name with a `local` part after the first.
    if parts.len() > 1 && parts[1..].contains(&"local") && !parts[0].is_empty() {
        return Some(Kind::LocalOverride);
    }
    None
}

/// One file offered for the vault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Relative to the checkout, `/`-separated.
    pub path: String,
    pub size: u64,
    pub kind: Kind,
}

/// What a scan found, and what it left out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scan {
    pub candidates: Vec<Candidate>,
    /// More files matched than the vault takes for one repository.
    pub truncated: bool,
    /// Matching files left out for being over the per-file limit.
    pub too_large: Vec<String>,
}

impl Scan {
    /// What the list leaves out, for the line under it; `None` when nothing.
    pub fn omitted_note(&self) -> Option<String> {
        let mut parts = Vec::new();
        if self.truncated {
            parts.push(format!(
                "Only the first {PROJECT_VAULT_MAX_FILES} files (or {} MB) are listed.",
                PROJECT_VAULT_MAX_TOTAL_BYTES / (1024 * 1024)
            ));
        }
        if !self.too_large.is_empty() {
            parts.push(format!(
                "Left out for being over {} KB: {}.",
                PROJECT_VAULT_MAX_FILE_BYTES / 1024,
                self.too_large.join(", ")
            ));
        }
        (!parts.is_empty()).then(|| parts.join(" "))
    }
}

fn looks_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(8192)].contains(&0)
}

/// `1.2 KB`, for the list.
pub fn size_label(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else {
        format!("{:.1} KB", bytes as f64 / 1024.)
    }
}

/// The files in `root` that git does not track (untracked or ignored) and
/// that match a rule, sorted by path. Blocks on git and the disk.
pub fn scan(root: &Path) -> Result<Scan, CheckoutError> {
    let mut paths = BTreeSet::new();
    for ignored in [false, true] {
        let mut args = vec!["ls-files", "--others", "--exclude-standard", "-z"];
        if ignored {
            args.push("--ignored");
        }
        let listed = run_git(root, &args, &[], SCAN_TIMEOUT)?;
        if !listed.success {
            return Err(CheckoutError::NotARepository(root.to_path_buf()));
        }
        for raw in listed.stdout.split(|byte| *byte == 0) {
            if let Ok(path) = std::str::from_utf8(raw) {
                if classify(path).is_some() && project_vault_path_error(path).is_none() {
                    paths.insert(path.to_owned());
                }
            }
        }
    }
    let mut scan = Scan::default();
    let mut total = 0u64;
    for path in paths {
        let Some(kind) = classify(&path) else {
            continue;
        };
        let file = root.join(&path);
        // A link could point outside the checkout; only real files are offered.
        let Ok(meta) = std::fs::symlink_metadata(&file) else {
            continue;
        };
        if !meta.is_file() || meta.len() == 0 {
            continue;
        }
        if meta.len() > PROJECT_VAULT_MAX_FILE_BYTES as u64 {
            scan.too_large.push(path);
            continue;
        }
        if !kind.may_be_binary() && std::fs::read(&file).map_or(true, |bytes| looks_binary(&bytes))
        {
            continue;
        }
        if scan.candidates.len() >= PROJECT_VAULT_MAX_FILES
            || total + meta.len() > PROJECT_VAULT_MAX_TOTAL_BYTES as u64
        {
            scan.truncated = true;
            break;
        }
        total += meta.len();
        scan.candidates.push(Candidate {
            path,
            size: meta.len(),
            kind,
        });
    }
    Ok(scan)
}

#[cfg(test)]
mod tests {
    use super::super::checkout::testing::{git, repository, TempDir};
    use super::*;

    #[test]
    fn the_rules_match_local_configuration_by_file_name() {
        let cases: &[(&str, Option<Kind>)] = &[
            (".env", Some(Kind::Dotenv)),
            (".env.local", Some(Kind::Dotenv)),
            (".env.production", Some(Kind::Dotenv)),
            ("apps/web/.env.development.local", Some(Kind::Dotenv)),
            (".ENV", Some(Kind::Dotenv)),
            (".envrc", None),
            ("env", None),
            ("settings.local", Some(Kind::LocalOverride)),
            ("config/settings.local.json", Some(Kind::LocalOverride)),
            ("appsettings.Local.json", Some(Kind::LocalOverride)),
            ("docker-compose.local.yml", Some(Kind::LocalOverride)),
            ("localhost.conf", None),
            ("local.json", None),
            (".local", None),
            (".npmrc", Some(Kind::RegistryCredentials)),
            ("packages/a/.npmrc", Some(Kind::RegistryCredentials)),
            (".netrc", Some(Kind::RegistryCredentials)),
            ("certs/dev.pem", Some(Kind::Key)),
            ("deploy.key", Some(Kind::Key)),
            ("signing.p12", Some(Kind::Key)),
            ("pem", None),
            ("credentials.json", Some(Kind::Credentials)),
            ("credentials-prod.json", Some(Kind::Credentials)),
            ("gcp/service-account-ci.json", Some(Kind::Credentials)),
            ("credentials.md", None),
            ("secrets.yaml", Some(Kind::Secrets)),
            ("secrets.", None),
            ("secrets", None),
            ("my-secrets.yaml", None),
            ("terraform.tfvars", Some(Kind::TerraformVariables)),
            ("infra/prod.auto.tfvars", Some(Kind::TerraformVariables)),
            ("variables.tf", None),
            ("README.md", None),
            ("src/main.rs", None),
        ];
        for (path, expected) in cases {
            assert_eq!(classify(path), *expected, "{path}");
        }
    }

    #[test]
    fn templates_are_not_local_configuration() {
        for path in [
            ".env.example",
            ".env.sample",
            ".env.template",
            "apps/api/.env.example",
            ".env.local.example",
            ".env.example.local",
        ] {
            assert_eq!(classify(path), None, "{path}");
        }
    }

    #[test]
    fn dependencies_build_output_and_caches_are_skipped_at_any_depth() {
        for path in [
            "node_modules/pkg/.env",
            "apps/web/node_modules/pkg/.npmrc",
            "target/debug/.env",
            "dist/.env",
            "build/secrets.json",
            ".git/credentials.json",
            ".next/cache/.env",
            "vendor/lib/server.pem",
            ".venv/lib/cert.pem",
            "venv/x.key",
            ".cache/.env",
            ".terraform/terraform.tfvars",
            ".autopilot/attachments/.env",
        ] {
            assert!(skipped(path), "{path}");
            assert_eq!(classify(path), None, "{path}");
        }
        // A file may be called what a skipped directory is.
        assert!(!skipped("build"));
    }

    #[test]
    fn only_environment_files_start_ticked() {
        assert!(Kind::Dotenv.ticked_by_default());
        for kind in [
            Kind::LocalOverride,
            Kind::RegistryCredentials,
            Kind::Key,
            Kind::Credentials,
            Kind::Secrets,
            Kind::TerraformVariables,
        ] {
            assert!(!kind.ticked_by_default(), "{kind:?}");
        }
    }

    fn write(root: &Path, path: &str, bytes: &[u8]) {
        let file = root.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, bytes).unwrap();
    }

    #[test]
    fn a_scan_offers_untracked_and_ignored_configuration_and_nothing_tracked() {
        let work = TempDir::new("scan");
        repository(work.path(), "main");
        write(work.path(), ".gitignore", b".env\nnode_modules/\n*.pem\n");
        write(
            work.path(),
            "config/settings.local.json",
            b"{\"tracked\":true}",
        );
        git(
            work.path(),
            &["add", ".gitignore", "config/settings.local.json"],
        );
        git(work.path(), &["commit", "--quiet", "-m", "config"]);

        write(work.path(), ".env", b"API_KEY=abcdefgh\n");
        write(work.path(), ".env.example", b"API_KEY=\n");
        write(
            work.path(),
            "apps/web/.env.local",
            b"URL=http://localhost\n",
        );
        write(work.path(), "node_modules/pkg/.env", b"X=1\n");
        write(work.path(), "certs/dev.pem", &[0, 1, 2, 3]);
        write(work.path(), "secrets.yaml", &[b'a', 0, b'b']);
        write(work.path(), ".npmrc", b"");
        write(work.path(), "notes.txt", b"hello");
        write(
            work.path(),
            "big/.env",
            &vec![b'x'; PROJECT_VAULT_MAX_FILE_BYTES + 1],
        );
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/hosts", work.path().join("linked.key")).unwrap();

        let found = scan(work.path()).unwrap();
        let listed: Vec<(&str, u64, Kind)> = found
            .candidates
            .iter()
            .map(|candidate| (candidate.path.as_str(), candidate.size, candidate.kind))
            .collect();
        assert_eq!(
            listed,
            [
                (".env", 17, Kind::Dotenv),
                ("apps/web/.env.local", 21, Kind::Dotenv),
                ("certs/dev.pem", 4, Kind::Key),
            ]
        );
        assert!(!found.truncated);
        assert_eq!(found.too_large, ["big/.env"]);
        assert_eq!(
            found.omitted_note().as_deref(),
            Some("Left out for being over 256 KB: big/.env.")
        );
    }

    #[test]
    fn a_scan_stops_at_the_file_and_size_limits_and_says_so() {
        let work = TempDir::new("scan-limits");
        repository(work.path(), "main");
        for index in 0..PROJECT_VAULT_MAX_FILES + 5 {
            write(work.path(), &format!("env/{index:03}/.env"), b"A=1\n");
        }
        let found = scan(work.path()).unwrap();
        assert_eq!(found.candidates.len(), PROJECT_VAULT_MAX_FILES);
        assert!(found.truncated);
        assert_eq!(
            found.omitted_note().as_deref(),
            Some("Only the first 200 files (or 4 MB) are listed.")
        );

        let heavy = TempDir::new("scan-total");
        repository(heavy.path(), "main");
        let chunk = vec![b'x'; PROJECT_VAULT_MAX_FILE_BYTES];
        for index in 0..18 {
            write(heavy.path(), &format!("env/{index:02}/.env"), &chunk);
        }
        let found = scan(heavy.path()).unwrap();
        assert_eq!(
            found.candidates.len(),
            PROJECT_VAULT_MAX_TOTAL_BYTES / PROJECT_VAULT_MAX_FILE_BYTES
        );
        assert!(found.truncated);
    }

    #[test]
    fn sizes_read_in_bytes_and_kilobytes() {
        assert_eq!(size_label(17), "17 B");
        assert_eq!(size_label(1536), "1.5 KB");
    }
}
