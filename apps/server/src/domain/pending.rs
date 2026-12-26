use std::collections::{HashMap, HashSet};

use anyhow::Result;
use autopilot_contracts::configuration::ConfigurationRequestView;
use autopilot_contracts::delegations::{DelegationReview, ReviewStage};
use autopilot_contracts::design_review::{awaiting_gate, DesignGate, DesignStage};
use autopilot_contracts::discovery::DISCOVERY_CHOICE_ACTION;
use autopilot_contracts::needs_action::{Action, NeedsAction, Variant, Wait};
use autopilot_contracts::pending::{
    approval_actions, attention_kind, decision_outcome, gate_actions, gate_title, merge_blocked, proposal_kind, proposal_outcome, question_actions, review_actions, review_kind, ChatPointer, HandledBy, HandledDecision, HandledFeed,
    HandledItem, PendingApproval, PendingFeed, PendingItem, PendingKind, PendingLinks,
};
use autopilot_contracts::questions::{AgentQuestion, AGENT_QUESTION_ACTION};
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::db::{iso, stored_json};
use crate::domain::chat::planning_surface;
use crate::domain::voice::clip;
use crate::domain::{configuration, planning, review_handoffs, wakes};

/// The tables a wait is kept in, and the prefix of its id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    Approval,
    Action,
    Setting,
    Attention,
    Review,
    Design,
}

impl Source {
    const ALL: [Source; 6] = [Source::Approval, Source::Action, Source::Setting, Source::Attention, Source::Review, Source::Design];

