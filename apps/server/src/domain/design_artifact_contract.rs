//! The output contract appended to a design turn's objective. Port of
//! `apps/plugin-host/src/domain/design-artifact-contract.ts`.

use autopilot_contracts::design_review::DesignStage;
use autopilot_contracts::js;
use serde_json::{json, Value};

/// Only an html-prototype spec is HTML; every other stage writes markdown.
pub fn expected_artifact_format(stage: DesignStage, mode: &str) -> &'static str {
    if stage == DesignStage::Spec && mode == "html-prototype" { "html" } else { "markdown" }
}

fn impact() -> Value {
    json!({
        "reuse": ["<component, token or convention named in the grounding pack>"],
        "change": ["<existing element this changes>"],
        "add": [],
    })
}

fn annotation(id: &str, target: &str, note: &str) -> Value {
    json!({ "id": id, "target": target, "note": note })
}

/// A filled-in example of the JSON a stage must write.
fn design_artifact_template(stage: DesignStage, format: &str) -> Value {
    let mut base = json!({
        "kind": stage.as_str(),
        "format": format,
        "title": "<short title>",
        "body": if format == "html" { "<!doctype html><html>…self-contained prototype…</html>" } else { "<the full stage write-up in markdown>" },
    });
    if stage == DesignStage::Directions {
        base["directions"] = json!([{
            "id": "d1",
            "name": "<direction name>",
            "summary": "<one-sentence premise>",
            "tradeoffs": ["<tradeoff>", "<tradeoff>"],
            "bestFor": "<the user or situation this fits best>",
            "impact": impact(),
        }]);
        base["options"] = json!([{
            "id": "d1",
            "name": "<same name as the direction>",
            "summary": "<one sentence>",
            "html": "<!doctype html><html>…self-contained preview…</html>",
            "annotations": [annotation("a1", "<element or region>", "<what it does and why>")],
            "impact": impact(),
        }]);
        return base;
    }
    if format == "html" {
        base["annotations"] = json!([
            annotation("flow", "<screen or region>", "<layout and interaction>"),
            annotation("states", "<screen or region>", "<empty, loading, error and long-content behaviour>"),
            annotation("acceptance", "<screen or region>", "<testable acceptance criteria>"),
        ]);
    }
    base
}

/// `designOutputContract`: an exact template first, then the rules a template cannot show.
pub fn design_output_contract(stage: DesignStage, format: &str) -> String {
    let mut rules = vec![
        format!(
            "Write design-artifact.json in your scratch directory with exactly this shape. Replace every <placeholder>; keep every key. kind must be \"{}\" and format must be \"{format}\".",
            stage.as_str()
        ),
        js::stringify_pretty(&design_artifact_template(stage, format)),
        "Before you stop, re-read design-artifact.json and check it against this list:".into(),
        "- title and body are non-empty strings.".into(),
    ];
    if stage == DesignStage::Directions {
        rules.extend([
            "- Every direction has id, name, summary, tradeoffs (a list of strings, never one string), bestFor and impact.".to_string(),
            "- options has one entry per direction with the same id, a name, a summary and a self-contained HTML preview in html. Previews differ in layout and interaction, not just colour.".into(),
            "- Every impact has reuse, change and add lists. reuse names must appear in the grounding pack. A non-empty add needs newPatternJustification saying why the existing patterns are insufficient.".into(),
            "- annotations, on an option or at the top level, is a list of { id, target, note } strings, never an object keyed by section.".into(),
            "- The comparison and recommendation go in body.".into(),
        ]);
    } else if format == "html" {
        rules.extend([
            "- body is the self-contained HTML prototype. When the reviewer picked a visual option, start from its html.".to_string(),
            "- annotations is a non-empty list of { id, target, note } strings, never an object keyed by section. It carries the written spec: flow, states, accessibility and acceptance criteria.".into(),
        ]);
    } else {
        rules.push("- body holds the whole write-up in markdown; there are no other required keys.".into());
    }
    rules.push("- Do not write grounding or currentState: the platform attaches them from the grounding pack.".into());
    rules.push("Only when you need the reviewer's decision before you can produce this stage, write the questions object the platform rules describe instead of this artifact.".into());
    rules.join("\n")
}
