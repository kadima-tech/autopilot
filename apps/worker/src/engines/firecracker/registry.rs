//! Fetches a container image straight from its registry; this computer needs no container engine for it.

use std::path::Path;
use std::time::Duration;

use anyhow::{anyhow, bail, Context as _, Result};
use autopilot_worker_kit::http::client;
use reqwest::header::{ACCEPT, WWW_AUTHENTICATE};
use reqwest::{RequestBuilder, StatusCode};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};

use crate::download::{fetch, hex};

const KINDS: &str = "application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json";
const QUICK: Duration = Duration::from_secs(60);
const LAYER: Duration = Duration::from_secs(1800);
const DOCKER_HUB: &str = "registry-1.docker.io";

#[derive(Debug, PartialEq, Eq)]
struct Reference {
    registry: String,
    repository: String,
    version: String,
}

impl Reference {
    /// Reads a name as `docker pull` does.
    fn parse(image: &str) -> Option<Reference> {
        let (name, digest) = match image.split_once('@') {
            Some((name, digest)) => (name, Some(digest)),
            None => (image, None),
        };
        let (name, tag) = match name.rsplit_once(':') {
            Some((name, tag)) if !tag.contains('/') => (name, tag),
            _ => (name, "latest"),
        };
        let (registry, repository) = match name.split_once('/') {
            Some((host, rest)) if host.contains(['.', ':']) || host == "localhost" => (host, rest.to_owned()),
            Some(_) => (DOCKER_HUB, name.to_owned()),
            None => (DOCKER_HUB, format!("library/{name}")),
        };
        let registry = if registry == "docker.io" { DOCKER_HUB } else { registry };
        let fits = |text: &str| text.split('/').all(|part| !part.is_empty()) && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-/:".contains(&byte)) && !text.contains("..");
        let version = digest.unwrap_or(tag);
        (fits(registry) && fits(&repository) && fits(version)).then(|| Reference { registry: registry.to_owned(), repository, version: version.to_owned() })
    }

    fn url(&self, what: &str, version: &str) -> String {
        let own = self.registry.split(':').next().is_some_and(|host| host == "localhost" || host == "127.0.0.1");
        format!("{}://{}/v2/{}/{what}/{version}", if own { "http" } else { "https" }, self.registry, self.repository)
    }
}

/// One word of `Bearer realm="…",service="…"`.
fn said<'a>(challenge: &'a str, name: &str) -> Option<&'a str> {
    challenge.split_once(&format!("{name}=\""))?.1.split('"').next()
}

#[derive(Deserialize)]
struct Token {
    token: Option<String>,
    /// The same by its other name; some registries give both.
    access_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Blob {
    digest: String,
    #[serde(default)]
    media_type: String,
    platform: Option<Platform>,
}

#[derive(Deserialize)]
struct Platform {
    architecture: String,
    os: String,
}

#[derive(Deserialize)]
struct Manifest {
    #[serde(default)]
    manifests: Vec<Blob>,
    config: Option<Blob>,
    #[serde(default)]
    layers: Vec<Blob>,
}

#[derive(Deserialize)]
struct Config {
    config: Option<Settings>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Settings {
    env: Option<Vec<String>>,
}

/// An image as its registry lists it.
pub struct Image {
    reference: Reference,
    /// How its registry wants a token to be asked for, when it wants one.
    challenge: Option<String>,
    token: Option<String>,
    layers: Vec<Blob>,
    /// What it sets for every command.
    pub env: Vec<(String, String)>,
}

fn architecture() -> &'static str {
    if cfg!(target_arch = "aarch64") { "arm64" } else { "amd64" }
}

fn plain(digest: &str) -> Result<&str> {
    digest.strip_prefix("sha256:").filter(|digest| digest.len() == 64).ok_or_else(|| anyhow!("its registry names a part of it in a way this worker does not know"))
}

impl Image {
    pub async fn find(image: &str) -> Result<Image> {
        let reference = Reference::parse(image).ok_or_else(|| anyhow!("{image} is not the name of an image"))?;
        let mut found = Image { reference, challenge: None, token: None, layers: Vec::new(), env: Vec::new() };
        found.read().await.with_context(|| format!("could not get the image {image}"))?;
        Ok(found)
    }

    fn request(&self, url: &str) -> RequestBuilder {
        let request = client().get(url);
        match &self.token {
            Some(token) => request.bearer_auth(token),
            None => request,
        }
    }

    /// Gets a token, which some registries let work for only a few minutes.
    async fn sign_in(&mut self) -> Result<()> {
        let Some(challenge) = &self.challenge else { return Ok(()) };
        let realm = said(challenge, "realm").filter(|_| challenge.starts_with("Bearer ")).ok_or_else(|| anyhow!("its registry wants a login, which a device cannot give"))?;
        let scope = format!("repository:{}:pull", self.reference.repository);
        let query = [("service", said(challenge, "service").unwrap_or_default()), ("scope", &scope)];
        let answer = client().get(realm).query(&query).timeout(QUICK).send().await?;
        if !answer.status().is_success() {
            bail!("its registry does not give it without a login ({})", answer.status());
        }
        let given: Token = answer.json().await?;
        self.token = given.token.or(given.access_token);
        Ok(())
    }

