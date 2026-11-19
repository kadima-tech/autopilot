//! Whether a finished run owes the user a screenshot, and whether it delivered
//! (`visual-evidence.ts`). The API records the decision on `run.completed`;
//! the PM report and the task read that record instead of re-deciding.

use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;

use crate::contract;

#[contract]
pub enum VisualEvidenceStatus {
    /// A visual change with at least one screenshot attached.
    Attached,
    /// A visual change without a screenshot: the evidence is missing.
    Missing,
    /// The change has no user-visible effect; no screenshot is expected.
    NotVisual,
    /// The run changed nothing; nothing is attached.
    NoChanges,
}

#[contract]
pub struct VisualEvidence {
    pub status: VisualEvidenceStatus,
    pub visual: bool,
    /// Changed paths that made the change visual (bounded), for the record.
    #[contract(default)]
    pub visual_paths: Vec<String>,
    /// Screenshots attached to the run.
    #[contract(nonnegative, default)]
    pub images: i64,
    /// Why capture was not possible, as the agent reported it.
    #[contract(default)]
    pub capture_note: String,
    /// The outcome as one sentence, shown on the report and the task.
    pub text: String,
}

/// How many visual paths a record keeps.
const MAX_VISUAL_PATHS: usize = 5;
/// Longest capture-failure note kept on the record.
pub const MAX_CAPTURE_NOTE: usize = 300;

const VISUAL_EXTENSIONS: &[&str] = &[
    "css", "scss", "sass", "less", "styl", "html", "htm", "vue", "svelte", "jsx", "tsx", "astro", "svg", "png", "jpg",
    "jpeg", "gif", "webp", "avif", "ico", "woff", "woff2", "ttf", "otf", "xib", "storyboard",
];

const VISUAL_SEGMENTS: &[&str] = &[
    "ui", "board", "chat", "present", "editor", "canvas", "sidebar", "dialog", "components", "component", "views", "view",
    "pages", "screens", "screen", "widgets", "layouts", "layout", "templates", "styles", "theme", "themes", "assets",
    "public",
];

fn patterns() -> &'static [Regex; 4] {
    static PATTERNS: OnceLock<[Regex; 4]> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        [
            Regex::new(r"(?i)\.(md|mdx|txt|rst|adoc)$").unwrap(),
            Regex::new(r"(?i)(^|[.-])(test|spec|stories|snap)\.[^.]+$").unwrap(),
            Regex::new(r"^(package-lock\.json|pnpm-lock\.yaml|yarn\.lock|Cargo\.lock|bun\.lockb?)$").unwrap(),
            Regex::new(r"(?i)^(docs?|tests?|__tests__|__snapshots__|fixtures|e2e|\.github)$").unwrap(),
        ]
    })
}

/// Paths that never change what the user sees, even inside a visual directory.
fn excluded(path: &str, segments: &[&str], file: &str) -> bool {
    let [docs, tests, locks, dirs] = patterns();
    docs.is_match(file)
        || tests.is_match(file)
        || file.ends_with(".snap")
        || locks.is_match(file)
        || segments.iter().any(|segment| dirs.is_match(segment))
        || path.starts_with('.')
}

/// True when a changed path plausibly alters a user-visible surface.
pub fn is_visual_path(path: &str) -> bool {
    let normalized = crate::js::trim(path).replace('\\', "/");
    if normalized.is_empty() {
        return false;
    }
    let segments: Vec<&str> = normalized.split('/').filter(|segment| !segment.is_empty()).collect();
    let file = segments.last().copied().unwrap_or_default();
    let dirs = &segments[..segments.len().saturating_sub(1)];
    if excluded(&normalized, dirs, file) {
        return false;
    }
    let extension = file.rsplit_once('.').map(|(_, ext)| ext.to_lowercase()).unwrap_or_default();
    if VISUAL_EXTENSIONS.contains(&extension.as_str()) {
        return true;
    }
    // The native app's crates draw the product. `shared` is the pure rules and
    // payload layer, not a surface.
    if normalized.starts_with("apps/native/") && !normalized.starts_with("apps/native/shared/") {
        return true;
    }
    dirs.iter().any(|segment| VISUAL_SEGMENTS.contains(&segment.to_lowercase().as_str()))
}