    const fn name(self) -> &'static str {
        match self {
            Source::Approval => "approval",
            Source::Action => "action",
            Source::Setting => "setting",
            Source::Attention => "attention",
            Source::Review => "review",
            Source::Design => "design",
        }
    }

    /// The columns every source has: the item's id, what it belongs to, `at`, who decided and its own row.
    fn select(self) -> &'static str {
        match self {
            Source::Approval => {
                "select a.id, coalesce(w.project_id, r.project_id, a.scope->'chat'->>'projectId') as project_id, a.workstream_id, w.project_task_id as ticket_id, a.run_id,
                        case when a.resolved_at is null then a.requested_at else a.resolved_at end as at, a.resolved_by as by,
                        jsonb_build_object('id', a.id, 'action', a.action, 'scope', a.scope, 'status', a.status, 'note', a.note, 'review_id', a.review_id) as data
                   from approvals a left join workstreams w on w.id = a.workstream_id left join design_reviews r on r.id = a.review_id"
            }
            Source::Action => {
                "select a.id, c.project_id, made.workstream_id, coalesce(a.action->>'taskId', a.action->>'targetTaskId', a.project_task_id) as ticket_id, null::text as run_id,
                        case when a.decided_at is null then a.created_at else a.decided_at end as at, a.decided_by as by,
                        jsonb_build_object('id', a.id, 'action', a.action, 'reason', a.reason, 'status', a.status, 'error', a.result->'error',
                                           'conversation_id', c.id, 'conversation_kind', c.kind) as data
                   from planning_actions a join planning_conversations c on c.id = a.conversation_id left join delegations made on made.request_key = 'action:' || a.id"
            }
            Source::Setting => {
                "select a.id, a.project_id, null::text as workstream_id, a.project_task_id as ticket_id, null::text as run_id,
                        case when a.set_at is null then a.created_at else a.set_at end as at, a.set_by as by,
                        jsonb_build_object('id', a.id, 'name', a.name, 'purpose', a.purpose, 'required', a.required,
                                           'conversation_id', c.id, 'conversation_kind', c.kind) as data
                   from configuration_requests a join planning_conversations c on c.id = a.conversation_id"
            }
            Source::Attention => {
                "select a.dedupe_key as id, w.project_id, a.workstream_id, w.project_task_id as ticket_id, a.run_id, a.created_at as at, null::text as by,
                        jsonb_build_object('id', a.id, 'dedupe_key', a.dedupe_key, 'kind', a.kind, 'action', a.action, 'title', a.title, 'detail', a.detail) as data
                   from attention_items a join workstreams w on w.id = a.workstream_id"
            }
            Source::Review => {
                "select h.id, w.project_id, h.workstream_id, w.project_task_id as ticket_id, h.run_id, h.updated_at as at, null::text as by, 
                        jsonb_build_object('stage', h.stage, 'reviewed_head', h.reviewed_head, 'head', w.pr_status->>'headSha') as data
                   from review_handoffs h join workstreams w on w.id = h.workstream_id"
            }
            Source::Design => {
                "select r.id, r.project_id, null::text as workstream_id, r.project_task_id as ticket_id, null::text as run_id, v.created_at as at, null::text as by,
                        jsonb_build_object('review_id', r.id, 'title', r.title, 'gate', g.gate, 'stages', s.stages, 'approved', d.approved) as data
                   from design_reviews r
                   cross join (values ('g1','brief'), ('g2','directions'), ('g3','spec')) as g(gate, stage)
                   left join project_tasks t on t.id = r.project_task_id
                   cross join lateral (select max(created_at) as created_at from design_versions where review_id = r.id and stage = g.stage) v
                   cross join lateral (select coalesce(jsonb_agg(distinct stage), '[]') as stages from design_versions where review_id = r.id) s
                   cross join lateral (select coalesce(jsonb_agg(gate), '[]') as approved from design_gate_decisions where review_id = r.id and decision = 'approved') d"
            }
        }
    }

    fn waiting(self) -> String {
        let select = self.select();
        match self {
            Source::Approval => format!("{select} where a.status = 'pending' and not coalesce(w.archived, false)"),
            Source::Action => format!("{select} where a.status = 'pending' and a.decided_by is null"),
            Source::Setting => format!("{select} where a.status = 'pending'"),
            Source::Attention => format!("{select} where a.approval_id is null and not w.archived and not {}", wakes::with_the_project_manager()),
            Source::Review => format!("{select} where {}", review_handoffs::AWAITS_THE_USER),
            Source::Design => format!(
                "{select} where r.status <> 'handed_off' and v.created_at is not null and coalesce(t.status, '') not in ('done','cancelled')
                    and v.created_at > coalesce((select max(created_at) from design_gate_decisions where review_id = r.id and gate = g.gate), '-infinity')
                    and not exists (select 1 from chat_turns where review_id = r.id and status in ('queued','running'))"
            ),
        }
    }

    /// `$3` holds the actors that are the user.
    fn handled(self) -> String {
        match self {
            Source::Approval => format!("{} where a.status in ('approved','denied') and a.resolved_at is not null and a.resolved_by = any($3)", self.select()),
            Source::Action => format!("{} where a.status in ('applied','failed','dismissed') and a.decided_at is not null and a.decided_by = any($3)", self.select()),
            Source::Setting => format!("{} where a.status = 'set' and a.set_at is not null and a.set_by = any($3)", self.select()),
            Source::Attention => "select a.dedupe_key as id, w.project_id, a.workstream_id, w.project_task_id as ticket_id, a.run_id, a.resolved_at as at, a.resolved_by as by,
                        jsonb_build_object('kind', a.kind, 'dedupe_key', a.dedupe_key, 'title', a.title, 'decision', a.decision) as data
                   from resolved_attention_items a join workstreams w on w.id = a.workstream_id where a.resolved_by = any($3)"
                .into(),
            Source::Review => "select h.id, w.project_id, h.workstream_id, w.project_task_id as ticket_id, h.run_id, h.resolved_at as at, h.resolved_by as by,
                        jsonb_build_object('stage', h.stage, 'decision', h.resolved_with) as data
                   from review_handoffs h join workstreams w on w.id = h.workstream_id where h.resolved_at is not null and h.resolved_by = any($3)
                 union all
                 select h.id, w.project_id, h.workstream_id, w.project_task_id, h.run_id, p.created_at, p.actor_id,
                        jsonb_build_object('stage', p.stage, 'decision', case p.decision when 'approve' then 'approved' else 'changes_requested' end, 'note', p.comments)
                   from person_reviews p join review_handoffs h on h.id = p.handoff_id join workstreams w on w.id = h.workstream_id where p.actor_id = any($3)"
                .into(),
            Source::Design => "select r.id, r.project_id, null::text as workstream_id, r.project_task_id as ticket_id, null::text as run_id, d.created_at as at, d.actor_id as by,
                        jsonb_build_object('review_id', r.id, 'title', r.title, 'gate', d.gate, 'decision', d.decision, 'note', d.note) as data
                   from design_gate_decisions d join design_reviews r on r.id = d.review_id where d.actor_id = any($3)"
                .into(),
        }
    }

    fn item_id(self, id: &str, data: &Map<String, Value>) -> String {
        match self {
            Source::Attention => id.to_string(),
            Source::Design => format!("design:{id}:{}", text(data, "gate")),
            _ => format!("{}:{id}", self.name()),
        }
    }
}

