use std::time::Duration;

use anyhow::Result;
use autopilot_contracts::devices::fact_os;
use autopilot_contracts::needs::{parse_needs, parse_rules, Need, NeedOrigin, NeedRule, NeedStrength, TicketNeeds};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};

use crate::db::stored_json;
use crate::domain::app_settings::effective_configuration;
use crate::domain::applications::ticket_application_repo;
use crate::domain::hosted_commands::Reach;
use crate::domain::need_guesses::{work_out, Evidence, Layout, PastWork};
use crate::domain::project_playbook::project_playbook;
use crate::domain::repo_manager::{base_refs_for, mirror_path, tree_files};
use crate::domain::settings_audit::SETTINGS_ACTOR;
use crate::domain::tasks::repo_for;

type Row = Map<String, Value>;

const LAYOUT_TTL: &str = "1 hour";
const READ_TIMEOUT: Duration = Duration::from_secs(6);

fn text<'a>(row: &'a Row, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// Who states a need when this actor sends it.
fn stated_by(actor: &str) -> NeedOrigin {
    if actor == SETTINGS_ACTOR { NeedOrigin::User } else { NeedOrigin::Agent }
}

pub fn stated(texts: Option<&[String]>, actor: &str) -> Result<Vec<Need>, String> {
    let needs = parse_needs(texts.into_iter().flatten().map(String::as_str))?;
    Ok(needs.iter().map(|need| Need::must(need, stated_by(actor))).collect())
}

fn add(needs: &mut Vec<Need>, more: Vec<Need>) {
    for need in more {
        if !needs.iter().any(|known| known.need == need.need) {
            needs.push(need);
        }
    }
}

/// What is stated on the ticket itself.
pub fn on_ticket(ticket: &Row) -> TicketNeeds {
    ticket.get("needs").map(stored_json).and_then(|stored| serde_json::from_value(stored).ok()).unwrap_or(TicketNeeds { edited: false, needs: Vec::new() })
}

/// What is stated on the ticket, if there is one, and by whoever starts the work.
pub fn with_ticket(ticket: Option<&Row>, started_with: Vec<Need>) -> TicketNeeds {
    let mut stated = ticket.map_or(TicketNeeds { edited: false, needs: Vec::new() }, on_ticket);
    add(&mut stated.needs, started_with);
    stated
}

/// The ticket's `needs` column after this actor writes a list; null when nothing is stated any more.
pub fn rewritten(ticket: &Row, list: Option<&[String]>, actor: &str) -> Result<Option<Value>, String> {
    let Some(list) = list else { return Ok(None) };
    let before = on_ticket(ticket);
    let next = if stated_by(actor) == NeedOrigin::Agent {
        let mut needs: Vec<Need> = before.needs.into_iter().filter(|need| need.origin != NeedOrigin::Agent).collect();
        add(&mut needs, stated(Some(list), actor)?);
        TicketNeeds { edited: before.edited, needs }
    } else {
        let origin = |need: &Need| before.needs.iter().find(|known| known.need == need.need).map_or(NeedOrigin::Ticket, |known| known.origin);
        let needs = stated(Some(list), actor)?.into_iter().map(|need| Need { origin: origin(&need), ..need }).collect();
        TicketNeeds { edited: true, needs }
    };
    Ok((next.edited || !next.needs.is_empty()).then(|| json!(next)))
}

/// Keeps on the ticket what whoever starts it says it needs, so a start that is held back does not lose it.
pub async fn keep_on_ticket(db: &PgPool, task_id: &str, texts: Option<&[String]>, actor: &str) -> Result<Result<(), String>> {
    let added = match stated(texts, actor) {
        Ok(added) if added.is_empty() => return Ok(Ok(())),
        Ok(added) => added,
        Err(error) => return Ok(Err(error)),
    };
    let mut tx = db.begin().await?;
    let stored: Option<Value> = sqlx::query_scalar("select to_jsonb(t) from project_tasks t where id = $1 for update").bind(task_id).fetch_optional(&mut *tx).await?;
    let mut kept = stored.as_ref().and_then(Value::as_object).map_or(TicketNeeds { edited: false, needs: Vec::new() }, on_ticket);
    add(&mut kept.needs, added);
    sqlx::query("update project_tasks set needs = $2 where id = $1").bind(task_id).bind(json!(kept)).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Ok(()))
}

