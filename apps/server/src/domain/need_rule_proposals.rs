use anyhow::Result;
use autopilot_contracts::needs::parse_needs;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::db::stored_json;
use crate::domain::ids::new_id;
use crate::domain::job_needs::playbook_rules;
use crate::domain::need_guesses::shared_part;
use crate::domain::planning_actions::{changed, conversation, event, Planning};
use crate::domain::planning_playbook;
use crate::domain::project_playbook::entry_current;
use crate::domain::worker_hub::WorkerHub;

fn folders(stored: &Value) -> Vec<String> {
    serde_json::from_value(stored_json(stored)).unwrap_or_default()
}

/// The part of the repository where an earlier run had to move for the same needs.
async fn repeated_in(db: &PgPool, run_id: &str, repo_id: &str, touched: &[String], needs: &[String]) -> Result<Option<String>> {
    let earlier: Vec<(Value, Value)> = sqlx::query_as(
        "select touched, needs from (
           select distinct on (r.id) r.id, r.touched, s.needs, r.finished_at
             from env_switches s join runs r on r.id = s.run_id join workstreams w on w.id = r.workstream_id
            where w.repo_id = $1 and r.id <> $2 and r.status = 'completed' and s.status = 'committed'
            order by r.id, s.committed_at desc) latest
          order by finished_at desc nulls last limit 20",
    )
    .bind(repo_id)
    .bind(run_id)
    .fetch_all(db)
    .await?;
    let same = |stored: &Value| {
        let mut asked = crate::domain::env_switch::asked_in(stored);
        asked.sort();
        asked == needs
    };
    Ok(earlier.iter().filter(|(_, stored)| same(stored)).find_map(|(folders_then, _)| shared_part(touched, &folders(folders_then))))
}

/// Proposes a playbook rule once two runs have moved for the same needs in the same part of the repository.
pub async fn after_switch(hub: &WorkerHub, run_id: &str, needs: &[String]) -> Result<()> {
    let db = hub.pool();
    let mut needs = needs.to_vec();
    needs.sort();
    let run: Option<(String, Option<String>, Value)> =
        sqlx::query_as("select w.project_id, w.repo_id, r.touched from runs r join workstreams w on w.id = r.workstream_id where r.id = $1").bind(run_id).fetch_optional(db).await?;
    let Some((project_id, Some(repo_id), touched)) = run.filter(|_| !needs.is_empty()) else { return Ok(()) };
    let Some(part) = repeated_in(db, run_id, &repo_id, &folders(&touched), &needs).await? else { return Ok(()) };
    let configuration: Option<Value> = sqlx::query_scalar::<_, Option<Value>>("select configuration from projects where id = $1").bind(&project_id).fetch_optional(db).await?.flatten();
    let configuration = configuration.as_ref().map(stored_json).unwrap_or(Value::Null);
    let wanted = parse_needs(needs.iter().map(String::as_str)).unwrap_or_default();
    let covers = |path: &str| part == path || part.strip_prefix(path).is_some_and(|rest| rest.starts_with('/'));
    if playbook_rules(&configuration).iter().any(|rule| rule.path.as_deref().is_none_or(covers) && wanted.iter().all(|need| rule.needs.contains(need))) {
        return Ok(());
    }
    let pm: Option<String> =
        sqlx::query_scalar("select id from planning_conversations where project_id = $1 and kind = 'pm' order by created_at limit 1").bind(&project_id).fetch_optional(db).await?;
    let Some(pm) = pm else { return Ok(()) };
    let rule = format!("{part}/** -> {}", needs.join(", "));
    let entry = [entry_current(&configuration, "needs"), rule.clone()].into_iter().filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n");
    let mut action = json!({ "kind": "save_playbook", "needs": entry }).as_object().cloned().unwrap_or_default();
    let (overwrites, replaced) = planning_playbook::overwrites(db, &project_id, &action).await?;
    action.insert("overwrites".into(), json!(overwrites));
    action.insert("replaced".into(), json!(replaced));
    let reason = format!("Two runs that worked on {part} had to move to a computer with {}. With this rule, work there starts on one that has it.", needs.join(", "));
    let action_id = new_id("paction");
    let proposed = sqlx::query(
        "insert into planning_actions (id, conversation_id, turn_id, request_key, action, reason) values ($1, $2, $3, $4, $5, $6)
         on conflict (conversation_id, request_key) do nothing",
    )
    .bind(&action_id)
    .bind(&pm)
    .bind(format!("switch:{run_id}"))
    .bind(format!("needs-rule {repo_id} {rule}"))
    .bind(json!(action))
    .bind(&reason)
    .execute(db)
    .await?;
    if proposed.rows_affected() == 0 {
        return Ok(());
    }
    let p = Planning::new(hub)?;
    let c = conversation(p.db(), &pm).await?;
    event(db, &c, None, "action.proposed", json!({ "actionId": action_id, "reason": reason, "action": action })).await?;
    changed(db, &project_id, &pm).await
}