fn text(data: &Map<String, Value>, key: &str) -> String {
    data.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
}

fn present(data: &Map<String, Value>, key: &str) -> Option<String> {
    Some(text(data, key)).filter(|value| !value.is_empty())
}

/// One wait, or one that was handled, as its table has it.
pub struct Found {
    pub source: Source,
    pub id: String,
    pub project_id: String,
    pub project_name: String,
    pub at: DateTime<Utc>,
    pub by: Option<String>,
    pub run_id: Option<String>,
    pub workstream_id: Option<String>,
    pub workstream_title: Option<String>,
    pub change_url: Option<String>,
    pub change_number: Option<i64>,
    pub ticket_id: Option<String>,
    pub ticket_title: Option<String>,
    pub ticket_identifier: Option<String>,
    pub delegation_id: Option<String>,
    /// The source's own columns.
    pub data: Map<String, Value>,
}

impl Found {
    fn read(row: &PgRow) -> Result<Found> {
        let text = |name: &str| row.try_get::<Option<String>, _>(name).map(|value| value.filter(|value| !value.is_empty()));
        let source: String = row.try_get("source")?;
        Ok(Found {
            source: Source::ALL.into_iter().find(|known| known.name() == source).ok_or_else(|| anyhow::anyhow!("an unknown kind of wait"))?,
            id: row.try_get("id")?,
            project_id: row.try_get("project_id")?,
            project_name: row.try_get("project_name")?,
            at: row.try_get("at")?,
            by: text("by")?,
            run_id: text("run_id")?,
            workstream_id: text("workstream_id")?,
            workstream_title: text("workstream_title")?,
            change_url: text("change_url")?,
            change_number: row.try_get::<Option<i32>, _>("change_number")?.map(i64::from),
            ticket_id: text("ticket_id")?,
            ticket_title: text("ticket_title")?,
            ticket_identifier: text("ticket_identifier")?,
            delegation_id: text("delegation_id")?,
            data: row.try_get::<Value, _>("data")?.as_object().cloned().unwrap_or_default(),
        })
    }

    /// A column that holds JSON, whichever way it was stored.
    pub fn object(&self, key: &str) -> Map<String, Value> {
        self.data.get(key).map(stored_json).and_then(|value| value.as_object().cloned()).unwrap_or_default()
    }

    fn item_id(&self) -> String {
        self.source.item_id(&self.id, &self.data)
    }

    fn chat(&self) -> Option<ChatPointer> {
        let pointer = |surface: &str, id: String| Some(ChatPointer { surface: surface.into(), id });
        if let Some(id) = present(&self.data, "conversation_id") {
            return pointer(planning_surface(present(&self.data, "conversation_kind").as_deref()).as_str(), id);
        }
        if let Some(id) = &self.workstream_id {
            return pointer("workstream", id.clone());
        }
        if let Some(id) = present(&self.data, "review_id") {
            return pointer("design", id);
        }
        let scope = self.object("scope");
        let chat = scope.get("chat")?.as_object()?;
        pointer(&present(chat, "surface")?, present(chat, "id")?)
    }

    fn links(&self) -> PendingLinks {
        let own = |source: Source| (self.source == source).then(|| self.id.clone());
        PendingLinks {
            workstream_id: self.workstream_id.clone(),
            delegation_id: self.delegation_id.clone(),
            ticket_id: self.ticket_id.clone().filter(|_| self.ticket_title.is_some()),
            ticket_identifier: self.ticket_identifier.clone(),
            chat: self.chat(),
            run_id: self.run_id.clone(),
            approval_id: own(Source::Approval),
            action_id: own(Source::Action),
            configuration_request_id: own(Source::Setting),
            design_review_id: present(&self.data, "review_id"),
            change_url: self.change_url.clone(),
            change_number: self.change_number.filter(|_| self.change_url.is_some()),
        }
    }

