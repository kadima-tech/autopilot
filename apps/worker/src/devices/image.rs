//! Where the image of a Linux device comes from.

use std::path::{Path, PathBuf};

use anyhow::Result;
use autopilot_contracts::made_devices::BUILT_IN_IMAGE;
use autopilot_worker_kit::env::raw_var;
use autopilot_worker_kit::git::git;

use crate::engines::containers::{Engine, Runtime};
use crate::engines::prepare::{run_reporting, Progress};

const IMAGE_LABEL: &str = "dev.autopilot.device-image=1";
/// Uses this image instead of building one, for the built-in templates.
const IMAGE_ENV: &str = "AUTOPILOT_DEVICE_IMAGE";
/// The checkout this worker was built from.
const SOURCE_ENV: &str = "AUTOPILOT_WORKER_SOURCE";
const REPOSITORY: &str = "https://github.com/kadima-tech/autopilot.git";
const DOCKERFILE: &str = "deploy/docker/Dockerfile";
/// The compiler needs more than the 2 GB that Apple's builder has of itself.
const BUILDER: [&str; 4] = ["--cpus", "4", "--memory", "8g"];

/// How the image of a device gets here.
#[derive(Debug, PartialEq, Eq)]
pub struct Recipe {
    pub tag: String,
    /// What to build it from; it is pulled when there is nothing.
    source: Option<Source>,
}

#[derive(Debug, PartialEq, Eq)]
enum Source {
    Checkout(PathBuf),
    Commit(String),
}

impl Recipe {
    pub async fn find(image: &str) -> Result<Recipe, String> {
        let set = |name: &str| raw_var(name).map(|value| value.trim().to_owned()).filter(|value| !value.is_empty());
        let (mut commit, checkout) = (set(crate::self_update::COMMIT_ENV), set(SOURCE_ENV));
        if let (None, Some(checkout)) = (&commit, &checkout) {
            commit = git(Path::new(checkout), &["rev-parse", "HEAD"]).await.ok();
        }
        Recipe::of(image, set(IMAGE_ENV), commit, checkout)
    }

    fn of(image: &str, given: Option<String>, commit: Option<String>, checkout: Option<String>) -> Result<Recipe, String> {
        if image != BUILT_IN_IMAGE {
            return Ok(Recipe { tag: image.to_owned(), source: None });
        }
        if let Some(tag) = given {
            return Ok(Recipe { tag, source: None });
        }
        let commit = commit.filter(|commit| commit.len() >= 12 && commit.bytes().all(|byte| byte.is_ascii_hexdigit()));
        let checkout = checkout.map(|checkout| Source::Checkout(checkout.into()));
        match (commit, checkout) {
            (Some(commit), checkout) => Ok(Recipe { tag: format!("{BUILT_IN_IMAGE}:{}", &commit[..12]), source: Some(checkout.unwrap_or(Source::Commit(commit))) }),
            (None, Some(checkout)) => Ok(Recipe { tag: format!("{BUILT_IN_IMAGE}:local"), source: Some(checkout) }),
            (None, None) => Err(format!("this worker does not know which version it is, so it cannot build the image of a device. Set {IMAGE_ENV} to an image that has it, or start the worker with `pnpm dev`")),
        }
    }

    pub fn doing(&self) -> &'static str {
        if self.source.is_some() { "building its image, which takes a while the first time" } else { "downloading its image" }
    }

    pub async fn fetch(&self, engine: &Runtime, progress: &Progress) -> Result<()> {
        engine.complete(progress).await?;
        let Some(source) = &self.source else { return engine.pull(&self.tag, progress).await };
        let fetched = match (engine.engine, source) {
            (Engine::AppleContainer, Source::Commit(commit)) => Some(fetched(commit, progress).await?),
            _ => None,
        };
        let source = fetched.as_ref().map(|dir| Source::Checkout(dir.path.clone()));
        let args = self.build(engine.engine, source.as_ref().unwrap_or(self.source.as_ref().expect("matched above")));
        run_reporting(engine.bin(), &args, None, progress, "building the image of the device").await?;
        tidy(engine, &self.tag, progress).await;
        Ok(())
    }

    fn build(&self, engine: Engine, source: &Source) -> Vec<String> {
        let (context, file) = match source {
            Source::Checkout(dir) => (dir.display().to_string(), dir.join(DOCKERFILE).display().to_string()),
            Source::Commit(commit) => (format!("{REPOSITORY}#{commit}"), DOCKERFILE.to_owned()),
        };
        let mut args = vec!["build", "--progress", "plain", "--target", "device", "--build-arg", "RUST_BINARIES=autopilot-worker", "--label", IMAGE_LABEL, "--tag", &self.tag, "--file", &file];
        if engine == Engine::AppleContainer {
            args.extend(BUILDER);
        }
        args.push(&context);
        args.into_iter().map(str::to_owned).collect()
    }
}

