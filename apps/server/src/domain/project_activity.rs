use std::collections::HashMap;

use anyhow::Result;
use autopilot_contracts::pending::{delegating_text, ActivityState, ProjectActivity};
use chrono::{DateTime, Utc};
use sqlx::PgPool;

use crate::db::iso;
use crate::domain::{initiatives, pending};

/// The project, the newest open delegation's title, chat and start, and how many are open.
type OpenDelegation = (String, String, Option<String>, DateTime<Utc>, i64);

/// What each project's manager is doing or waiting on. A project without an entry has nothing going on.
pub async fn of_projects(db: &PgPool, owner: Option<&str>, project_ids: &[String]) -> Result<HashMap<String, ProjectActivity>> {
    let mut found = HashMap::new();
    let turns: Vec<(String, String, Option<String>, DateTime<Utc>)> = sqlx::query_as(
        "select distinct on (c.project_id) c.project_id, c.id, t.waiting, coalesce(t.started_at, t.created_at)
           from chat_turns t join planning_conversations c on c.id = t.conversation_id
          where t.surface = 'planning' and c.kind = 'pm' and t.status in ('queued','running') and c.project_id = any($1)
          order by c.project_id, (t.status = 'running') desc, t.created_at desc",
    )
    .bind(project_ids)
    .fetch_all(db)
    .await?;
    for (project, conversation, waiting, since) in turns {
        let text = waiting.filter(|reason| !reason.is_empty()).unwrap_or_else(|| "Working on a reply".into());
        found.insert(project, ProjectActivity { state: ActivityState::Working, text, since: iso(since), conversation_id: Some(conversation) });
    }
    let delegated: Vec<OpenDelegation> = sqlx::query_as(
        "select distinct on (project_id) project_id, title, case when asker_kind = 'chat' then asker_id end, created_at, count(*) over (partition by project_id)
           from delegations where ended_at is null and project_id = any($1) order by project_id, created_at desc, id desc",
    )
    .bind(project_ids)
    .fetch_all(db)
    .await?;
    for (project, title, conversation, since, open) in delegated {
        found.entry(project).or_insert_with(|| ProjectActivity {
            state: ActivityState::Delegating,
            text: delegating_text(&title, open as usize),
            since: iso(since),
            conversation_id: conversation,
        });
    }
    let quiet = |found: &HashMap<String, ProjectActivity>| project_ids.iter().filter(|id| !found.contains_key(*id)).cloned().collect::<Vec<_>>();
    if quiet(&found).is_empty() {
        return Ok(found);
    }
    let only = match project_ids {
        [id] => Some(id.as_str()),
        _ => None,
    };
    for (project, (title, since)) in pending::oldest(db, owner, only).await? {
        found.entry(project).or_insert_with(|| ProjectActivity { state: ActivityState::Waiting, text: format!("Waiting for you: {title}"), since: iso(since), conversation_id: None });
    }
    let mut conn = db.acquire().await?;
    let tracked: Vec<String> = sqlx::query_scalar("select distinct project_id from project_initiatives where signed_off is null and project_id = any($1)")
        .bind(quiet(&found))
        .fetch_all(&mut *conn)
        .await?;
    for project in tracked {
        if let Some(initiative) = initiatives::list_initiatives(&mut conn, &project).await?.into_iter().find(|initiative| initiative.signed_off.is_none()) {
            let activity = ProjectActivity { state: ActivityState::Tracking, text: initiative.headline, since: initiative.updated_at, conversation_id: None };
            found.insert(project, activity);
        }
    }
    Ok(found)
}
