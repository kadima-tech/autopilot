//! The built-in artifacts the stage engine compiles itself: the spec a
//! picked design is turned into, and the handoff a pinned spec becomes. Port
//! of `compileDesignArtifact` (its `spec` stage) and `compileDesignHandoff` in
//! `apps/plugin-host/src/domain/design-artifacts.ts`. The built-in Brief, Critique and
//! Directions compilers are not ported: every stage that reaches them runs on
//! a harness through the design turn instead (`design_stage::run_design_stage`
//! compiles only a spec without an agent).

use std::collections::HashSet;
use std::sync::LazyLock;

use autopilot_contracts::design_review::{DesignOutputMode, DesignSkillPack, DesignStage};
use autopilot_contracts::js;
use regex::Regex;
use serde_json::{json, Value};

use crate::domain::design_artifact_contract::expected_artifact_format;

/// `DesignStageContext`: what one stage is compiled from. Versions and
/// directions are the stored JSON the TypeScript read model holds.
pub struct StageContext<'a> {
    pub review: &'a Value,
    pub pack: Option<&'a DesignSkillPack>,
    pub version_number: i64,
    pub prior_versions: &'a [Value],
    pub chosen_direction: Option<&'a Value>,
    pub grounding: &'a Value,
    pub prototype: bool,
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

pub fn mode_label(mode: &str) -> String {
    serde_json::from_value::<DesignOutputMode>(json!(mode)).map(DesignOutputMode::label).unwrap_or_else(|_| mode.to_string())
}

struct Section {
    heading: String,
    body: String,
}

fn extract_sections(markdown: &str) -> Vec<Section> {
    static HEADING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^#{1,6}\s+(.+?)\s*$").expect("pattern"));
    let normalized = markdown.replace("\r\n", "\n").replace('\r', "\n");
    let mut sections = Vec::new();
    let mut current: Option<(String, Vec<&str>)> = None;
    for line in normalized.split('\n') {
        if let Some(found) = HEADING.captures(line) {
            if let Some((heading, lines)) = current.take() {
                sections.push(Section { heading, body: js::trim(&lines.join("\n")).to_string() });
            }
            current = Some((js::trim(&found[1]).to_string(), Vec::new()));
            continue;
        }
        if let Some((_, lines)) = current.as_mut() {
            lines.push(line);
        }
    }
    if let Some((heading, lines)) = current {
        sections.push(Section { heading, body: js::trim(&lines.join("\n")).to_string() });
    }
    sections
}

fn section(sections: &[Section], needles: &[&str]) -> Option<String> {
    for needle in needles {
        let found = sections.iter().find(|entry| entry.heading.to_lowercase().contains(&needle.to_lowercase()));
        if let Some(found) = found.filter(|found| !js::trim(&found.body).is_empty()) {
            return Some(js::trim(&found.body).to_string());
        }
    }
    None
}

fn first_paragraph(markdown: &str) -> String {
    static BREAK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n\s*\n").expect("pattern"));
    BREAK.split(markdown).map(js::trim).find(|part| !part.is_empty()).unwrap_or_default().to_string()
}

fn truncate(text: &str, max: usize) -> String {
    let value = js::trim(text);
    if js::length(value) <= max {
        return value.to_string();
    }
    format!("{}…", js::slice(value, 0, max.saturating_sub(1)).trim_end_matches(js::is_whitespace))
}

fn escape_html(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

fn strings(value: &Value) -> Vec<&str> {
    value.as_array().into_iter().flatten().filter_map(Value::as_str).collect()
}

fn unique_strings<'a>(values: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for value in values {
        let trimmed = js::trim(value);
        if trimmed.is_empty() || !seen.insert(trimmed.to_lowercase()) {
            continue;
        }
        out.push(trimmed.to_string());
    }
    out
}

fn design_context<'a>(context: &'a StageContext<'_>) -> &'a Value {
    &context.review["designContext"]
}

fn grounding_reuse(context: &StageContext<'_>) -> Vec<String> {
    let components = context.grounding["components"].as_array().into_iter().flatten().take(8).filter_map(|component| component["name"].as_str());
    unique_strings(strings(&design_context(context)["patterns"]).into_iter().chain(components))
}