    fn subject(&self) -> Option<String> {
        self.ticket_title.clone().or_else(|| self.workstream_title.clone()).or_else(|| present(&self.data, "title").filter(|_| self.source == Source::Design))
    }

    fn wait(&self) -> Wait {
        let approval = self.source == Source::Approval;
        Wait {
            workstream: self.workstream_id.clone().unwrap_or_default(),
            id: text(&self.data, "id"),
            kind: if approval { "approval".into() } else { text(&self.data, "kind") },
            action: if approval { "approve".into() } else { text(&self.data, "action") },
            approval_action: if approval { text(&self.data, "action") } else { String::new() },
            dedupe_key: text(&self.data, "dedupe_key"),
            title: text(&self.data, "title"),
            detail: text(&self.data, "detail"),
        }
    }

    pub fn kind(&self) -> PendingKind {
        match self.source {
            Source::Approval => approval_actions(&self.wait(), None).0,
            Source::Action => proposal_kind(&text(&self.object("action"), "kind")),
            Source::Setting => PendingKind::Setting,
            Source::Attention => attention_kind(&self.wait()),
            Source::Review => review_kind(ReviewStage::from_wire(&text(&self.data, "stage"))),
            Source::Design => PendingKind::Design,
        }
    }

    fn head_moved(&self) -> bool {
        let head = |key: &str| present(&self.data, key);
        matches!((head("reviewed_head"), head("head")), (Some(reviewed), Some(head)) if reviewed != head)
    }

    /// Why this approved change is not the user's to merge as it is now.
    pub fn merge_blocked(&self) -> Option<String> {
        let head = |key: &str| present(&self.data, key);
        merge_blocked(head("reviewed_head").as_deref(), head("head").as_deref()).filter(|_| self.kind() == PendingKind::ReadyToMerge)
    }

    fn question(&self) -> Option<AgentQuestion> {
        (self.source == Source::Approval && text(&self.data, "action") == AGENT_QUESTION_ACTION).then(|| AgentQuestion::of_scope(&Value::Object(self.object("scope"))))
    }

    fn gate(&self) -> Option<DesignGate> {
        DesignGate::from_wire(&text(&self.data, "gate"))
    }

    fn title(&self, asked: Option<&Asked>) -> String {
        match self.source {
            Source::Approval => asked.map(|asked| asked.title.clone()).filter(|title| !title.is_empty()).unwrap_or_else(|| Variant::Approval.label().into()),
            Source::Action => sentence(&proposed(&self.object("action"), &self.ticket_title.as_ref().map_or_else(|| "a ticket".into(), |title| format!("\"{title}\"")))),
            Source::Setting => format!("Enter {}", text(&self.data, "name")),
            Source::Attention => text(&self.data, "title"),
            Source::Review => {
                let verb = if self.kind() == PendingKind::ReadyToMerge { "Merge" } else { "Review" };
                format!("{verb} {}", self.workstream_title.clone().unwrap_or_default())
            }
            Source::Design => self.gate().map_or("Decide on the design", gate_title).into(),
        }
    }
}

fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

/// What a proposal of the project manager does, as the end of "The project manager proposes to …".
pub fn proposed(action: &Map<String, Value>, ticket: &str) -> String {
    let title = clip(action.get("title"), 100);
    match action.get("kind").and_then(Value::as_str) {
        Some("create_task") => format!("create the ticket \"{title}\""),
        Some("update_task") => format!("update {ticket}"),
        Some("delegate") => format!("start a worker on {ticket}"),
        Some("decide_discovery") => format!("resolve the open discovery on {ticket}"),
        Some("refine_note") => format!("turn a note into the ticket \"{title}\""),
        kind => kind.unwrap_or("make a change").replace('_', " "),
    }
}

fn union(part: impl Fn(Source) -> String) -> String {
    Source::ALL.iter().map(|source| format!("select '{}' as source, s.* from ({}) s", source.name(), part(*source))).collect::<Vec<_>>().join("\nunion all\n")
}

