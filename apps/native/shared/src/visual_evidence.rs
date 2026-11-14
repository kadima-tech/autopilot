//! A completed run's visual evidence, the port of
//! `packages/contracts/src/visual-evidence.ts` the PM report card and the
//! board card read.
//!
//! The server decides whether a change was visual and writes the sentence;
//! this module only reads the record leniently and pairs it with the run's
//! screenshots, so the report and the task say the same thing.

use crate::de::text_at;
use crate::images::{image_outputs, AttachmentRef};
use crate::present::Tone;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// `VisualEvidence`: the decision's status and its one-sentence wording.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VisualEvidenceView {
    /// `attached`, `missing`, `not_visual` or `no_changes`.
    pub status: String,
    pub text: String,
}

impl VisualEvidenceView {
    /// A recorded decision, or `None` when absent or unreadable.
    pub fn from_value(value: Option<&Value>) -> Option<Self> {
        let value = value.filter(|value| value.is_object())?;
        let view = Self {
            status: text_at(value, "status"),
            text: text_at(value, "text").trim().to_owned(),
        };
        (!view.status.is_empty() && !view.text.is_empty()).then_some(view)
    }

    /// A visual change that arrived without a screenshot.
    pub fn missing(&self) -> bool {
        self.status == "missing"
    }

    /// Missing evidence is a warning; every other outcome is a quiet note.
    pub fn tone(&self) -> Tone {
        if self.missing() {
            Tone::Amber
        } else {
            Tone::Faint
        }
    }
}

/// Serde reader for a `resultVisualEvidence` / `visualEvidence` field.
pub fn de_visual_evidence<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<VisualEvidenceView>, D::Error> {
    Ok(VisualEvidenceView::from_value(Some(&Value::deserialize(
        deserializer,
    )?)))
}

/// Serde reader for an `ImageOutput[]` field (`resultImages`, `images`).
pub fn de_image_outputs<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<AttachmentRef>, D::Error> {
    Ok(image_outputs(Some(&Value::deserialize(deserializer)?)))
}

/// What a completed run left to look at: its screenshots and, when it
/// recorded one, the visual-evidence decision.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunVisuals {
    pub images: Vec<AttachmentRef>,
    pub evidence: Option<VisualEvidenceView>,
}

impl RunVisuals {
    /// Nothing to show: no screenshot and no missing-evidence warning.
    /// A non-visual or no-change decision stays off the card on purpose.
    pub fn is_quiet(&self) -> bool {
        self.images.is_empty()
            && !self
                .evidence
                .as_ref()
                .is_some_and(VisualEvidenceView::missing)
    }

    /// The line under the screenshots: "+N more" when the card shows one of
    /// several, else the missing-evidence warning, else nothing.
    pub fn note(&self, shown: usize) -> Option<(Tone, String)> {
        let hidden = self.images.len().saturating_sub(shown);
        if hidden > 0 {
            return Some((Tone::Faint, format!("+{hidden} more")));
        }
        self.evidence
            .as_ref()
            .filter(|evidence| evidence.missing())
            .map(|evidence| (evidence.tone(), evidence.text.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn shot(id: &str) -> Value {
        json!({ "id": id, "name": "after.png", "mimeType": "image/png", "size": 10, "caption": "After" })
    }

    #[test]
    fn a_recorded_decision_reads_with_its_wording() {
        let view = VisualEvidenceView::from_value(Some(&json!({
            "status": "missing",
            "visual": true,
            "text": "Visual evidence missing: no screenshot was captured.",
        })))
        .unwrap();
        assert!(view.missing());
        assert_eq!(view.tone(), Tone::Amber);
        assert_eq!(
            view.text,
            "Visual evidence missing: no screenshot was captured."
        );
    }

    #[test]
    fn an_absent_or_partial_decision_is_none() {
        assert_eq!(VisualEvidenceView::from_value(None), None);
        assert_eq!(VisualEvidenceView::from_value(Some(&Value::Null)), None);
        assert_eq!(
            VisualEvidenceView::from_value(Some(&json!({ "status": "attached" }))),
            None
        );
    }

    #[test]
    fn a_card_shows_screenshots_or_missing_evidence_and_stays_quiet_otherwise() {
        let attached = RunVisuals {
            images: image_outputs(Some(&json!([shot("a"), shot("b"), shot("a")]))),
            evidence: VisualEvidenceView::from_value(Some(
                &json!({ "status": "attached", "text": "Visual change." }),
            )),
        };
        assert_eq!(attached.images.len(), 2);
        assert!(!attached.is_quiet());
        assert_eq!(attached.note(1), Some((Tone::Faint, "+1 more".to_owned())));
        assert_eq!(attached.note(2), None);

        let missing = RunVisuals {
            images: vec![],
            evidence: VisualEvidenceView::from_value(Some(
                &json!({ "status": "missing", "text": "Visual evidence missing." }),
            )),
        };
        assert!(!missing.is_quiet());
        assert_eq!(
            missing.note(1),
            Some((Tone::Amber, "Visual evidence missing.".to_owned()))
        );

        let not_visual = RunVisuals {
            images: vec![],
            evidence: VisualEvidenceView::from_value(Some(
                &json!({ "status": "not_visual", "text": "Not a visual change." }),
            )),
        };
        assert!(not_visual.is_quiet());
        assert!(RunVisuals::default().is_quiet());
    }
}