fn grounding_change(context: &StageContext<'_>) -> Vec<String> {
    let screens = strings(&design_context(context)["screens"]);
    if !screens.is_empty() {
        return unique_strings(screens);
    }
    match text(design_context(context), "route") {
        "" => Vec::new(),
        route => vec![route.to_string()],
    }
}

fn new_surface_justification(context: &StageContext<'_>, name: &str) -> String {
    let provenance = &context.grounding["provenance"];
    let reuse = grounding_reuse(context);
    let prefix = if reuse.is_empty() { String::new() } else { format!("It reuses {}. ", reuse.join(", ")) };
    if !provenance.is_object() {
        return format!("{prefix}No current-product commit was captured, so this addition cannot yet be justified against the existing product. Capture the missing evidence before G2.");
    }
    let repository = text(&provenance["repository"], "name");
    let short = text(provenance, "shortCommit");
    if context.grounding["provisional"] == true {
        let missing = context.grounding["missing"].as_array().map_or(0, Vec::len);
        return format!("{prefix}Grounding is provisional ({missing} item(s) missing), so this addition is not yet verified against {repository} at {short}.");
    }
    format!("{prefix}No existing component at {repository}@{short} provides {}, so the proposal adds this surface instead of inventing a parallel pattern.", name.to_lowercase())
}

fn direction_impact(context: &StageContext<'_>, direction: &Value) -> Value {
    let name = text(direction, "name");
    json!({
        "reuse": grounding_reuse(context),
        "change": grounding_change(context),
        "add": [name],
        "newPatternJustification": new_surface_justification(context, name),
    })
}

fn review_prefix(context: &StageContext<'_>) -> String {
    let intent = if text(context.review, "intent") == "iteration" { "Iteration" } else { "New feature" };
    let pack = match context.pack {
        Some(pack) => format!(" · pack: {}", pack.name),
        None => " · built-in prompts".into(),
    };
    format!("_{intent} · {}{pack} · version {}_", mode_label(text(context.review, "mode")), context.version_number)
}

/// The newest directions version for which `matches` holds.
fn latest_directions<'a>(context: &'a StageContext<'_>, matches: impl Fn(&Value) -> bool) -> Option<&'a Value> {
    context.prior_versions.iter().rev().find(|version| version["stage"] == "directions" && matches(&version["artifact"]))
}

fn chosen_direction(context: &StageContext<'_>) -> Result<Value, String> {
    if let Some(direction) = context.chosen_direction {
        return Ok(direction.clone());
    }
    latest_directions(context, |artifact| artifact["directions"].as_array().is_some_and(|list| !list.is_empty()))
        .and_then(|version| version["artifact"]["directions"].get(0))
        .cloned()
        .ok_or_else(|| "G2 must choose a direction before Spec can run".to_string())
}

fn spec_annotations(context: &StageContext<'_>, direction: &Value) -> Vec<Value> {
    let annotation = |id: &str, target: &str, note: String| json!({ "id": id, "target": target, "note": note });
    let feature = context.review["designForTaskId"].as_str().unwrap_or("the feature ticket");
    vec![
        annotation("A1", "Feature ticket", format!("Needs design on {feature} creates one linked design ticket on the same board.")),
        annotation("A2", "Design ticket", "Same statuses and columns as any ticket. Its stage and pending gate are shown on the card and detail.".into()),
        annotation("A3", "Stage rail", "Brief → Critique → Directions → Spec → Handoff, with G1/G2/G3 gate markers and version counts.".into()),
        annotation("A4", "Artifact panel", format!("Renders the {} for the selected stage/version.", mode_label(text(context.review, "mode")))),
        annotation("A5", "Gate bar", "Only the pending gate is actionable. Approved versions are labelled and immutable.".into()),
        annotation("A6", "G3 handoff", "Pins the spec, attaches it to the linked implementation ticket, marks the design ticket done and never starts a worker.".into()),
        annotation("A7", "Direction", format!("{} — {}", text(direction, "name"), text(direction, "summary"))),
    ]
}

fn acceptance_criteria(context: &StageContext<'_>) -> String {
    let sections = extract_sections(text(context.review, "brief"));
    if let Some(criteria) = section(&sections, &["success", "acceptance", "outcome", "goal"]) {
        return criteria;
    }
    [
        "- The project Design surface and a ticket entry resolve to one review record.",
        "- Stage order is enforced; no stage after a pending gate can produce an artifact.",
        "- Exactly three gates exist; approval is recorded once and rejection leaves the stage open.",
        "- Re-running a stage creates a new version and never edits an approved one.",
        "- Handoff uses the pinned G3 spec and creates exactly one planning ticket.",
        "- Unsupported output modes and packs are visibly unavailable with a reason.",
    ]
    .join("\n")
}