fn plural(count: i64, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// Decide and word a finished run's visual evidence.
pub fn visual_evidence_for(changed_paths: &[String], images: f64, capture_note: Option<&str>) -> VisualEvidence {
    let mut paths: Vec<String> = Vec::new();
    for path in changed_paths {
        let path = crate::js::trim(path);
        if !path.is_empty() && !paths.iter().any(|seen| seen == path) {
            paths.push(path.to_string());
        }
    }
    let images = images.floor().max(0.0) as i64;
    let capture_note = crate::js::truncate(crate::js::trim(capture_note.unwrap_or_default()), MAX_CAPTURE_NOTE);
    if paths.is_empty() {
        return VisualEvidence {
            status: VisualEvidenceStatus::NoChanges,
            visual: false,
            visual_paths: Vec::new(),
            images: 0,
            capture_note: String::new(),
            text: "No changes, so no screenshot is attached.".to_string(),
        };
    }
    let visual_paths: Vec<String> = paths.iter().filter(|path| is_visual_path(path)).take(MAX_VISUAL_PATHS).cloned().collect();
    if images > 0 {
        return VisualEvidence {
            status: VisualEvidenceStatus::Attached,
            visual: true,
            visual_paths,
            images,
            capture_note: String::new(),
            text: format!("Visual change: {} of the result attached.", plural(images, "screenshot")),
        };
    }
    if visual_paths.is_empty() {
        return VisualEvidence {
            status: VisualEvidenceStatus::NotVisual,
            visual: false,
            visual_paths: Vec::new(),
            images: 0,
            capture_note: String::new(),
            text: "Not a visual change, so no screenshot was expected.".to_string(),
        };
    }
    let reason = if capture_note.is_empty() {
        String::new()
    } else {
        format!(" ({})", capture_note.trim_end_matches(|ch: char| ch == '.' || crate::js::is_whitespace(ch)))
    };
    VisualEvidence {
        status: VisualEvidenceStatus::Missing,
        visual: true,
        visual_paths,
        images: 0,
        capture_note,
        text: format!(
            "Visual evidence missing: this change affects a user-visible surface, but no screenshot was captured{reason}."
        ),
    }
}

/// Read a recorded decision from an untrusted payload.
pub fn parse_visual_evidence(value: &Value) -> Option<VisualEvidence> {
    crate::parse_opt(value)
}

/// Longest caption the image tool and the run capture keep.
pub const MAX_IMAGE_CAPTION: usize = 300;

/// The caption that makes a run screenshot inspectable: what surface it shows,
/// at which viewport, and how it was captured (`screenshotCaption`).
pub fn screenshot_caption(input: &[&str]) -> String {
    let parts: Vec<&str> = input.iter().map(|part| part.trim()).filter(|part| !part.is_empty()).collect();
    crate::js::truncate(&parts.join(" · "), MAX_IMAGE_CAPTION)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visual_paths_follow_the_heuristic() {
        assert!(is_visual_path("src/components/Button.ts"));
        assert!(is_visual_path("apps/native/plugins/planning/src/board/card.rs"));
        assert!(is_visual_path("apps/native/engineering/src/host/data.rs"));
        assert!(!is_visual_path("apps/native/shared/src/pm_report.rs"));
        assert!(is_visual_path("app/styles.css"));
        assert!(!is_visual_path("src/components/Button.test.tsx"));
        assert!(!is_visual_path("docs/ui/readme.md"));
        assert!(!is_visual_path(".github/ui/x.tsx"));
        assert!(!is_visual_path("pnpm-lock.yaml"));
    }

    #[test]
    fn missing_evidence_quotes_the_capture_note() {
        let evidence = visual_evidence_for(&["src/pages/home.tsx".into()], 0.0, Some(" headless runner. "));
        assert_eq!(evidence.status, VisualEvidenceStatus::Missing);
        assert!(evidence.text.ends_with("no screenshot was captured (headless runner)."));
        assert_eq!(visual_evidence_for(&[], 3.0, None).status, VisualEvidenceStatus::NoChanges);
        assert_eq!(visual_evidence_for(&["a.rs".into()], 2.0, None).text, "Visual change: 2 screenshots of the result attached.");
    }

    #[test]
    fn screenshot_captions_state_the_surface_viewport_and_path() {
        assert_eq!(
            screenshot_caption(&["Workstream activity", "900×1200", "own-window capture"]),
            "Workstream activity · 900×1200 · own-window capture"
        );
        assert_eq!(screenshot_caption(&["", " Checkout ", "", "fixture"]), "Checkout · fixture");
        assert_eq!(screenshot_caption(&[]), "");
    }
}
