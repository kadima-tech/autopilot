//! Design proposal previews: the view model the full-screen viewer and the
//! gallery show (a port of `DesignProposalViewer`'s `DesignProposal`), the
//! document an HTML preview loads, and the preview's navigation policy.

use super::{DesignAnnotation, DesignImage, DesignOption, DesignVersion};

/// The policy the web's sandboxed frames prepend (`designPreviewDocument`):
/// inline scripts and styles run, nothing reaches the network.
pub const PREVIEW_POLICY: &str = "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src data: blob:; style-src 'unsafe-inline'; script-src 'unsafe-inline'; font-src data:; connect-src 'none'; form-action 'none'; base-uri 'none'\">";

/// The document an HTML preview loads: the agent's HTML behind the policy.
pub fn preview_document(body: &str) -> String {
    format!("{PREVIEW_POLICY}{body}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProposalFormat {
    Markdown,
    Html,
    Image,
}

impl ProposalFormat {
    fn parse(format: &str) -> Option<Self> {
        match format {
            "markdown" => Some(Self::Markdown),
            "html" => Some(Self::Html),
            "image" => Some(Self::Image),
            _ => None,
        }
    }

    /// `DESIGN_PROPOSAL_FORMAT_LABELS`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Markdown => "Annotated spec",
            Self::Html => "Interactive HTML prototype",
            Self::Image => "Generated image",
        }
    }

    /// The viewer footer's hint.
    pub fn hint(self) -> &'static str {
        match self {
            Self::Html => "Scroll and interact inside the prototype",
            Self::Image => "Zoom or scroll to inspect the image",
            Self::Markdown => "Scroll to read the full artifact",
        }
    }
}

/// One proposal as the full-screen viewer shows it. Opening one never
/// writes to the review.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Proposal {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub format: Option<ProposalFormat>,
    pub html: Option<String>,
    pub body: Option<String>,
    pub annotations: Vec<DesignAnnotation>,
    pub image: Option<DesignImage>,
}

fn present(text: Option<&str>) -> Option<String> {
    text.filter(|text| !text.trim().is_empty())
        .map(str::to_owned)
}

impl Proposal {
    /// `designProposalFromOption`.
    pub fn from_option(option: &DesignOption) -> Self {
        let html = present(option.html.as_deref());
        Self {
            id: option.id.clone(),
            name: option.name.clone(),
            summary: option.summary.clone(),
            format: Some(if html.is_some() {
                ProposalFormat::Html
            } else {
                ProposalFormat::Markdown
            }),
            html,
            body: present(option.body.as_deref()),
            annotations: Vec::new(),
            image: None,
        }
    }

    /// `designProposalFromVersion`.
    pub fn from_version(version: &DesignVersion) -> Self {
        let artifact = &version.artifact;
        let format = ProposalFormat::parse(&artifact.format);
        let html = format == Some(ProposalFormat::Html);
        Self {
            id: version.id.clone(),
            name: artifact.title.clone(),
            summary: format!(
                "v{} · {}",
                version.version,
                version.status.replace('_', " ")
            ),
            format,
            html: html.then(|| artifact.body.clone()),
            body: (!html).then(|| artifact.body.clone()),
            annotations: artifact.annotations.clone(),
            image: artifact.image.clone(),
        }
    }

    /// `proposalFormat`: the declared format, else what the proposal carries.
    pub fn format(&self) -> ProposalFormat {
        if let Some(format) = self.format {
            return format;
        }
        if self.html.is_some() {
            ProposalFormat::Html
        } else if self.image.is_some() {
            ProposalFormat::Image
        } else {
            ProposalFormat::Markdown
        }
    }

    /// The image to show, when the artifact is an image that has a file.
    pub fn image_url(&self) -> Option<&str> {
        self.image
            .as_ref()
            .filter(|image| image.available)
            .and_then(|image| image.url.as_deref())
            .filter(|url| !url.trim().is_empty())
    }
}

/// Where an image artifact's bytes come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageSource {
    /// A path on the control plane (`/api/attachments/…`), read with the
    /// client's token.
    Api(String),
    /// An absolute URL, read without credentials.
    Remote(String),
}

pub fn image_source(url: &str) -> Option<ImageSource> {
    let url = url.trim();
    if url.starts_with('/') && !url.starts_with("//") {
        Some(ImageSource::Api(url.to_owned()))
    } else if url.starts_with("https://") || url.starts_with("http://") {
        Some(ImageSource::Remote(url.to_owned()))
    } else {
        None
    }
}

/// The image type of `bytes`, by signature.
pub fn image_kind(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        let head = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]);
        head.contains("<svg").then_some("svg")
    }
}

/// What a navigation inside a preview does. The preview is a document the
/// agent wrote, so it never navigates away: an activated web link opens in
/// the system browser, as a reviewer expects, and anything else is dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviewNavigation {
    Allow,
    OpenExternally(String),
    Cancel,
}

