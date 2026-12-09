//! Where a note belongs: the deterministic, lexical router of
//! `apps/plugin-host/src/domain/note-capture.ts` (`parseNoteShorthands`,
//! `matchProjectReference`, `routeNote`, `loadRouteProjects`). The PM's note
//! tool (`pm_notes.rs`) and the capture tray (`note_capture.rs`) file through it.

use std::sync::LazyLock;

use autopilot_contracts::domain::NoteRouteCandidate;
use autopilot_contracts::js;
use regex::Regex;
use sqlx::PgPool;

/// The project facts the router may use. Content only; no model call.
#[derive(Clone)]
pub struct RouteProject {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub description: String,
    pub organization: Option<String>,
    pub repo_names: Vec<String>,
}

pub struct NoteRouteDecision {
    pub filed: Option<String>,
    pub confidence: f64,
    pub shorthand: Option<String>,
    pub reason: String,
    pub candidates: Vec<NoteRouteCandidate>,
}

const MIN_ROUTE_SCORE: f64 = 3.0;
const MIN_ROUTE_CONFIDENCE: f64 = 0.5;

const STOPWORDS: &[&str] = &[
    "the", "and", "for", "with", "this", "that", "from", "into", "about", "when", "where", "what", "have", "will", "should", "could", "would", "there", "their", "them", "then",
    "than", "also", "just", "make", "need", "needs", "note", "idea", "todo", "rough", "project", "app", "new", "add", "fix", "use", "using", "off", "out", "our", "you", "your",
    "not", "but", "are", "was", "were", "can", "all", "any", "how", "why",
];

static SEPARATORS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[#_/]+").unwrap());
static NON_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}-]+").unwrap());
static DASHES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-+").unwrap());
static WORD_BREAK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}]+").unwrap());
static SHORTHAND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|\s)#([\p{L}\p{N}][\p{L}\p{N}_-]*)").unwrap());

fn normalize(value: &str) -> String {
    let lower = value.to_lowercase();
    let text = SEPARATORS.replace_all(&lower, "-");
    let text = NON_WORD.replace_all(&text, "-");
    let text = DASHES.replace_all(&text, "-");
    let text = text.strip_prefix('-').unwrap_or(&text);
    text.strip_suffix('-').unwrap_or(text).to_string()
}

fn words(value: &str) -> Vec<String> {
    WORD_BREAK.split(&value.to_lowercase()).filter(|word| js::length(word) >= 3 && !STOPWORDS.contains(word)).map(str::to_string).collect()
}

fn unique(values: Vec<String>) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for value in values {
        if !value.is_empty() && !seen.contains(&value) {
            seen.push(value);
        }
    }
    seen
}

/// Inline `#project` tokens, ignoring Markdown headings (which have a space).
pub fn parse_note_shorthands(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(captures) = SHORTHAND.captures_at(text, from) {
        let whole = captures.get(0).unwrap();
        found.push(normalize(captures.get(1).unwrap().as_str()));
        from = whole.end().max(from + 1);
        if from > text.len() {
            break;
        }
    }
    unique(found)
}

fn project_aliases(project: &RouteProject) -> Vec<String> {
    let mut aliases = vec![normalize(&project.slug), normalize(&project.name)];
    aliases.extend(project.repo_names.iter().map(|name| normalize(name)));
    unique(aliases)
}

fn shorthand_matches(project: &RouteProject, token: &str) -> bool {
    let normalized = normalize(token);
    if normalized.is_empty() {
        return false;
    }
    project_aliases(project)
        .iter()
        .any(|alias| alias == &normalized || alias.split('-').any(|part| part == normalized) || normalized.split('-').any(|part| part == alias))
}

