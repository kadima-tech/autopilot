//! The server decides whether a change was visual and writes the sentence; this only reads it leniently.

use crate::de::text_at;
use crate::images::{image_outputs, AttachmentRef};
use crate::present::Tone;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VisualEvidenceView {
    /// `attached`, `missing`, `not_visual` or `no_changes`.
    pub status: String,
    pub text: String,
}

impl VisualEvidenceView {
    pub fn from_value(value: Option<&Value>) -> Option<Self> {
        let value = value.filter(|value| value.is_object())?;
        let view = Self {
            status: text_at(value, "status"),
            text: text_at(value, "text").trim().to_owned(),
        };
        (!view.status.is_empty() && !view.text.is_empty()).then_some(view)
    }

    pub fn missing(&self) -> bool {
        self.status == "missing"
    }

    pub fn tone(&self) -> Tone {
        if self.missing() {
            Tone::Amber
        } else {
            Tone::Faint
        }
    }
}

pub fn de_visual_evidence<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<VisualEvidenceView>, D::Error> {
    Ok(VisualEvidenceView::from_value(Some(&Value::deserialize(
        deserializer,
    )?)))
}

pub fn de_image_outputs<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<AttachmentRef>, D::Error> {
    Ok(image_outputs(Some(&Value::deserialize(deserializer)?)))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunVisuals {
    pub images: Vec<AttachmentRef>,
    pub evidence: Option<VisualEvidenceView>,
}

impl RunVisuals {
    /// A non-visual or no-change decision stays off the card on purpose.
    pub fn is_quiet(&self) -> bool {
        self.images.is_empty()
            && !self
                .evidence
                .as_ref()
                .is_some_and(VisualEvidenceView::missing)
    }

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
