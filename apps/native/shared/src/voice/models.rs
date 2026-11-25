//! The models voice mode needs: which they are (`models.json`), whether they
//! are on this Mac, and fetching them. They are never bundled: the first time
//! voice mode is turned on they are downloaded from their publisher's release
//! page into the app's support directory, checked against a pinned size and
//! SHA-256, and kept.
//!
//! The set is data. A model that is not `required` can be deleted from
//! `models.json`, or fail to download, and voice mode still runs on the rest.
//! A speech-to-text model is only needed, and only fetched, while the
//! offline engine that runs it is the one chosen.

use super::settings::SttEngine;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

const MANIFEST_JSON: &str = include_str!("models.json");
/// Sent with every model download. Nothing about the user or the app's
/// control plane goes to the publisher.
pub const USER_AGENT: &str = "autopilot-voice-models";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    /// Hears the wake phrase.
    Wake,
    /// Tells speech from silence.
    Vad,
    /// Turns a spoken command into text, for one of the offline engines.
    Stt,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ModelFile {
    pub path: String,
    pub bytes: u64,
}

/// A wake model's files and the wake phrase in its own tokens.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct WakeFiles {
    pub encoder: String,
    pub decoder: String,
    pub joiner: String,
    pub tokens: String,
    pub keywords: String,
}

/// A transducer speech-to-text model's files.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SttFiles {
    pub encoder: String,
    pub decoder: String,
    pub joiner: String,
    pub tokens: String,
    /// sherpa-onnx's name for the kind of transducer, when the files do not
    /// say: `nemo_transducer` for an NVIDIA NeMo export.
    #[serde(default)]
    pub model_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    pub id: String,
    pub name: String,
    pub role: Role,
    /// Voice mode cannot run without it.
    pub required: bool,
    pub url: String,
    /// The download's pinned size and digest.
    pub bytes: u64,
    pub sha256: String,
    /// The folder inside a `.tar.bz2` download; `None` when the download is
    /// the one file itself.
    #[serde(default)]
    pub archive_root: Option<String>,
    /// What is kept from the download.
    pub files: Vec<ModelFile>,
    pub licence: String,
    pub licence_verified: bool,
    #[serde(default)]
    pub wake: Option<WakeFiles>,
    #[serde(default)]
    pub stt: Option<SttFiles>,
    /// The speech-to-text engine that runs it; `None` when every engine
    /// needs it.
    #[serde(default)]
    pub engine: Option<SttEngine>,
}

/// How the wake detectors are tuned.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeTuning {
    pub score: f32,
    pub threshold: f32,
    pub max_active_paths: i32,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Manifest {
    pub wake: WakeTuning,
    pub models: Vec<Model>,
}

/// One model as Settings lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub id: String,
    pub name: String,
    pub installed: bool,
    /// Bytes kept on disk once installed.
    pub bytes: u64,
    pub required: bool,
    /// The chosen speech-to-text engine uses it.
    pub needed: bool,
    pub licence: String,
    pub licence_verified: bool,
}

impl Installed {
    /// Its state in words, with its size on disk.
    pub fn state(&self) -> String {
        let size = crate::bug_report::format_bytes(self.bytes as usize);
        match (self.installed, self.needed, self.required) {
            (true, ..) => format!("Downloaded · {size}"),
            (false, false, _) => format!("Not downloaded · {size} · not used by the chosen engine"),
            (false, true, true) => format!("Not downloaded · {size}"),
            (false, true, false) => format!("Not downloaded · {size} · optional"),
        }
    }
}

/// The model set this build ships with.
pub fn manifest() -> &'static Manifest {
    static MANIFEST: OnceLock<Manifest> = OnceLock::new();
    MANIFEST.get_or_init(|| serde_json::from_str(MANIFEST_JSON).expect("models.json parses"))
}

/// Where the models are kept: `<app support>/voice`.
pub fn voice_dir() -> Option<PathBuf> {
    Some(crate::local_plugins::support_dir()?.join("voice"))
}

impl Model {
    pub fn dir(&self, root: &Path) -> PathBuf {
        root.join(&self.id)
    }

    pub fn file(&self, root: &Path, path: &str) -> PathBuf {
        self.dir(root).join(path)
    }

    /// Every kept file is there at its pinned size. The digest was checked
    /// when the download was installed.
    pub fn installed(&self, root: &Path) -> bool {
        self.files.iter().all(|file| {
            std::fs::metadata(self.file(root, &file.path))
                .is_ok_and(|found| found.is_file() && found.len() == file.bytes)
        })
    }