/// `$1` is the owning profile and `$2` the project; null means any.
fn described(rows: &str, filter: &str) -> String {
    format!(
        "select x.source, x.id, x.project_id, p.name as project_name, x.at, x.by, x.run_id, x.workstream_id, ws.title as workstream_title, ws.pr_url as change_url,
                ws.pr_number as change_number, x.ticket_id, t.title as ticket_title, t.external_identifier as ticket_identifier, d.id as delegation_id, x.data
           from ({rows}) x
           join projects p on p.id = x.project_id
           left join workstreams ws on ws.id = x.workstream_id
           left join project_tasks t on t.id = x.ticket_id and t.project_id = x.project_id
           left join lateral (select id from delegations where workstream_id = x.workstream_id order by created_at desc, id desc limit 1) d on true
          where ($1::text is null or p.owner_profile_id = $1) and ($2::text is null or p.id = $2) {filter}"
    )
}

/// Everything that waits on the user, oldest first.
pub async fn waiting(db: &PgPool, owner: Option<&str>, project_id: Option<&str>) -> Result<Vec<Found>> {
    let sql = format!("{} order by x.at, (x.source || ':' || x.id) collate \"C\"", described(&union(Source::waiting), ""));
    let rows = sqlx::query(&sql).bind(owner).bind(project_id).fetch_all(db).await?;
    let mut found = rows.iter().map(Found::read).collect::<Result<Vec<_>>>()?;
    found.retain(|waits| waits.source != Source::Design || at_its_gate(&waits.data));
    Ok(found)
}

/// One approval or proposal, whatever became of it.
pub async fn one(db: &PgPool, source: Source, id: &str) -> Result<Option<Found>> {
    let sql = described(&format!("select '{}' as source, s.* from ({} where a.id = $3) s", source.name(), source.select()), "");
    sqlx::query(&sql).bind(None::<&str>).bind(None::<&str>).bind(id).fetch_optional(db).await?.as_ref().map(Found::read).transpose()
}

fn at_its_gate(data: &Map<String, Value>) -> bool {
    let has = |key: &str, wanted: &str| data.get(key).and_then(Value::as_array).is_some_and(|known| known.iter().any(|entry| entry == wanted));
    let gate = awaiting_gate(false, |stage: DesignStage| has("stages", stage.as_str()), |gate: DesignGate| has("approved", gate.as_str()));
    gate.is_some_and(|gate| gate.as_str() == text(data, "gate"))
}

struct Asked {
    title: String,
    detail: String,
}

/// What each of these approvals asked, by approval id.
async fn asked(db: &PgPool, found: &[Found]) -> Result<HashMap<String, Asked>> {
    let (mut surfaces, mut chats, mut ids) = (Vec::new(), Vec::new(), Vec::new());
    for item in found.iter().filter(|item| item.source == Source::Approval) {
        let Some(chat) = item.chat() else { continue };
        surfaces.push(chat.surface);
        chats.push(chat.id);
        ids.push(item.id.clone());
    }
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let payloads: Vec<Value> = sqlx::query_scalar(
        "select e.payload from (select distinct * from unnest($1::text[], $2::text[]) as c(surface, id)) c
           join events e on e.chat_surface = c.surface and e.chat_id = c.id
          where e.type = 'approval.requested' and e.payload->>'approvalId' = any($3)",
    )
    .bind(surfaces)
    .bind(chats)
    .bind(ids)
    .fetch_all(db)
    .await?;
    Ok(payloads
        .iter()
        .filter_map(|payload| {
            let payload = stored_json(payload);
            let payload = payload.as_object()?;
            Some((present(payload, "approvalId")?, Asked { title: text(payload, "title"), detail: text(payload, "detail") }))
        })
        .collect())
}