/// Puts what an agent found the work needs on its ticket, in place of what an agent said before.
pub async fn restate_on_ticket(db: &PgPool, workstream_id: &str, texts: &[String], actor: &str) -> Result<()> {
    let mut tx = db.begin().await?;
    let ticket: Option<Value> = sqlx::query_scalar("select to_jsonb(t) from project_tasks t where id = (select project_task_id from workstreams where id = $1) for update")
        .bind(workstream_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(ticket) = ticket.as_ref().and_then(Value::as_object) else { return Ok(()) };
    let needs = rewritten(ticket, Some(texts), actor).map_err(anyhow::Error::msg)?;
    sqlx::query("update project_tasks set needs = $2 where id = $1").bind(text(ticket, "id")).bind(needs).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

async fn read_files(reach: &Reach<'_>, repo: &Row) -> Option<Vec<String>> {
    let (remote_url, branch) = (text(repo, "remote_url"), text(repo, "default_branch"));
    if let Some((forge, _)) = reach.host.forge_for_remote(remote_url) {
        let answer = tokio::time::timeout(READ_TIMEOUT, reach.host.forge_call(&forge, "files", json!([remote_url, branch]))).await;
        if let Ok(Ok(Value::Array(paths))) = answer {
            return Some(paths.iter().filter_map(Value::as_str).map(str::to_owned).collect());
        }
    }
    let mirror = mirror_path(reach.data_dir, text(repo, "id"));
    if !mirror.exists() {
        return None;
    }
    for reference in base_refs_for(Some(remote_url), branch) {
        if let Ok(files) = tree_files(&mirror, &reference).await {
            return Some(files);
        }
    }
    None
}

async fn layout(reach: &Reach<'_>, repo: &Row) -> sqlx::Result<Option<Layout>> {
    let repo_id = text(repo, "id");
    let stored: Option<(Value, bool)> = sqlx::query_as("select layout, read_at > now() - $2::interval from repository_layouts where repo_id = $1")
        .bind(repo_id)
        .bind(LAYOUT_TTL)
        .fetch_optional(reach.db)
        .await?;
    let (known, fresh) = stored.map_or((None, false), |(layout, fresh)| (serde_json::from_value(stored_json(&layout)).ok(), fresh));
    if fresh && known.is_some() {
        return Ok(known);
    }
    let Some(files) = read_files(reach, repo).await.filter(|files| !files.is_empty()) else { return Ok(known) };
    let layout = Layout::of(&files);
    sqlx::query("insert into repository_layouts (repo_id, layout) values ($1, $2) on conflict (repo_id) do update set layout = excluded.layout, read_at = now()")
        .bind(repo_id)
        .bind(json!(layout))
        .execute(reach.db)
        .await?;
    Ok(Some(layout))
}

/// The latest finished run of each recent workstream in the repository, newest first.
async fn past_work(db: &PgPool, repo_id: &str) -> sqlx::Result<Vec<PastWork>> {
    let rows = sqlx::query(
        "select touched, needs, os from (
           select distinct on (r.workstream_id) r.touched, r.needs, rt.os, r.finished_at
             from runs r join workstreams w on w.id = r.workstream_id left join runtimes rt on rt.id = r.runtime_id
            where w.repo_id = $1 and r.status = 'completed' and jsonb_array_length(r.touched) > 0
            order by r.workstream_id, r.finished_at desc) latest
          order by finished_at desc nulls last limit 50",
    )
    .bind(repo_id)
    .fetch_all(db)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(PastWork {
                touched: serde_json::from_value(stored_json(&row.try_get("touched")?)).unwrap_or_default(),
                os: row.try_get::<Option<String>, _>("os")?.filter(|os| !os.is_empty()).map(|os| fact_os(&os)),
                needs: serde_json::from_value(stored_json(&row.try_get("needs")?)).unwrap_or_default(),
            })
        })
        .collect()
}

pub fn playbook_rules(configuration: &Value) -> Vec<NeedRule> {
    project_playbook(configuration).get("needs").and_then(|text| parse_rules(text).ok()).unwrap_or_default()
}

/// Work whose needs are worked out before it starts.
pub struct Work<'a> {
    pub configuration: &'a Value,
    /// Null for an investigation, which has no repository.
    pub repo: Option<&'a Row>,
    pub text: String,
    /// What was stated for it, on the ticket and by whoever starts it.
    pub stated: TicketNeeds,
}

/// Everything the work needs from its computer. A source that cannot be read gives no guess and never stops the work.
pub async fn anticipate(reach: &Reach<'_>, work: &Work<'_>) -> Vec<Need> {
    let unread = |what: &str, err: sqlx::Error| eprintln!("[server] could not read {what} to work out what a job needs: {err:#}");
    let (mut files, mut past) = (None, Vec::new());
    if let Some(repo) = work.repo.filter(|repo| !text(repo, "id").is_empty()) {
        files = layout(reach, repo).await.unwrap_or_else(|err| {
            unread("the repository's files", err);
            None
        });
        past = past_work(reach.db, text(repo, "id")).await.unwrap_or_else(|err| {
            unread("earlier work", err);
            Vec::new()
        });
    }
    work_out(&Evidence {
        text: &work.text,
        stated: work.stated.needs.clone(),
        rules: &playbook_rules(work.configuration),
        layout: files.as_ref(),
        past: &past,
        edited: work.stated.edited,
    })
}