    /// Voice mode with `engine` uses this model.
    pub fn needed_by(&self, engine: SttEngine) -> bool {
        self.engine.is_none_or(|runs_it| runs_it == engine)
    }

    pub fn kept_bytes(&self) -> u64 {
        self.files.iter().map(|file| file.bytes).sum()
    }

    /// Whether a finished download is the pinned one.
    pub fn verify(&self, bytes: u64, sha256: &str) -> Result<(), String> {
        if bytes != self.bytes {
            return Err(format!(
                "{} was {bytes} bytes, expected {}",
                self.name, self.bytes
            ));
        }
        if !sha256.eq_ignore_ascii_case(&self.sha256) {
            return Err(format!("{} does not match its pinned checksum", self.name));
        }
        Ok(())
    }
}

impl Manifest {
    pub fn status(&self, root: &Path, engine: SttEngine) -> Vec<Installed> {
        self.models
            .iter()
            .map(|model| Installed {
                id: model.id.clone(),
                name: model.name.clone(),
                installed: model.installed(root),
                bytes: model.kept_bytes(),
                required: model.required,
                needed: model.needed_by(engine),
                licence: model.licence.clone(),
                licence_verified: model.licence_verified,
            })
            .collect()
    }

    /// Voice mode can run with `engine`: every required model it uses is
    /// installed.
    pub fn ready(&self, root: &Path, engine: SttEngine) -> bool {
        self.models
            .iter()
            .filter(|model| model.required && model.needed_by(engine))
            .all(|model| model.installed(root))
    }

    /// What `engine` uses and is not installed.
    pub fn missing(&self, root: &Path, engine: SttEngine) -> Vec<&Model> {
        self.models
            .iter()
            .filter(|model| model.needed_by(engine) && !model.installed(root))
            .collect()
    }

    /// The installed speech-to-text model `engine` runs, and its files.
    pub fn stt(&self, root: &Path, engine: SttEngine) -> Option<(&Model, &SttFiles)> {
        self.models
            .iter()
            .filter(|model| model.engine == Some(engine) && model.installed(root))
            .find_map(|model| Some((model, model.stt.as_ref()?)))
    }

    /// The installed wake models, in the manifest's order.
    pub fn wake_models(&self, root: &Path) -> Vec<&Model> {
        self.models
            .iter()
            .filter(|model| {
                model.role == Role::Wake && model.wake.is_some() && model.installed(root)
            })
            .collect()
    }

    pub fn vad(&self, root: &Path) -> Option<PathBuf> {
        let model = self
            .models
            .iter()
            .find(|model| model.role == Role::Vad && model.installed(root))?;
        Some(model.file(root, &model.files.first()?.path))
    }

    /// Fetch every model `engine` uses that is not installed, reporting whole
    /// percents of the bytes to download. A model that is not required may
    /// fail; its reason comes back with the success.
    pub fn fetch_missing(
        &self,
        root: &Path,
        engine: SttEngine,
        source: &dyn Source,
        progress: &mut dyn FnMut(u8),
    ) -> Result<Vec<String>, String> {
        let missing = self.missing(root, engine);
        let total: u64 = missing.iter().map(|model| model.bytes).sum::<u64>().max(1);
        let (mut before, mut shown, mut skipped) = (0u64, None, Vec::new());
        for model in missing {
            let mut report = |bytes: u64| {
                let percent = (((before + bytes.min(model.bytes)) * 100) / total).min(100) as u8;
                if shown != Some(percent) {
                    shown = Some(percent);
                    progress(percent);
                }
            };
            match install(model, root, source, &mut report) {
                Ok(()) => {}
                Err(why) if !model.required => skipped.push(why),
                Err(why) => return Err(why),
            }
            before += model.bytes;
        }
        Ok(skipped)
    }