fn item(found: &Found, asked: Option<&Asked>, review: Option<DelegationReview>, setting: Option<ConfigurationRequestView>, now: DateTime<Utc>) -> PendingItem {
    let options = found.question().map(|question| question.options);
    let (detail, actions) = match found.source {
        Source::Approval => {
            let scope = found.object("scope");
            let actions = match &options {
                Some(options) => question_actions(options.len()),
                None => approval_actions(&found.wait(), scope.get("rule").and_then(Value::as_str)).1,
            };
            (asked.map(|asked| asked.detail.clone()).unwrap_or_default(), actions)
        }
        Source::Action => (text(&found.data, "reason"), vec![Action::Apply, Action::Dismiss]),
        Source::Setting => (text(&found.data, "purpose"), vec![Action::SetValue]),
        Source::Attention => (text(&found.data, "detail"), NeedsAction::of_wait(&found.wait()).actions),
        Source::Review => {
            let can_merge = found.change_url.is_some() && found.merge_blocked().is_none();
            let can_approve = found.change_url.is_some() && present(&found.data, "head").is_some();
            (review.as_ref().and_then(|review| review.summary.clone()).unwrap_or_default(), review_actions(found.kind(), can_merge, can_approve))
        }
        Source::Design => (String::new(), found.gate().map(gate_actions).unwrap_or_default()),
    };
    PendingItem {
        id: found.item_id(),
        kind: found.kind(),
        project_id: found.project_id.clone(),
        project_name: found.project_name.clone(),
        title: found.title(asked),
        subject: found.subject(),
        detail,
        since: iso(found.at),
        age_seconds: (now - found.at).num_seconds().max(0),
        links: found.links(),
        actions,
        options: options.unwrap_or_default(),
        approval: (found.source == Source::Approval).then(|| PendingApproval { action: text(&found.data, "action"), scope: found.object("scope") }),
        proposal: (found.source == Source::Action).then(|| found.object("action")),
        setting,
        review,
        head: present(&found.data, "head").filter(|_| found.source == Source::Review),
        head_moved: found.head_moved(),
        merge_blocked: found.merge_blocked(),
    }
}

/// Everything that waits on the user in this profile's projects, or in one of them.
pub async fn feed(db: &PgPool, owner: &str, project_id: Option<&str>) -> Result<PendingFeed> {
    let mut found = waiting(db, Some(owner), project_id).await?;
    let starts: HashSet<String> =
        found.iter().filter(|item| item.source == Source::Action && text(&item.object("action"), "kind") == "delegate").map(|item| item.project_id.clone()).collect();
    if !starts.is_empty() {
        for project in &starts {
            planning::reconcile_delegations(db, project).await?;
        }
        found = waiting(db, Some(owner), project_id).await?;
    }
    let asked = asked(db, &found).await?;
    let reviewed: Vec<String> = found.iter().filter(|item| item.source == Source::Review).filter_map(|item| item.workstream_id.clone()).collect();
    let mut reviews = if reviewed.is_empty() { HashMap::new() } else { review_handoffs::latest(&mut *db.acquire().await?, &reviewed).await? };
    let requested: Vec<String> = found.iter().filter(|item| item.source == Source::Setting).map(|item| item.id.clone()).collect();
    let mut settings = if requested.is_empty() { HashMap::new() } else { configuration::requests(db, &requested).await? };
    let now = Utc::now();
    let items: Vec<PendingItem> = found
        .iter()
        .map(|waits| {
            let review = waits.workstream_id.as_ref().filter(|_| waits.source == Source::Review).and_then(|id| reviews.remove(id));
            let setting = settings.remove(&waits.id).filter(|_| waits.source == Source::Setting);
            item(waits, asked.get(&waits.id).filter(|_| waits.source == Source::Approval), review, setting, now)
        })
        .collect();
    Ok(PendingFeed { count: items.len() as i64, items })
}

/// The title of what has waited longest in each project, and since when.
pub async fn oldest(db: &PgPool, owner: Option<&str>, project_id: Option<&str>) -> Result<HashMap<String, (String, DateTime<Utc>)>> {
    let mut seen = HashSet::new();
    let mut found = waiting(db, owner, project_id).await?;
    found.retain(|item| seen.insert(item.project_id.clone()));
    let asked = asked(db, &found).await?;
    Ok(found.iter().map(|item| (item.project_id.clone(), (item.title(asked.get(&item.id)), item.at))).collect())
}

const USER_ACTORS: [&str; 2] = [HandledBy::USER_ACTOR, HandledBy::VOICE_ACTOR];

pub const HANDLED_PAGE: i64 = 50;
pub const HANDLED_PAGE_MAX: i64 = 200;

/// Where a page of the history starts: before this moment and, at that moment, this row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    at: DateTime<Utc>,
    key: String,
}

impl Cursor {
    pub fn parse(text: &str) -> Option<Cursor> {
        let (micros, key) = text.split_once('~')?;
        Some(Cursor { at: DateTime::from_timestamp_micros(micros.parse().ok()?)?, key: key.to_string() })
    }

    fn of(found: &Found) -> String {
        format!("{}~{}:{}", found.at.timestamp_micros(), found.source.name(), found.id)
    }
}