const SPEC_VISUAL_NOTE: &str =
    "The chosen design is a visual mock. It is handed to the implementing agent together with this spec and is the source of truth for layout, placement, labels and states.";

fn impact_lines(impact: &Value) -> Vec<String> {
    if !impact.is_object() {
        return Vec::new();
    }
    let group = |label: &str, key: &str| -> Vec<String> {
        let values = strings(&impact[key]);
        if values.is_empty() { Vec::new() } else { vec![format!("- **{label}:** {}", values.join("; "))] }
    };
    let mut lines = [group("Reuse", "reuse"), group("Change", "change"), group("Add", "add")].concat();
    if let Some(why) = impact["newPatternJustification"].as_str().filter(|why| !why.is_empty()) {
        lines.push(format!("- **Why a new pattern:** {why}"));
    }
    if lines.is_empty() {
        return lines;
    }
    [vec!["## Reuse, change, add".to_string(), String::new()], lines, vec![String::new()]].concat()
}

fn titled(title: &str, body: Option<&str>) -> Vec<String> {
    match body.map(js::trim).filter(|body| !body.is_empty()) {
        Some(body) => vec![format!("## {title}"), String::new(), body.to_string(), String::new()],
        None => Vec::new(),
    }
}

fn spec_markdown(context: &StageContext<'_>, direction: &Value, option: Option<&Value>) -> String {
    let brief = text(context.review, "brief");
    let sections = extract_sections(brief);
    let problem = section(&sections, &["problem", "context", "why"]).unwrap_or_else(|| first_paragraph(brief));
    let criteria = section(&sections, &["success", "acceptance", "outcome", "goal"]);
    let out_of_scope = section(&sections, &["non-goal", "not doing", "out of scope", "boundar"]);
    let surface = design_context(context);
    let mut existing: Vec<String> = strings(&surface["screens"]).iter().map(|screen| format!("- Screen: {screen}")).collect();
    existing.extend(strings(&surface["patterns"]).iter().map(|pattern| format!("- Pattern: {pattern}")));
    if let Some(route) = surface["route"].as_str().filter(|route| !route.is_empty()) {
        existing.push(format!("- Entry: `{route}`"));
    }
    if let Some(evidence) = surface["evidence"].as_str().filter(|evidence| !evidence.is_empty()) {
        existing.push(format!("- Evidence: {}", truncate(evidence, 1200)));
    }
    let option = option.filter(|option| option.is_object());
    let mut lines: Vec<String> = vec![
        format!("# Design spec — {}", text(context.review, "title")),
        String::new(),
        review_prefix(context),
        String::new(),
        format!("**Chosen design (G2):** {}", text(direction, "name")),
        String::new(),
        text(direction, "summary").to_string(),
        String::new(),
    ];
    if option.is_some_and(|option| option["html"].as_str().is_some_and(|html| !html.is_empty())) {
        lines.extend(["## Visual".to_string(), String::new(), SPEC_VISUAL_NOTE.into(), String::new()]);
    }
    lines.extend(titled("Design", option.and_then(|option| option["body"].as_str())));
    let annotations = option.and_then(|option| option["annotations"].as_array()).filter(|list| !list.is_empty());
    if let Some(annotations) = annotations {
        lines.extend(["## Annotations".to_string(), String::new()]);
        lines.extend(annotations.iter().map(|annotation| format!("- **{} · {}** — {}", text(annotation, "id"), text(annotation, "target"), text(annotation, "note"))));
        lines.push(String::new());
    }
    lines.extend(titled("Problem", Some(&problem)));
    if !existing.is_empty() {
        let heading = if text(context.review, "intent") == "iteration" { "## Existing surface this changes" } else { "## Existing patterns to reuse" };
        lines.extend([heading.to_string(), String::new()]);
        lines.extend(existing);
        lines.push(String::new());
    }
    let impact = option.map(|option| &option["impact"]).filter(|impact| impact.is_object()).unwrap_or(&direction["impact"]);
    lines.extend(impact_lines(impact));
    let tradeoffs = strings(&direction["tradeoffs"]);
    if !tradeoffs.is_empty() {
        lines.extend(["## Trade-offs accepted".to_string(), String::new()]);
        lines.extend(tradeoffs.iter().map(|tradeoff| format!("- {tradeoff}")));
        lines.push(String::new());
    }
    lines.extend(titled("Acceptance criteria", criteria.as_deref()));
    lines.extend(titled("Out of scope", out_of_scope.as_deref()));
    lines.join("\n").trim_end_matches(js::is_whitespace).to_string()
}