/// What a ticket's next run would need, for the ticket's page.
pub async fn of_ticket(reach: &Reach<'_>, task_id: &str) -> Result<Option<TicketNeeds>> {
    let ticket: Option<Value> = sqlx::query_scalar("select to_jsonb(t) from project_tasks t where id = $1").bind(task_id).fetch_optional(reach.db).await?;
    let Some(ticket) = ticket.as_ref().and_then(Value::as_object) else { return Ok(None) };
    let project_id = text(ticket, "project_id");
    let configuration: Option<Value> = sqlx::query_scalar("select configuration from projects where id = $1").bind(project_id).fetch_optional(reach.db).await?;
    let configuration = Value::Object(effective_configuration(reach.db, &configuration.unwrap_or(Value::Null)).await?);
    let application = ticket_application_repo(reach.db, task_id).await?;
    let repo = repo_for(reach.db, project_id, application.as_deref()).await?.ok();
    let stated = on_ticket(ticket);
    let edited = stated.edited;
    let text = format!("{}\n{}", text(ticket, "title"), text(ticket, "objective"));
    let needs = anticipate(reach, &Work { configuration: &configuration, repo: repo.as_ref(), text, stated }).await;
    Ok(Some(TicketNeeds { edited, needs }))
}

/// What a workstream's next run needs: what its last one did, with what the ticket says now in place of what it said then.
pub async fn carried(db: &PgPool, workstream_id: &str) -> sqlx::Result<Vec<Need>> {
    let last: Option<Value> = sqlx::query_scalar("select needs from runs where workstream_id = $1 and needs <> '[]'::jsonb order by created_at desc limit 1")
        .bind(workstream_id)
        .fetch_optional(db)
        .await?;
    let mut needs: Vec<Need> = last.and_then(|last| serde_json::from_value(stored_json(&last)).ok()).unwrap_or_default();
    let ticket: Option<Value> = sqlx::query_scalar("select to_jsonb(t) from workstreams w join project_tasks t on t.id = w.project_task_id where w.id = $1")
        .bind(workstream_id)
        .fetch_optional(db)
        .await?;
    if let Some(ticket) = ticket.as_ref().and_then(Value::as_object).map(on_ticket) {
        needs.retain(|need| match need.origin {
            NeedOrigin::User | NeedOrigin::Ticket | NeedOrigin::Agent => need.strength == NeedStrength::Guess && !ticket.edited,
            _ => need.strength == NeedStrength::Must || !ticket.edited,
        });
        let mut now = ticket.needs;
        add(&mut now, needs);
        needs = now;
    }
    Ok(needs)
}

/// What was stated for a workstream, for one that takes its work over.
pub async fn stated_for(db: &PgPool, workstream_id: &str) -> sqlx::Result<Vec<String>> {
    let stated = |need: &Need| need.strength == NeedStrength::Must && need.origin != NeedOrigin::Playbook;
    Ok(carried(db, workstream_id).await?.into_iter().filter(stated).map(|need| need.need).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket(needs: Value) -> Row {
        json!({ "needs": needs }).as_object().unwrap().clone()
    }

    fn list(texts: &[&str]) -> Vec<String> {
        texts.iter().map(|text| (*text).to_owned()).collect()
    }

    #[test]
    fn a_persons_list_is_complete_and_an_agents_is_added() {
        let agent = rewritten(&ticket(Value::Null), Some(&list(&["xcode"])), "planning:conv").unwrap().unwrap();
        assert_eq!(on_ticket(&ticket(agent.clone())), TicketNeeds { edited: false, needs: stated(Some(&list(&["xcode"])), "run:1").unwrap() });
        let person = rewritten(&ticket(agent), Some(&list(&["xcode", "gpu"])), SETTINGS_ACTOR).unwrap().unwrap();
        let read = on_ticket(&ticket(person.clone()));
        assert!(read.edited);
        assert_eq!(read.needs.iter().map(|need| need.origin).collect::<Vec<_>>(), [NeedOrigin::Agent, NeedOrigin::Ticket], "it keeps who asked first");
        let corrected = on_ticket(&ticket(rewritten(&ticket(person), Some(&list(&["docker"])), "mcp:client").unwrap().unwrap()));
        assert_eq!((corrected.edited, corrected.needs.iter().map(|need| need.need.as_str()).collect::<Vec<_>>()), (true, vec!["gpu.cuda", "docker.ready"]));
    }

    #[test]
    fn an_empty_list_from_a_person_says_something_and_null_does_not() {
        let nothing = rewritten(&ticket(Value::Null), Some(&[]), SETTINGS_ACTOR).unwrap().unwrap();
        assert_eq!(on_ticket(&ticket(nothing.clone())), TicketNeeds { edited: true, needs: Vec::new() });
        assert_eq!(rewritten(&ticket(nothing), None, SETTINGS_ACTOR), Ok(None));
        assert_eq!(rewritten(&ticket(Value::Null), Some(&[]), "planning:conv"), Ok(None));
        assert!(rewritten(&ticket(Value::Null), Some(&list(&["a Mac please"])), SETTINGS_ACTOR).is_err());
    }
}