/// What the user handled, newest first.
pub async fn handled(db: &PgPool, owner: &str, project_id: Option<&str>, before: Option<&Cursor>, limit: i64) -> Result<HandledFeed> {
    let key = "(x.source || ':' || x.id) collate \"C\"";
    let sql = format!(
        "{} order by x.at desc, {key} desc limit $6",
        described(&union(Source::handled), &format!("and ($4::timestamptz is null or x.at < $4 or (x.at = $4 and {key} < $5))"))
    );
    let rows = sqlx::query(&sql)
        .bind(owner)
        .bind(project_id)
        .bind(USER_ACTORS.map(str::to_string).to_vec())
        .bind(before.map(|cursor| cursor.at))
        .bind(before.map(|cursor| cursor.key.clone()))
        .bind(limit + 1)
        .fetch_all(db)
        .await?;
    let more = rows.len() as i64 > limit;
    let found = rows.iter().take(limit as usize).map(Found::read).collect::<Result<Vec<_>>>()?;
    let asked = asked(db, &found).await?;
    Ok(HandledFeed {
        next_cursor: found.last().filter(|_| more).map(Cursor::of),
        items: found.iter().filter_map(|item| handled_item(item, asked.get(&item.id))).collect(),
    })
}

fn decided(found: &Found) -> (HandledDecision, String, Option<String>) {
    let plain = |decision: HandledDecision, note| (decision, decision_outcome(decision).to_string(), note);
    let stored = || HandledDecision::from_wire(&text(&found.data, "decision")).unwrap_or(HandledDecision::Resolved);
    match found.source {
        Source::Approval if matches!(text(&found.data, "action").as_str(), AGENT_QUESTION_ACTION | DISCOVERY_CHOICE_ACTION) && text(&found.data, "status") == "approved" => {
            let scope = found.object("scope");
            let number = scope.get("option").and_then(Value::as_i64);
            let chosen = scope.get("options").and_then(Value::as_array).into_iter().flatten().find(|option| number.is_some() && option["number"].as_i64() == number);
            let answer = chosen.and_then(|option| option["title"].as_str()).filter(|title| !title.is_empty());
            let outcome = answer.map_or_else(|| decision_outcome(HandledDecision::Answered).to_string(), |answer| format!("Answered: {answer}"));
            (HandledDecision::Answered, outcome, present(&found.data, "note"))
        }
        Source::Approval => plain(if text(&found.data, "status") == "approved" { HandledDecision::Approved } else { HandledDecision::Denied }, present(&found.data, "note")),
        Source::Action => {
            let (decision, outcome) = proposal_outcome(&text(&found.object("action"), "kind"), &text(&found.data, "status"), found.data.get("error").and_then(Value::as_str));
            (decision, outcome, None)
        }
        Source::Setting => plain(HandledDecision::Provided, None),
        Source::Attention | Source::Review => plain(stored(), present(&found.data, "note")),
        Source::Design => plain(if text(&found.data, "decision") == "approved" { HandledDecision::Approved } else { HandledDecision::ChangesRequested }, present(&found.data, "note")),
    }
}

fn handled_item(found: &Found, asked: Option<&Asked>) -> Option<HandledItem> {
    let (decision, outcome, note) = decided(found);
    Some(HandledItem {
        id: found.item_id(),
        kind: found.kind(),
        project_id: found.project_id.clone(),
        project_name: found.project_name.clone(),
        title: found.title(asked),
        subject: found.subject(),
        decision,
        outcome,
        note,
        handled_by: HandledBy::of_actor(found.by.as_deref()?)?,
        handled_at: iso(found.at),
        links: found.links(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cursor_names_a_moment_and_a_row() {
        let cursor = Cursor::parse("1766620800000001~approval:apv_1").unwrap();
        assert_eq!((cursor.at.timestamp_micros(), cursor.key.as_str()), (1_766_620_800_000_001, "approval:apv_1"));
        assert_eq!(Cursor::parse("soon"), None);
        assert_eq!(Cursor::parse("soon~approval:apv_1"), None);
    }

    #[test]
    fn a_title_starts_with_a_capital() {
        assert_eq!(sentence("start a worker on \"Add search\""), "Start a worker on \"Add search\"");
        assert_eq!(sentence(""), "");
    }
}