    async fn manifest(&mut self, version: &str) -> Result<Manifest> {
        let url = self.reference.url("manifests", version);
        let ask = |image: &Image| image.request(&url).header(ACCEPT, KINDS).timeout(QUICK).send();
        let mut answer = ask(self).await?;
        if answer.status() == StatusCode::UNAUTHORIZED && self.token.is_none() {
            self.challenge = answer.headers().get(WWW_AUTHENTICATE).and_then(|value| value.to_str().ok()).map(str::to_owned);
            self.sign_in().await?;
            answer = ask(self).await?;
        }
        if !answer.status().is_success() {
            bail!("its registry answered {}", answer.status());
        }
        let bytes = answer.bytes().await?;
        if version.starts_with("sha256:") && hex(&Sha256::digest(&bytes)) != plain(version)? {
            bail!("its registry gave another image than it was asked for");
        }
        Ok(serde_json::from_slice(&bytes)?)
    }

    async fn read(&mut self) -> Result<()> {
        let mut manifest = self.manifest(&self.reference.version.clone()).await?;
        if !manifest.manifests.is_empty() {
            let fits = |blob: &&Blob| blob.platform.as_ref().is_some_and(|platform| platform.os == "linux" && platform.architecture == architecture());
            let own = manifest.manifests.iter().find(fits).ok_or_else(|| anyhow!("there is none for {} processors", architecture()))?.digest.clone();
            manifest = self.manifest(&own).await?;
        }
        let config = manifest.config.ok_or_else(|| anyhow!("its registry does not say what is in it"))?;
        let folder = tempfile::tempdir()?;
        let file = folder.path().join("config");
        self.fetch(&config, &file, QUICK).await?;
        let config: Config = serde_json::from_slice(&std::fs::read(file)?)?;
        let set = config.config.and_then(|config| config.env).unwrap_or_default();
        self.env = set.iter().filter_map(|line| line.split_once('=')).map(|(name, value)| (name.to_owned(), value.to_owned())).collect();
        self.layers = manifest.layers;
        Ok(())
    }

    async fn fetch(&self, blob: &Blob, to: &Path, limit: Duration) -> Result<()> {
        fetch(self.request(&self.reference.url("blobs", &blob.digest)), plain(&blob.digest)?, to, limit).await.map_err(anyhow::Error::msg)
    }

    pub fn layers(&self) -> usize {
        self.layers.len()
    }

    /// Gets one layer into this file and gives the tar archive that is in it.
    pub async fn layer(&mut self, number: usize, file: &Path) -> Result<Box<dyn std::io::Read + Send>> {
        self.sign_in().await?;
        let layer = &self.layers[number];
        self.fetch(layer, file, LAYER).await.with_context(|| format!("could not download layer {} of the image", number + 1))?;
        let read = std::io::BufReader::new(std::fs::File::open(file)?);
        match layer.media_type.as_str() {
            kind if kind.ends_with("gzip") => Ok(Box::new(flate2::bufread::MultiGzDecoder::new(read))),
            kind if kind.ends_with("tar") => Ok(Box::new(read)),
            kind => bail!("a layer of the image is packed as {kind}, which this worker cannot read"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_is_named_as_for_docker() {
        let read = |image: &str| Reference::parse(image).map(|found| found.url("manifests", &found.version));
        assert_eq!(read("node:22-trixie-slim").unwrap(), "https://registry-1.docker.io/v2/library/node/manifests/22-trixie-slim");
        assert_eq!(read("team/android").unwrap(), "https://registry-1.docker.io/v2/team/android/manifests/latest");
        assert_eq!(read("docker.io/team/android:3").unwrap(), "https://registry-1.docker.io/v2/team/android/manifests/3");
        assert_eq!(read("ghcr.io/a/b/c:1@sha256:ab").unwrap(), "https://ghcr.io/v2/a/b/c/manifests/sha256:ab");
        assert_eq!(read("localhost:5000/x").unwrap(), "http://localhost:5000/v2/x/manifests/latest");
        for wrong in ["", "a b", "x/../../y", "node:", "node?x=1"] {
            assert_eq!(read(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_registry_says_where_to_get_a_token() {
        let challenge = r#"Bearer realm="https://auth.docker.io/token",service="registry.docker.io",scope="repository:library/node:pull""#;
        assert_eq!((said(challenge, "realm"), said(challenge, "service")), (Some("https://auth.docker.io/token"), Some("registry.docker.io")));
        assert_eq!(said("Basic", "realm"), None);
    }
}