struct Fetched {
    path: PathBuf,
}

impl Drop for Fetched {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Apple's builder reads only a folder on this computer.
async fn fetched(commit: &str, progress: &Progress) -> Result<Fetched> {
    let dir = Fetched { path: std::env::temp_dir().join(format!("autopilot-device-source-{}-{}", std::process::id(), &commit[..12])) };
    let _ = std::fs::remove_dir_all(&dir.path);
    std::fs::create_dir_all(&dir.path)?;
    for args in [vec!["init", "--quiet"], vec!["fetch", "--quiet", "--depth", "1", REPOSITORY, commit], vec!["checkout", "--quiet", "FETCH_HEAD"]] {
        let args: Vec<String> = args.into_iter().map(str::to_owned).collect();
        run_reporting(Path::new("git"), &args, Some(&dir.path), progress, "fetching the source of this worker").await?;
    }
    Ok(dir)
}

/// Every version of the worker has its own image.
async fn tidy(engine: &Runtime, tag: &str, progress: &Progress) {
    match engine.engine {
        Engine::Docker => {
            let old = ["image", "prune", "--all", "--force", "--filter", &format!("label={IMAGE_LABEL}"), "--filter", "until=336h"].map(str::to_owned);
            let _ = run_reporting(engine.bin(), &old, None, progress, "removing old images").await;
        }
        Engine::AppleContainer => {
            let listed = engine.cli(&["image", "list", "--quiet"], super::QUICK).await;
            for old in superseded(&listed.stdout, tag) {
                let _ = engine.cli(&["image", "delete", old], super::SLOW).await;
            }
        }
    }
}

/// The images of other versions. A device keeps its own copy of the disk, so it does not need the image it was made from.
fn superseded<'a>(listed: &'a str, tag: &str) -> Vec<&'a str> {
    let ours = |name: &str| name.strip_prefix(BUILT_IN_IMAGE).and_then(|rest| rest.strip_prefix(':')).is_some_and(|version| version.len() == 12 && version.bytes().all(|byte| byte.is_ascii_hexdigit()));
    listed.lines().map(str::trim).filter(|name| *name != tag && ours(name)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_version_of_the_worker_has_its_own_image() {
        let commit = "0123456789abcdef0123456789abcdef01234567".to_owned();
        let build = |recipe: &Recipe, engine| recipe.build(engine, recipe.source.as_ref().unwrap());
        let built = Recipe::of(BUILT_IN_IMAGE, None, Some(commit.clone()), None).unwrap();
        assert_eq!(built, Recipe { tag: "autopilot-device:0123456789ab".into(), source: Some(Source::Commit(commit.clone())) });
        assert!(build(&built, Engine::Docker).ends_with(&["--file".into(), DOCKERFILE.into(), format!("{REPOSITORY}#{commit}")]));
        let local = Recipe::of(BUILT_IN_IMAGE, None, Some(commit), Some("/src/autopilot".into())).unwrap();
        let file = Path::new("/src/autopilot").join(DOCKERFILE).display().to_string();
        assert!(build(&local, Engine::Docker).ends_with(&["--file".into(), file.clone(), "/src/autopilot".into()]));
        assert!(build(&local, Engine::AppleContainer).ends_with(&[file, "--cpus".into(), "4".into(), "--memory".into(), "8g".into(), "/src/autopilot".into()]));
        assert_eq!(Recipe::of(BUILT_IN_IMAGE, Some("mine:1".into()), None, None).unwrap(), Recipe { tag: "mine:1".into(), source: None });
        assert_eq!(Recipe::of("team/android:3", Some("mine:1".into()), None, None).unwrap().tag, "team/android:3");
        assert!(Recipe::of(BUILT_IN_IMAGE, None, Some("dirty".into()), None).unwrap_err().contains(IMAGE_ENV));
    }

    #[test]
    fn only_images_of_other_versions_are_removed() {
        let listed = "autopilot-device:0123456789ab\nautopilot-device:ba9876543210\nautopilot-device:mine\nautopilot-device-x:0123456789ab\nalpine:latest\n";
        assert_eq!(superseded(listed, "autopilot-device:0123456789ab"), ["autopilot-device:ba9876543210"]);
    }
}