    /// Delete every downloaded model.
    pub fn remove(&self, root: &Path) -> std::io::Result<()> {
        for dir in self
            .models
            .iter()
            .map(|model| model.dir(root))
            .chain([staging(root)])
        {
            match std::fs::remove_dir_all(dir) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        Ok(())
    }
}

/// Bytes on disk of the installed models: "27.6 MB".
pub fn installed_size(models: &[Installed]) -> String {
    let bytes: u64 = models
        .iter()
        .filter(|model| model.installed)
        .map(|model| model.bytes)
        .sum();
    crate::bug_report::format_bytes(bytes as usize)
}

/// Where a download comes from; a test serves bytes from memory.
pub trait Source {
    fn open(&self, url: &str) -> Result<Box<dyn Read>, String>;
}

/// The publisher's release page, over HTTPS.
pub struct Http;

impl Source for Http {
    fn open(&self, url: &str) -> Result<Box<dyn Read>, String> {
        let agent = ureq::AgentBuilder::new()
            .user_agent(USER_AGENT)
            .timeout_connect(std::time::Duration::from_secs(20))
            .timeout_read(std::time::Duration::from_secs(60))
            .build();
        let response = agent.get(url).call().map_err(|error| match error {
            ureq::Error::Status(status, _) => format!("the download answered {status}"),
            ureq::Error::Transport(transport) => transport.to_string(),
        })?;
        Ok(Box::new(response.into_reader()))
    }
}

fn staging(root: &Path) -> PathBuf {
    root.join(".download")
}

/// Download one model, check it against its pins, and keep its files.
/// Nothing is put in the model's folder unless the download verified.
pub fn install(
    model: &Model,
    root: &Path,
    source: &dyn Source,
    progress: &mut dyn FnMut(u64),
) -> Result<(), String> {
    let io = |what: &str, error: std::io::Error| format!("could not {what}: {error}");
    let stage = staging(root).join(&model.id);
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir_all(&stage).map_err(|e| io("create the download folder", e))?;
    let result = (|| {
        let download = stage.join("download");
        let (bytes, digest) = save(source.open(&model.url)?, &download, model.bytes, progress)
            .map_err(|e| io("save the download", e))?;
        model.verify(bytes, &digest)?;
        let unpacked = match &model.archive_root {
            Some(archive_root) => {
                unpack(&download, &stage, archive_root, &model.files)?;
                stage.join(archive_root)
            }
            None => stage.clone(),
        };
        let dir = model.dir(root);
        std::fs::create_dir_all(&dir).map_err(|e| io("create the model folder", e))?;
        for file in &model.files {
            let from = match &model.archive_root {
                Some(_) => unpacked.join(&file.path),
                None => download.clone(),
            };
            std::fs::rename(from, dir.join(&file.path)).map_err(|e| io("keep a model file", e))?;
        }
        if model.installed(root) {
            Ok(())
        } else {
            let _ = std::fs::remove_dir_all(&dir);
            Err(format!(
                "{} unpacked to files of the wrong size",
                model.name
            ))
        }
    })();
    let _ = std::fs::remove_dir_all(&stage);
    result
}

/// Stream `from` to `path`, hashing as it goes. Stops just past `limit` so a
/// wrong or endless download cannot fill the disk.
fn save(
    mut from: Box<dyn Read>,
    path: &Path,
    limit: u64,
    progress: &mut dyn FnMut(u64),
) -> std::io::Result<(u64, String)> {
    let mut file = std::fs::File::create(path)?;
    let (mut hash, mut total, mut buffer) = (Sha256::new(), 0u64, vec![0u8; 64 * 1024]);
    while total <= limit {
        let read = from.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read])?;
        hash.update(&buffer[..read]);
        total += read as u64;
        progress(total);
    }
    file.flush()?;
    let digest = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok((total, digest))
}