fn prototype_html(context: &StageContext<'_>, direction: &Value) -> String {
    let title = escape_html(text(context.review, "title"));
    let direction_name = escape_html(text(direction, "name"));
    let mode = escape_html(&mode_label(text(context.review, "mode")));
    let stages = ["Brief", "Critique", "Directions", "Spec", "Handoff"]
        .iter()
        .enumerate()
        .map(|(index, stage)| {
            format!(
                "<button class=\"stage\" data-target=\"{index}\" aria-selected=\"{}\"><span class=\"num\">{}</span>{stage}</button>",
                if index == 3 { "true" } else { "false" },
                index + 1
            )
        })
        .collect::<Vec<_>>()
        .join("\n    ");
    let annotations: String = spec_annotations(context, direction)
        .iter()
        .map(|annotation| {
            format!(
                "<li><strong>{} · {}</strong> — {}</li>",
                escape_html(text(annotation, "id")),
                escape_html(text(annotation, "target")),
                escape_html(text(annotation, "note"))
            )
        })
        .collect();
    let problem = escape_html(&truncate(&first_paragraph(text(context.review, "brief")), 700));
    let project = escape_html(text(context.review, "projectId"));
    let summary = escape_html(text(direction, "summary"));
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>{title} — design review prototype</title>
<style>
  :root {{ color-scheme: dark; --bg:#0c0d0f; --panel:#121316; --panel2:#17191d; --line:#262930; --text:#e9eaed; --dim:#9aa0a9; --faint:#6a707a; --accent:#6b96f5; --green:#3fb950; --amber:#d29922; }}
  * {{ box-sizing: border-box; }}
  body {{ margin:0; font:13px/1.5 -apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif; background:var(--bg); color:var(--text); }}
  header {{ display:flex; align-items:center; gap:12px; padding:12px 16px; border-bottom:1px solid var(--line); background:var(--panel); }}
  header strong {{ font-size:14px; }}
  header span {{ color:var(--dim); }}
  .badge {{ margin-left:auto; border:1px solid #5f4720; background:#2a2111; color:var(--amber); border-radius:999px; padding:3px 9px; font-size:11px; }}
  main {{ display:grid; grid-template-columns:220px 1fr; min-height:calc(100vh - 50px); }}
  aside {{ border-right:1px solid var(--line); padding:12px; }}
  aside h2 {{ margin:0 0 8px; font-size:11px; text-transform:uppercase; letter-spacing:.06em; color:var(--faint); }}
  .stage {{ display:flex; align-items:center; gap:8px; width:100%; text-align:left; padding:8px; border:1px solid transparent; border-radius:6px; background:none; color:var(--dim); cursor:pointer; font:inherit; }}
  .stage[aria-selected="true"] {{ border-color:var(--accent); background:#182033; color:var(--text); }}
  .stage .num {{ width:18px; height:18px; border-radius:50%; border:1px solid var(--line); display:grid; place-items:center; font-size:10px; }}
  section {{ padding:16px; display:none; }}
  section.active {{ display:block; }}
  section h1 {{ margin:0 0 6px; font-size:18px; }}
  .sub {{ color:var(--dim); margin:0 0 14px; }}
  .card {{ border:1px solid var(--line); background:var(--panel); border-radius:8px; padding:12px; margin:0 0 10px; }}
  .card h3 {{ margin:0 0 4px; font-size:13px; }}
  .card p {{ margin:0; color:var(--dim); }}
  .annotations {{ margin:0; padding-left:18px; color:var(--dim); }}
  .gate {{ display:flex; align-items:center; gap:10px; margin-top:14px; padding-top:12px; border-top:1px solid var(--line); }}
  .gate button {{ font:inherit; color:var(--text); background:#22345b; border:1px solid var(--accent); border-radius:6px; padding:6px 10px; cursor:pointer; }}
  .gate .hint {{ color:var(--faint); font-size:11px; }}
  @media (max-width:700px) {{ main {{ grid-template-columns:1fr; }} aside {{ border-right:0; border-bottom:1px solid var(--line); }} }}
</style>
</head>
<body>
<header>
  <strong>{title}</strong>
  <span>{project} · {mode}</span>
  <span class="badge">G3 pending · spec draft</span>
</header>
<main>
  <aside aria-label="Review stages">
    <h2>Stages</h2>
    {stages}
  </aside>
  <div>
    <section data-stage="0"><h1>Brief</h1><p class="sub">Framing, users, non-goals and the decision this review must make.</p><div class="card"><h3>Problem</h3><p>{problem}</p></div><div class="gate"><span class="hint">G1 · approved version is immutable</span></div></section>
    <section data-stage="1"><h1>Critique</h1><p class="sub">Adversarial read of the approved brief.</p><div class="card"><h3>Blocker</h3><p>A ticket entry that opens a different workspace than the project Design surface forks the flow. Both must resolve to one review record.</p></div><div class="card"><h3>Blocker</h3><p>A later spec draft must never become implementation input; handoff references the G3 pin.</p></div></section>
    <section data-stage="2"><h1>Directions</h1><p class="sub">Choose one material direction at G2.</p><div class="card"><h3>{direction_name}</h3><p>{summary}</p></div><div class="gate"><span class="hint">G2 · choose exactly one direction</span></div></section>
    <section data-stage="3" class="active"><h1>Spec</h1><p class="sub">{mode} · chosen direction: {direction_name}</p><div class="card"><h3>Layout</h3><p>Project Design tab on the left, stage rail and one artifact panel. Gate bar stays visible while the artifact scrolls.</p></div><div class="card"><h3>Annotations</h3><ul class="annotations">{annotations}</ul></div><div class="gate"><button type="button" onclick="document.querySelector('.badge').textContent='G3 approved · spec pinned'">Approve &amp; pin this spec</button><span class="hint">Interactive prototype only — this does not approve the real review.</span></div></section>
    <section data-stage="4"><h1>Handoff</h1><p class="sub">One engineering ticket. No worker start.</p><div class="card"><h3>Implementation ticket</h3><p>Created after G3, referencing the pinned spec version and the chosen direction.</p></div></section>
  </div>
</main>
<script>
  const buttons = [...document.querySelectorAll('.stage')];
  const sections = [...document.querySelectorAll('section[data-stage]')];
  for (const button of buttons) {{
    button.addEventListener('click', () => {{
      for (const other of buttons) other.setAttribute('aria-selected', String(other === button));
      for (const section of sections) section.classList.toggle('active', section.dataset.stage === button.dataset.target);
    }});
  }}
</script>
</body>
</html>"#
    )
}

/// `specArtifact`: the spec for the chosen design, compiled without an agent.
pub fn compile_spec(context: &StageContext<'_>) -> Result<Value, String> {
    let direction = chosen_direction(context)?;
    let mode = text(context.review, "mode");
    if mode == "generated-image" {
        return Err("Generated image output is unavailable: no configured harness reports image generation. Choose the annotated spec or HTML prototype mode.".into());
    }
    let format = expected_artifact_format(DesignStage::Spec, mode);
    let direction_id = text(&direction, "id");
    let selected = latest_directions(context, |artifact| artifact["options"].as_array().is_some_and(|list| !list.is_empty()))
        .and_then(|version| version["artifact"]["options"].as_array())
        .and_then(|options| options.iter().find(|option| option["id"] == direction_id));
    let selected_html = selected.and_then(|option| option["html"].as_str()).filter(|html| !html.is_empty());
    let body = match (format, selected_html) {
        ("html", Some(html)) if !context.prototype => html.to_string(),
        ("html", _) => prototype_html(context, &direction),
        _ => spec_markdown(context, &direction, selected),
    };
    let source = latest_directions(context, |artifact| artifact["directions"].as_array().is_some_and(|list| list.iter().any(|entry| entry["id"] == direction_id)));
    let title = text(context.review, "title");
    let impact = [selected.map(|option| &option["impact"]), Some(&direction["impact"])]
        .into_iter()
        .flatten()
        .find(|impact| impact.is_object())
        .cloned()
        .unwrap_or_else(|| direction_impact(context, &direction));
    let annotations = if context.prototype {
        Value::Array(spec_annotations(context, &direction))
    } else {
        match selected.and_then(|option| option["annotations"].as_array()).filter(|list| !list.is_empty()) {
            Some(list) => Value::Array(list.clone()),
            None => json!([{ "id": "A1", "target": "Direction", "note": format!("{} — {}", text(&direction, "name"), text(&direction, "summary")) }]),
        }
    };
    let mut artifact = json!({
        "kind": "spec",
        "format": format,
        "title": if format == "html" { format!("Interactive prototype — {title}") } else { format!("Annotated spec — {title}") },
        "body": body,
        "impact": impact,
        "annotations": annotations,
    });
    if let (true, Some(source)) = (format == "html", source) {
        artifact["prototype"] = json!({
            "prototype": true,
            "label": "Prototype",
            "directionId": direction_id,
            "directionName": text(&direction, "name"),
            "sourceVersionId": text(source, "id"),
            "sourceVersion": source["version"].clone(),
            "iteration": source["version"].clone(),
        });
    }
    artifact["meta"] = json!({
        "generator": "builtin-v1",
        "packId": context.pack.map(|pack| pack.id.clone()),
        "directionId": direction_id,
        "directionName": text(&direction, "name"),
        "optionId": if context.prototype { None } else { selected.and_then(|option| option["id"].as_str()) },
        "mode": mode,
        "prototype": context.prototype,
        "iteration": source.map(|source| source["version"].clone()),
    });
    Ok(artifact)
}

/// `compileDesignHandoff`: the handoff a pinned spec becomes.
pub fn compile_handoff(context: &StageContext<'_>, pinned_spec: &Value, direction: Option<&Value>, ticket: (&str, &str)) -> Value {
    let (ticket_id, ticket_title) = ticket;
    let title = text(context.review, "title");
    let direction_name = direction.or(context.chosen_direction).map(|direction| text(direction, "name")).unwrap_or("selected at G2");
    let body = [
        format!("# Handoff — {title}"),
        String::new(),
        review_prefix(context),
        String::new(),
        "## Approved input".into(),
        String::new(),
        format!(
            "- Pinned spec: **version {}** (`{}`)",
            js::to_string(Some(&pinned_spec["version"])).unwrap_or_default(),
            text(pinned_spec, "id")
        ),
        format!("- Chosen direction: **{direction_name}**"),
        format!("- Spec mode: {}", mode_label(text(context.review, "mode"))),
        format!("- Stage harness: {}", text(pinned_spec, "harness")),
        String::new(),
        "## Implementation scope".into(),
        String::new(),
        "Build the approved, pinned design. The implementation ticket is a planning item; this flow never starts a worker or writes code.".into(),
        String::new(),
        "## Acceptance criteria".into(),
        String::new(),
        acceptance_criteria(context),
        String::new(),
        "## Out of scope / follow-ups".into(),
        String::new(),
        "- No automatic implementation or worker start from this review.".into(),
        "- No multi-reviewer approvals, comments or share links.".into(),
        "- No Figma import/export or arbitrary third-party skill installation.".into(),
        "- Any change to the pinned spec requires a new review; a draft after G3 must not replace this handoff.".into(),
        String::new(),
        "## Implementation ticket".into(),
        String::new(),
        format!("Created exactly one ticket: **{ticket_title}** (`{ticket_id}`)."),
    ]
    .join("\n");
    let impact = [direction.map(|direction| &direction["impact"]), context.chosen_direction.map(|direction| &direction["impact"])]
        .into_iter()
        .flatten()
        .find(|impact| impact.is_object())
        .cloned()
        .or_else(|| direction.map(|direction| direction_impact(context, direction)));
    let mut artifact = json!({ "kind": "handoff", "format": "markdown", "title": format!("Handoff — {title}"), "body": body });
    if let Some(impact) = impact {
        artifact["impact"] = impact;
    }
    artifact["meta"] = json!({
        "generator": "builtin-v1",
        "pinnedSpecVersionId": text(pinned_spec, "id"),
        "pinnedSpecVersion": pinned_spec["version"].clone(),
        "directionId": direction.and_then(|direction| direction["id"].as_str()),
        "ticketId": ticket_id,
        "packId": context.pack.map(|pack| pack.id.clone()),
    });
    artifact
}