/// An explicit destination, matched as a `#shorthand` is: an id wins, then a
/// complete alias, then whole-word alias matches; two matches stay ambiguous.
pub fn match_project_reference<'a>(reference: &str, projects: &'a [RouteProject]) -> (Option<&'a RouteProject>, Vec<&'a RouteProject>) {
    let raw = js::trim(reference).trim_start_matches('#');
    let normalized = normalize(raw);
    if normalized.is_empty() {
        return (None, Vec::new());
    }
    if let Some(project) = projects.iter().find(|project| project.id == raw) {
        return (Some(project), vec![project]);
    }
    let exact: Vec<&RouteProject> = projects.iter().filter(|project| project_aliases(project).contains(&normalized)).collect();
    if exact.len() == 1 {
        return (Some(exact[0]), exact);
    }
    let matches = if exact.len() > 1 { exact } else { projects.iter().filter(|project| shorthand_matches(project, &normalized)).collect() };
    (if matches.len() == 1 { Some(matches[0]) } else { None }, matches)
}

fn phrase_match(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    Regex::new(&format!(r"(?:^|[^\p{{L}}\p{{N}}]){}(?:$|[^\p{{L}}\p{{N}}])", regex::escape(needle))).is_ok_and(|pattern| pattern.is_match(haystack))
}

struct Scored<'a> {
    project: &'a RouteProject,
    score: f64,
    reasons: Vec<String>,
}

fn quoted(words: &[String]) -> String {
    words.iter().map(|word| format!("“{word}”")).collect::<Vec<_>>().join(", ")
}

fn score_projects<'a>(body: &str, projects: &[&'a RouteProject]) -> Vec<Scored<'a>> {
    let note_words = words(body);
    let note_text = normalize(body);
    let has = |word: &String| note_words.contains(word);
    projects
        .iter()
        .map(|project| {
            let mut score = 0.0;
            let mut reasons = Vec::new();
            let name = normalize(&project.name);
            let slug = normalize(&project.slug);
            if !name.is_empty() && phrase_match(&note_text, &name) {
                score += 6.0;
                reasons.push(format!("mentions “{}”", project.name));
            } else if !name.is_empty() {
                let hits: Vec<String> = unique(words(&project.name)).into_iter().filter(has).collect();
                if !hits.is_empty() {
                    score += 3.0 * hits.len() as f64;
                    reasons.push(format!("mentions {} from the project name", quoted(&hits)));
                }
            }
            if !slug.is_empty() && slug != name && phrase_match(&note_text, &slug) {
                score += 5.0;
                reasons.push(format!("mentions the project slug “{}”", project.slug));
            }
            for repo_name in &project.repo_names {
                let repo = normalize(repo_name);
                if repo.is_empty() {
                    continue;
                }
                if phrase_match(&note_text, &repo) {
                    score += 4.0;
                    reasons.push(format!("mentions repository “{repo_name}”"));
                } else {
                    let hits: Vec<String> = unique(words(repo_name)).into_iter().filter(has).collect();
                    if !hits.is_empty() {
                        score += 2.0 * hits.len() as f64;
                        reasons.push(format!("mentions {} from repository “{repo_name}”", quoted(&hits)));
                    }
                }
            }
            let description: Vec<String> = unique(words(&project.description)).into_iter().filter(has).collect();
            if !description.is_empty() {
                score += description.len().min(2) as f64;
                reasons.push(format!("shares {} with the project description", quoted(&description[..description.len().min(2)])));
            }
            let organization: Vec<String> = unique(words(project.organization.as_deref().unwrap_or_default())).into_iter().filter(has).collect();
            if let Some(first) = organization.first() {
                score += 1.0;
                reasons.push(format!("shares “{first}” with the organization"));
            }
            Scored { project, score, reasons: unique(reasons) }
        })
        .collect()
}

fn candidate(scored: &Scored<'_>) -> NoteRouteCandidate {
    let reason = scored.reasons.iter().take(2).cloned().collect::<Vec<_>>().join("; ");
    NoteRouteCandidate {
        project_id: scored.project.id.clone(),
        project_name: scored.project.name.clone(),
        score: scored.score,
        reason: if reason.is_empty() { "possible match".into() } else { reason },
    }
}