/// Take only the kept files out of a verified `.tar.bz2`.
fn unpack(
    archive: &Path,
    into: &Path,
    archive_root: &str,
    files: &[ModelFile],
) -> Result<(), String> {
    let output = Command::new("/usr/bin/tar")
        .arg("-xjf")
        .arg(archive)
        .arg("-C")
        .arg(into)
        .args(
            files
                .iter()
                .map(|file| format!("{archive_root}/{}", file.path)),
        )
        .output()
        .map_err(|error| format!("could not run tar: {error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        let detail = String::from_utf8_lossy(&output.stderr);
        Err(format!(
            "could not unpack the download: {}",
            detail.trim().lines().last().unwrap_or("tar failed")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const OFFLINE: SttEngine = SttEngine::Offline;

    struct Fake(HashMap<String, Vec<u8>>);

    impl Source for Fake {
        fn open(&self, url: &str) -> Result<Box<dyn Read>, String> {
            match self.0.get(url) {
                Some(bytes) => Ok(Box::new(std::io::Cursor::new(bytes.clone()))),
                None => Err("the download answered 404".into()),
            }
        }
    }

    fn sha(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn root(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ap-voice-models-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A model whose download is one file holding `body`.
    fn plain(id: &str, body: &[u8], required: bool) -> Model {
        Model {
            id: id.into(),
            name: format!("Model {id}"),
            role: Role::Vad,
            required,
            url: format!("https://models.test/{id}"),
            bytes: body.len() as u64,
            sha256: sha(body),
            archive_root: None,
            files: vec![ModelFile {
                path: format!("{id}.onnx"),
                bytes: body.len() as u64,
            }],
            licence: "MIT".into(),
            licence_verified: true,
            wake: None,
            stt: None,
            engine: None,
        }
    }

    fn manifest_of(models: Vec<Model>) -> Manifest {
        Manifest {
            wake: manifest().wake,
            models,
        }
    }

    fn serve(models: &[(&Model, &[u8])]) -> Fake {
        Fake(
            models
                .iter()
                .map(|(model, body)| (model.url.clone(), body.to_vec()))
                .collect(),
        )
    }

    #[test]
    fn the_shipped_manifest_pins_every_download_and_marks_the_unverified_licence() {
        let manifest = manifest();
        assert_eq!(
            (
                manifest.wake.score,
                manifest.wake.threshold,
                manifest.wake.max_active_paths
            ),
            (2.0, 0.1, 8)
        );
        for model in &manifest.models {
            assert!(
                model
                    .url
                    .starts_with("https://github.com/k2-fsa/sherpa-onnx/releases/download/"),
                "{}",
                model.url
            );
            assert_eq!(model.sha256.len(), 64, "{}", model.id);
            assert!(model.bytes > 0 && !model.files.is_empty(), "{}", model.id);
            assert_eq!(
                model.role == Role::Wake,
                model.wake.is_some(),
                "{}",
                model.id
            );
            assert_eq!(
                model.archive_root.is_some(),
                model.url.ends_with(".tar.bz2"),
                "{}",
                model.id
            );
        }
        let wake: Vec<&Model> = manifest
            .models
            .iter()
            .filter(|m| m.role == Role::Wake)
            .collect();
        assert!(
            wake[0].required && wake[0].licence_verified,
            "the first wake model stands alone"
        );
        assert!(
            wake[1..].iter().all(|model| !model.required),
            "voice mode runs with only the first wake model"
        );
        let unverified = manifest
            .models
            .iter()
            .find(|m| m.id == "kws-zh-en")
            .unwrap();
        assert!(!unverified.licence_verified && !unverified.required);
        assert_eq!(
            manifest
                .models
                .iter()
                .filter(|m| m.role == Role::Vad)
                .count(),
            1
        );
    }

    #[test]
    fn each_offline_engine_has_one_model_and_no_other_engine_downloads_one() {
        let manifest = manifest();
        for model in &manifest.models {
            let speech_to_text = model.role == Role::Stt;
            assert_eq!(speech_to_text, model.stt.is_some(), "{}", model.id);
            assert_eq!(speech_to_text, model.engine.is_some(), "{}", model.id);
            assert!(!speech_to_text || model.required, "{}", model.id);
        }
        let needed = |engine: SttEngine| -> Vec<&str> {
            manifest
                .models
                .iter()
                .filter(|model| model.role == Role::Stt && model.needed_by(engine))
                .map(|model| model.id.as_str())
                .collect()
        };
        assert_eq!(needed(SttEngine::Offline), ["stt-parakeet-110m"]);
        assert_eq!(needed(SttEngine::OfflineLarge), ["stt-parakeet-0.6b"]);
        for engine in [SttEngine::Dictation, SttEngine::Command, SttEngine::ApiKey] {
            assert!(needed(engine).is_empty(), "{engine:?}");
        }
        let download = |engine: SttEngine| -> u64 {
            let nowhere = Path::new("/nonexistent");
            manifest
                .missing(nowhere, engine)
                .iter()
                .map(|model| model.bytes)
                .sum()
        };
        assert_eq!(download(SttEngine::Dictation), 51_156_276);
        assert_eq!(download(SttEngine::Offline), 159_191_371);
        assert_eq!(download(SttEngine::OfflineLarge), 533_596_737);
    }

    #[test]
    fn a_speech_model_is_fetched_and_needed_only_for_the_engine_that_runs_it() {
        let root = root("stt");
        let vad = plain("vad", b"vad", true);
        let small = Model {
            role: Role::Stt,
            engine: Some(SttEngine::Offline),
            ..plain("small", b"small", true)
        };
        let large = Model {
            role: Role::Stt,
            engine: Some(SttEngine::OfflineLarge),
            ..plain("large", b"large!", true)
        };
        let manifest = manifest_of(vec![vad.clone(), small.clone(), large.clone()]);
        let source = serve(&[(&vad, b"vad"), (&small, b"small"), (&large, b"large!")]);

        manifest
            .fetch_missing(&root, SttEngine::Dictation, &source, &mut |_| {})
            .unwrap();
        assert!(manifest.ready(&root, SttEngine::Dictation));
        assert!(!manifest.ready(&root, OFFLINE), "its model was not fetched");
        assert!(!small.installed(&root) && !large.installed(&root));
        let states: Vec<String> = manifest
            .status(&root, SttEngine::Dictation)
            .iter()
            .map(Installed::state)
            .collect();
        assert_eq!(
            states,
            [
                "Downloaded · 1 KB",
                "Not downloaded · 1 KB · not used by the chosen engine",
                "Not downloaded · 1 KB · not used by the chosen engine",
            ]
        );

        manifest
            .fetch_missing(&root, OFFLINE, &source, &mut |_| {})
            .unwrap();
        assert!(manifest.ready(&root, OFFLINE));
        assert!(small.installed(&root) && !large.installed(&root));
        assert!(!manifest.ready(&root, SttEngine::OfflineLarge));
        assert_eq!(
            manifest.status(&root, OFFLINE)[2].state(),
            "Not downloaded · 1 KB · not used by the chosen engine"
        );
        assert_eq!(
            manifest.status(&root, SttEngine::OfflineLarge)[2].state(),
            "Not downloaded · 1 KB"
        );

        manifest.remove(&root).unwrap();
        assert!(!small.installed(&root), "removing takes every model");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_download_must_match_its_pinned_size_and_checksum() {
        let model = plain("vad", b"weights", true);
        assert_eq!(model.verify(7, &sha(b"weights").to_uppercase()), Ok(()));
        assert!(model
            .verify(6, &sha(b"weights"))
            .unwrap_err()
            .contains("6 bytes, expected 7"));
        assert!(model
            .verify(7, &sha(b"WEIGHTS"))
            .unwrap_err()
            .contains("pinned checksum"));
    }

    #[test]
    fn a_verified_download_is_installed_and_reports_progress() {
        let root = root("ok");
        let model = plain("vad", &[7u8; 200_000], true);
        let manifest = manifest_of(vec![model.clone()]);
        assert!(!manifest.ready(&root, OFFLINE));
        assert_eq!(manifest.vad(&root), None);

        let mut seen = Vec::new();
        let skipped = manifest
            .fetch_missing(
                &root,
                OFFLINE,
                &serve(&[(&model, &[7u8; 200_000])]),
                &mut |p| seen.push(p),
            )
            .unwrap();
        assert!(skipped.is_empty());
        assert_eq!(seen.last(), Some(&100));
        assert!(seen.windows(2).all(|pair| pair[0] < pair[1]), "{seen:?}");
        assert!(manifest.ready(&root, OFFLINE));
        assert_eq!(manifest.vad(&root), Some(root.join("vad/vad.onnx")));
        assert_eq!(manifest.status(&root, OFFLINE)[0].bytes, 200_000);
        assert!(
            !staging(&root).join("vad").exists(),
            "the download is not kept"
        );
        assert!(manifest.missing(&root, OFFLINE).is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_tampered_download_installs_nothing() {
        let root = root("tampered");
        let model = plain("vad", b"the real weights", true);
        let manifest = manifest_of(vec![model.clone()]);
        let error = manifest
            .fetch_missing(
                &root,
                OFFLINE,
                &serve(&[(&model, b"something else!!")]),
                &mut |_| {},
            )
            .unwrap_err();
        assert!(error.contains("pinned checksum"), "{error}");
        assert!(!model.dir(&root).exists());
        assert!(!manifest.ready(&root, OFFLINE));

        let long = vec![1u8; 4_000_000];
        let error = install(&model, &root, &serve(&[(&model, &long)]), &mut |_| {}).unwrap_err();
        assert!(error.contains("expected 16"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn an_optional_model_may_fail_but_a_required_one_may_not() {
        let root = root("optional");
        let (needed, extra) = (
            plain("needed", b"needed", true),
            plain("extra", b"extra", false),
        );
        let manifest = manifest_of(vec![needed.clone(), extra.clone()]);
        let skipped = manifest
            .fetch_missing(&root, OFFLINE, &serve(&[(&needed, b"needed")]), &mut |_| {})
            .unwrap();
        assert_eq!(skipped, ["the download answered 404"]);
        assert!(
            manifest.ready(&root, OFFLINE),
            "the required model is enough"
        );
        assert_eq!(
            manifest
                .status(&root, OFFLINE)
                .iter()
                .map(|m| m.installed)
                .collect::<Vec<_>>(),
            [true, false]
        );

        manifest.remove(&root).unwrap();
        assert!(!manifest.ready(&root, OFFLINE));
        let error = manifest
            .fetch_missing(&root, OFFLINE, &serve(&[(&extra, b"extra")]), &mut |_| {})
            .unwrap_err();
        assert_eq!(error, "the download answered 404");
        manifest.remove(&root).unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_file_of_the_wrong_size_is_not_installed() {
        let root = root("size");
        let model = plain("vad", b"weights", true);
        std::fs::create_dir_all(model.dir(&root)).unwrap();
        std::fs::write(model.file(&root, "vad.onnx"), b"weigh").unwrap();
        assert!(!model.installed(&root));
        std::fs::write(model.file(&root, "vad.onnx"), b"weights").unwrap();
        assert!(model.installed(&root));
        assert_eq!(
            installed_size(&manifest_of(vec![model]).status(&root, OFFLINE)),
            "1 KB"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// The real downloads, into the directory named by
    /// `AUTOPILOT_VOICE_TEST_DOWNLOAD`: about 534 MB from GitHub, every
    /// engine's models.
    #[test]
    #[ignore = "downloads the real models"]
    fn the_published_downloads_match_their_pins() {
        let root = PathBuf::from(
            std::env::var("AUTOPILOT_VOICE_TEST_DOWNLOAD")
                .expect("set AUTOPILOT_VOICE_TEST_DOWNLOAD"),
        );
        for engine in [OFFLINE, SttEngine::OfflineLarge] {
            let skipped = manifest()
                .fetch_missing(&root, engine, &Http, &mut |percent| {
                    println!("{engine:?} {percent}%")
                })
                .expect("the required models install");
            assert!(skipped.is_empty(), "{skipped:?}");
            assert!(manifest().missing(&root, engine).is_empty());
        }
        for model in manifest().status(&root, OFFLINE) {
            assert!(model.installed, "{}", model.id);
            println!("{}: {}", model.id, model.state());
        }
        println!(
            "{} kept",
            installed_size(&manifest().status(&root, OFFLINE))
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_archive_keeps_only_the_listed_files() {
        let root = root("archive");
        let source = root.join("src/kws-test");
        std::fs::create_dir_all(source.join("test_wavs")).unwrap();
        std::fs::write(source.join("encoder.onnx"), b"encoder weights").unwrap();
        std::fs::write(source.join("tokens.txt"), b"a 1\n").unwrap();
        std::fs::write(source.join("test_wavs/0.wav"), b"RIFF").unwrap();
        let archive = root.join("kws-test.tar.bz2");
        let made = Command::new("/usr/bin/tar")
            .arg("-cjf")
            .arg(&archive)
            .arg("-C")
            .arg(root.join("src"))
            .arg("kws-test")
            .status()
            .unwrap();
        assert!(made.success());
        let body = std::fs::read(&archive).unwrap();
        let model = Model {
            archive_root: Some("kws-test".into()),
            files: vec![
                ModelFile {
                    path: "encoder.onnx".into(),
                    bytes: 15,
                },
                ModelFile {
                    path: "tokens.txt".into(),
                    bytes: 4,
                },
            ],
            role: Role::Wake,
            wake: Some(WakeFiles {
                encoder: "encoder.onnx".into(),
                decoder: "encoder.onnx".into(),
                joiner: "encoder.onnx".into(),
                tokens: "tokens.txt".into(),
                keywords: "a @A".into(),
            }),
            ..plain("kws", &body, true)
        };
        let models = root.join("models");
        install(&model, &models, &serve(&[(&model, &body)]), &mut |_| {}).unwrap();
        assert!(model.installed(&models));
        let mut kept: Vec<_> = std::fs::read_dir(model.dir(&models))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        kept.sort();
        assert_eq!(kept, ["encoder.onnx", "tokens.txt"]);
        assert_eq!(manifest_of(vec![model]).wake_models(&models).len(), 1);
        let _ = std::fs::remove_dir_all(root);
    }
}