/// `url` is the request's URL; `link` is a user's link click (or a
/// `target=_blank` open, which has no target frame).
pub fn preview_navigation(url: &str, link: bool) -> PreviewNavigation {
    let lower = url.trim().to_ascii_lowercase();
    if lower.is_empty() || lower.starts_with("about:") {
        return PreviewNavigation::Allow;
    }
    let external = ["https://", "http://", "mailto:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme));
    if link && external {
        PreviewNavigation::OpenExternally(url.trim().to_owned())
    } else {
        PreviewNavigation::Cancel
    }
}

/// The neighbour of `index` in a gallery of `len`, if there is one.
pub fn neighbour(index: usize, len: usize, forward: bool) -> Option<usize> {
    if forward {
        (index + 1 < len).then_some(index + 1)
    } else {
        index.checked_sub(1).filter(|_| index < len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn version(artifact: serde_json::Value) -> DesignVersion {
        DesignVersion {
            id: "v1".into(),
            stage: "spec".into(),
            version: 2,
            status: "ready_for_review".into(),
            artifact: serde_json::from_value(artifact).unwrap(),
            ..Default::default()
        }
    }

    #[test]
    fn the_document_puts_the_web_policy_first() {
        let doc = preview_document("<p>Hi</p>");
        assert!(doc.starts_with("<meta http-equiv=\"Content-Security-Policy\""));
        assert!(doc.contains("connect-src 'none'"));
        assert!(doc.ends_with("<p>Hi</p>"));
    }

    #[test]
    fn options_become_html_or_written_proposals() {
        let html = DesignOption {
            id: "a".into(),
            name: "Alpha".into(),
            summary: "One".into(),
            html: Some("<p>x</p>".into()),
            body: None,
        };
        let proposal = Proposal::from_option(&html);
        assert_eq!(proposal.format(), ProposalFormat::Html);
        assert_eq!(proposal.html.as_deref(), Some("<p>x</p>"));
        let written = DesignOption {
            html: Some("  ".into()),
            body: Some("words".into()),
            ..html
        };
        let proposal = Proposal::from_option(&written);
        assert_eq!(proposal.format(), ProposalFormat::Markdown);
        assert_eq!(proposal.html, None);
        assert_eq!(proposal.body.as_deref(), Some("words"));
    }

    #[test]
    fn versions_carry_their_format_annotations_and_image() {
        let spec = Proposal::from_version(&version(json!({
            "format": "html", "title": "Spec", "body": "<main/>",
            "annotations": [{ "id": "A1", "target": "nav", "note": "n" }]
        })));
        assert_eq!(spec.format(), ProposalFormat::Html);
        assert_eq!(spec.summary, "v2 · ready for review");
        assert_eq!(spec.html.as_deref(), Some("<main/>"));
        assert_eq!(spec.body, None);
        assert_eq!(spec.annotations.len(), 1);

        let image = Proposal::from_version(&version(json!({
            "format": "image", "title": "Render", "body": "notes",
            "image": { "url": "/api/attachments/x", "available": true, "alt": "A" }
        })));
        assert_eq!(image.format(), ProposalFormat::Image);
        assert_eq!(image.image_url(), Some("/api/attachments/x"));
        assert_eq!(image.body.as_deref(), Some("notes"));

        let missing = Proposal::from_version(&version(json!({
            "format": "image", "image": { "url": null, "available": false }
        })));
        assert_eq!(missing.image_url(), None);
        assert_eq!(ProposalFormat::Image.label(), "Generated image");
        assert_eq!(
            ProposalFormat::Html.hint(),
            "Scroll and interact inside the prototype"
        );
    }

    #[test]
    fn images_resolve_against_the_api_or_stand_alone() {
        assert_eq!(
            image_source("/api/attachments/a%20b"),
            Some(ImageSource::Api("/api/attachments/a%20b".into()))
        );
        assert_eq!(
            image_source("https://cdn.example/x.png"),
            Some(ImageSource::Remote("https://cdn.example/x.png".into()))
        );
        assert_eq!(image_source("//cdn.example/x.png"), None);
        assert_eq!(image_source("javascript:alert(1)"), None);
        assert_eq!(image_kind(b"\x89PNG\r\n\x1a\nrest"), Some("png"));
        assert_eq!(image_kind(&[0xff, 0xd8, 0xff, 0xe0]), Some("jpeg"));
        assert_eq!(image_kind(b"RIFF\0\0\0\0WEBPVP8 "), Some("webp"));
        assert_eq!(image_kind(b"<?xml?><svg xmlns=''/>"), Some("svg"));
        assert_eq!(image_kind(b"plain"), None);
    }

    #[test]
    fn previews_never_navigate_away() {
        assert_eq!(
            preview_navigation("about:blank", false),
            PreviewNavigation::Allow
        );
        assert_eq!(
            preview_navigation("about:blank#pricing", true),
            PreviewNavigation::Allow
        );
        assert_eq!(
            preview_navigation("https://example.com/a", true),
            PreviewNavigation::OpenExternally("https://example.com/a".into())
        );
        assert_eq!(
            preview_navigation("mailto:a@b.c", true),
            PreviewNavigation::OpenExternally("mailto:a@b.c".into())
        );
        assert_eq!(
            preview_navigation("https://example.com/a", false),
            PreviewNavigation::Cancel
        );
        assert_eq!(
            preview_navigation("file:///etc/passwd", true),
            PreviewNavigation::Cancel
        );
        assert_eq!(
            preview_navigation("javascript:alert(1)", true),
            PreviewNavigation::Cancel
        );
    }

    #[test]
    fn the_gallery_steps_without_wrapping() {
        assert_eq!(neighbour(0, 4, true), Some(1));
        assert_eq!(neighbour(3, 4, true), None);
        assert_eq!(neighbour(0, 4, false), None);
        assert_eq!(neighbour(2, 4, false), Some(1));
        assert_eq!(neighbour(0, 0, true), None);
    }
}