fn candidates(scored: &[Scored<'_>]) -> Vec<NoteRouteCandidate> {
    scored.iter().filter(|item| item.score > 0.0).take(5).map(candidate).collect()
}

/// Where a note belongs (`routeNote`): an explicit shorthand is
/// authoritative; otherwise only a confident content match files it.
pub fn route_note(body: &str, projects: &[RouteProject]) -> NoteRouteDecision {
    let shorthand = parse_note_shorthands(body).into_iter().next();
    let decision = |filed: Option<String>, confidence: f64, reason: String, candidates: Vec<NoteRouteCandidate>| NoteRouteDecision {
        filed,
        confidence,
        shorthand: shorthand.clone(),
        reason,
        candidates,
    };
    if projects.is_empty() {
        return decision(None, 0.0, "There are no projects to file this note into. Create a project, then retry.".into(), Vec::new());
    }
    if let Some(token) = &shorthand {
        let matches: Vec<&RouteProject> = projects.iter().filter(|project| shorthand_matches(project, token)).collect();
        if matches.len() == 1 {
            let only = matches[0];
            let candidate = NoteRouteCandidate { project_id: only.id.clone(), project_name: only.name.clone(), score: 1.0, reason: format!("matches #{token}") };
            return decision(Some(only.id.clone()), 1.0, format!("Routed by #{token}."), vec![candidate]);
        }
        let pool: Vec<&RouteProject> = if matches.is_empty() { projects.iter().collect() } else { matches.clone() };
        let mut scored = score_projects(body, &pool);
        scored.sort_by(|a, b| b.score.total_cmp(&a.score));
        let reason = if matches.is_empty() {
            format!("No project matches #{token}. Choose where this note should go.")
        } else {
            format!("#{token} matches more than one project. Choose where this note should go.")
        };
        return decision(None, 0.0, reason, candidates(&scored));
    }
    if projects.len() == 1 {
        let only = &projects[0];
        let candidate = NoteRouteCandidate { project_id: only.id.clone(), project_name: only.name.clone(), score: 1.0, reason: "the only project".into() };
        return decision(Some(only.id.clone()), 1.0, "Only one project is available.".into(), vec![candidate]);
    }
    let all: Vec<&RouteProject> = projects.iter().collect();
    let mut scored = score_projects(body, &all);
    scored.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| js::locale_compare(&a.project.id, &b.project.id)));
    let top = scored.first().map_or(0.0, |item| item.score);
    let second = scored.get(1).map_or(0.0, |item| item.score);
    let confidence = if top <= 0.0 { 0.0 } else { (((top - second) / top) * 100.0).round() / 100.0 };
    let found = candidates(&scored);
    if top >= MIN_ROUTE_SCORE && confidence >= MIN_ROUTE_CONFIDENCE {
        let best = &scored[0];
        let reason = format!("Inferred from content: {}.", best.reasons.iter().take(2).cloned().collect::<Vec<_>>().join("; "));
        return decision(Some(best.project.id.clone()), confidence, reason, found);
    }
    let reason = if top == 0.0 {
        "No project matched this note's content. Choose where it should go."
    } else {
        "The note could point to more than one project. Choose where it should go."
    };
    decision(None, confidence, reason.into(), found)
}

/// A project's id, name, slug, description and one more text column (its organization or stage).
pub type ProjectFacts = (String, Option<String>, Option<String>, Option<String>, Option<String>);

/// Every project of `owner` with its repositories' names, in board order
/// (`loadRouteProjects`). A note is only ever routed within its profile.
pub async fn load_route_projects(db: &PgPool, owner: &str) -> sqlx::Result<Vec<RouteProject>> {
    let projects: Vec<ProjectFacts> = sqlx::query_as(
        "select id, name, slug, description, organization from projects where owner_profile_id = $1 order by sort_order asc, created_at asc",
    )
    .bind(owner)
    .fetch_all(db)
    .await?;
    let repos: Vec<(String, Option<String>)> =
        sqlx::query_as("select r.project_id, r.name from repos r join projects p on p.id = r.project_id where p.owner_profile_id = $1")
            .bind(owner)
            .fetch_all(db)
            .await?;
    Ok(projects
        .into_iter()
        .map(|(id, name, slug, description, organization)| RouteProject {
            repo_names: repos.iter().filter(|(project, _)| project == &id).map(|(_, name)| name.clone().unwrap_or_default()).collect(),
            id,
            name: name.unwrap_or_default(),
            slug: slug.unwrap_or_default(),
            description: description.unwrap_or_default(),
            organization,
        })
        .collect())
}
