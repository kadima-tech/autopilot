-- Additive migrations, applied in order after the tables of `schema.sql`.
--
-- `create table if not exists` cannot evolve an existing database. Every
-- statement here must be a no-op when already applied so boot stays
-- replayable. Each one starts at a `-- migration` line and runs on its own.

-- migration
-- Which application an environment belongs to, how its deployed version is
-- read (release flow) and what automatic detection found. Null for an
-- environment declared before detection existed.
alter table project_environments add column if not exists repository_id text references repos(id) on delete set null

-- migration
alter table project_environments add column if not exists release_flow jsonb

-- migration
alter table project_environments add column if not exists detection jsonb

-- migration
-- The ticket as the run started from it (`RunTaskSnapshot`). Null for a run
-- that predates snapshots or has no linked ticket; never backfilled, since
-- the live ticket is not what that run was given.
alter table runs add column if not exists task_snapshot jsonb

-- migration
-- What the run was given and could reach when it was leased (`RunContextSnapshot`).
-- Null for a run that predates capture; never backfilled from live state.
alter table runs add column if not exists context_snapshot jsonb

-- migration
-- A named failure state the clients can act on (`design_missing`), beside
-- the human message in `error`. Null for every other failure.
alter table runs add column if not exists error_code text

-- migration
-- Distinguish a conflict-resolution turn from ordinary work. Old rows are
-- ordinary work, which is the safe default.
alter table runs add column if not exists mode text not null default 'work'

-- migration
-- Images wait with the message they were sent with.
alter table chat_pending_messages add column if not exists attachments jsonb not null default '[]'::jsonb

-- migration
create table if not exists planning_plans (
 project_id text primary key references projects(id) on delete cascade,
 body text not null, revision integer not null default 1,
 updated_at timestamptz not null default now()
);

-- migration
alter table workstreams add column if not exists pr_number integer

-- migration
alter table workstreams add column if not exists pr_provider text

-- migration
alter table repos add column if not exists provider text

-- migration
alter table repos add column if not exists ci_provider text

-- migration
alter table repos add column if not exists ci_target text

-- migration
alter table runs add column if not exists profile_id text

-- migration
-- Consumption is additive so an existing install keeps its runs; null is
-- "not measured" and is labelled in the UI rather than rendered as zero.
alter table runs add column if not exists input_tokens bigint

-- migration
alter table runs add column if not exists output_tokens bigint

-- migration
alter table runs add column if not exists cost_usd numeric(14,6)

-- migration
alter table runs add column if not exists duration_ms bigint

-- migration
alter table runs add column if not exists usage_source text

-- migration
alter table runs add column if not exists usage_detail text

-- migration
alter table runs add column if not exists usage_recorded_at timestamptz

-- migration
alter table harness_profiles add column if not exists settings jsonb not null default '{}'::jsonb

-- migration
alter table projects add column if not exists organization text

-- migration
alter table projects add column if not exists sort_order integer not null default 0

-- migration
alter table projects add column if not exists external_source text

-- migration
alter table projects add column if not exists external_id text

-- migration
alter table projects add column if not exists workspace_count integer not null default 0

-- migration
alter table projects add column if not exists open_workspace_count integer not null default 0

-- migration
alter table projects add column if not exists last_active_at timestamptz

-- migration
-- A project is the container above repositories; these columns describe the
-- container itself rather than whichever repository used to stand in for it.
alter table projects add column if not exists description text not null default ''

-- migration
-- Existing projects are ongoing, so the default preserves what users saw.
alter table projects add column if not exists stage text not null default 'active'

-- migration
alter table projects add column if not exists configuration jsonb not null default '{}'::jsonb

-- migration
alter table projects add column if not exists updated_at timestamptz not null default now()

-- migration
-- Repositories are ordered within a project and can be added after creation.
alter table repos add column if not exists sort_order integer not null default 0

-- migration
alter table repos add column if not exists updated_at timestamptz not null default now()

-- migration
create index if not exists repos_project_idx on repos (project_id, sort_order, created_at)

-- migration
alter table repos add column if not exists source_path text

-- migration
alter table workstreams add column if not exists external_source text

-- migration
alter table workstreams add column if not exists external_id text

-- migration
create unique index if not exists projects_external_idx on projects (external_source, external_id)

-- migration
-- Only an imported Conductor workspace is unique by external id. A GitHub
-- issue can legitimately own several workstreams (a retry or a continuation),
-- and they all point at the same issue. The old unqualified index made the
-- second one fail with a duplicate-key error instead of creating it.
drop index if exists workstreams_external_idx

-- migration
create unique index if not exists workstreams_conductor_external_idx
     on workstreams (external_source, external_id)
     where external_source = 'conductor' and external_id is not null

-- migration
-- "Running" absorbed the retired "in_progress" state. Normalize rows written
-- before the projection rebuild replays their import events, so no legacy row
-- is stranded outside every status filter.
update workstreams set status = 'running' where status = 'in_progress'

-- migration
alter table leases add column if not exists tool_token text

-- migration
-- A lease belongs to one worker process, not to a runtime id that a restart
-- preserves. The incarnation lets a reconnecting process adopt only work it
-- is still running; a new process revokes the previous one's leases.
alter table leases add column if not exists runtime_incarnation text

-- migration
-- A git-transport lease can be reconstructed after an API restart: the token
-- and the ref the worker pushes to must survive the process, or its next
-- fetch/push and the completion integration would fail.
alter table leases add column if not exists git jsonb

-- migration
-- Last provider reading for a linked change request. Mergeability is external
-- state, so it is cached rather than derived from the event log.
alter table workstreams add column if not exists pr_status jsonb

-- migration
-- The harness/model of a session adopted from an external tool (Conductor).
-- A workstream has no run yet in that case, so the session cannot live on the
-- run row; it is read for display and for the next turn's routing.
alter table workstreams add column if not exists imported_session jsonb

-- migration
-- The source tool's checkout for an imported workstream. Its working tree
-- holds changes that were never committed, so the diff view must read it
-- directly rather than pretending an empty mirror branch is the whole story.
alter table workstreams add column if not exists external_path text

-- migration
-- False while a new workstream's mirror, base and branch are still being
-- prepared; its runs are not leased until then.
alter table workstreams add column if not exists repo_ready boolean not null default true

-- migration
-- Where the branch lives: 'forge' (the worker pushes it there; the control
-- plane keeps only head_sha) or 'mirror'. Null until a runtime first claims it.
alter table workstreams add column if not exists workspace_mode text

-- migration
alter table workstreams add column if not exists head_sha text

-- migration
-- The base commit the branch was created from. A merge moves the base onto
-- the branch, after which the fork point cannot be recovered from the refs;
-- the Changes panel needs it to keep showing the work that was merged.
alter table workstreams add column if not exists branch_base_sha text

-- migration
-- The runtime whose checkout alone holds commits of this workstream that
-- did not reach the remote, and their head. Its runs go only to that runtime.
alter table workstreams add column if not exists unpushed_runtime_id text

-- migration
alter table workstreams add column if not exists unpushed_sha text

-- migration
-- Set when the forge refused those commits in a way pushing again would repeat.
alter table workstreams add column if not exists unpushed_refused text

-- migration
-- The seq of the last event the projection folded in.
alter table workstreams add column if not exists version bigint not null default 0

-- migration
-- A commit a run made that may not have left its computer; head_sha is what is known to have.
alter table run_checkpoints add column if not exists local_head_sha text

-- migration
-- The branch's CI as last observed (`ci.observed`).
alter table workstreams add column if not exists ci_status jsonb

-- migration
-- A workstream can execute one planning task. The FK is nullable because
-- imported/standalone workstreams were never planned on the board.
alter table workstreams add column if not exists project_task_id text references project_tasks(id) on delete set null

-- migration
create index if not exists workstreams_project_task_idx on workstreams (project_task_id)

-- migration
-- The external identity is only unique while it exists; local tasks keep a
-- null source/id pair and must not collide with each other.
create unique index if not exists project_tasks_external_idx on project_tasks (external_source, external_id) where external_id is not null

-- migration
-- Two-way tracker sync needs the provider's ticket key, workflow state,
-- assignee and the last agreed snapshot. All are additive so databases
-- created by the local-only board keep working.
alter table project_tasks add column if not exists external_identifier text

-- migration
alter table project_tasks add column if not exists external_number integer

-- migration
alter table project_tasks add column if not exists external_state_id text

-- migration
alter table project_tasks add column if not exists external_state_name text

-- migration
alter table project_tasks add column if not exists external_state_type text

-- migration
alter table project_tasks add column if not exists external_updated_at timestamptz

-- migration
alter table project_tasks add column if not exists assignee_id text

-- migration
alter table project_tasks add column if not exists assignee_name text

-- migration
alter table project_tasks add column if not exists assignee_email text

-- migration
-- A ticket may pin its worker harness/account/model; null means the project
-- worker default. Runs keep their own copy, so changing this never rewrites
-- a run that already started.
alter table project_tasks add column if not exists worker_adapter text

-- migration
alter table project_tasks add column if not exists worker_model text

-- migration
alter table project_tasks add column if not exists worker_profile_id text

-- migration
-- The project application (configuration.applications id) a ticket's work
-- belongs to; null means the project's only application.
alter table project_tasks add column if not exists application_id text

-- migration
alter table project_tasks add column if not exists sync_state jsonb not null default '{}'::jsonb

-- migration
alter table project_tasks add column if not exists last_synced_at timestamptz

-- migration
-- Ignoring is display state, so it lives outside status and the sync
-- snapshot. A sync that pulls the same issue leaves this column alone.
alter table project_tasks add column if not exists ignored_at timestamptz

-- migration
create index if not exists project_tasks_assignee_idx on project_tasks (assignee_id)

-- migration
-- Integrations are project-scoped. They were introduced after the first
-- planning board, so an install that already has data needs the table too.
create table if not exists project_integrations (
     id            text primary key,
     project_id    text not null references projects(id) on delete cascade,
     provider      text not null,
     name          text not null default '',
     enabled       boolean not null default true,
     config        jsonb not null default '{}'::jsonb,
     status        jsonb not null default '{}'::jsonb,
     last_synced_at timestamptz,
     created_at    timestamptz not null default now(),
     updated_at    timestamptz not null default now()
   )

-- migration
create index if not exists project_integrations_project_idx on project_integrations (project_id, provider)

-- migration
create unique index if not exists project_integrations_project_provider_name_idx
     on project_integrations (project_id, provider, name)

-- migration
-- One live worker-start proposal per ticket. The column is denormalized from
-- the action JSON so reconciliation and apply checks can use an index; rows
-- stay behind when superseded so the decision history is not erased.
alter table planning_actions add column if not exists project_task_id text

-- migration
update planning_actions set project_task_id = action->>'taskId'
     where project_task_id is null and action ? 'taskId'

-- migration
create index if not exists planning_actions_task_idx on planning_actions (project_task_id, status)

-- migration
-- The ticket a request was raised for before its work starts (discovery's missing credentials).
alter table configuration_requests add column if not exists project_task_id text

-- migration
-- Normalize duplicates that predate the supersession rule. A later read
-- reconciliation repeats this for rows inserted by an older build.
update planning_actions a set status = 'superseded',
     result = coalesce(a.result, '{}'::jsonb) || jsonb_build_object(
       'ok', false,
       'error', 'Replaced by a newer worker-start proposal for this ticket.')
     where a.status = 'pending' and a.action->>'kind' = 'delegate' and exists (
       select 1 from planning_actions b
        where b.status = 'pending' and b.action->>'kind' = 'delegate'
          and b.action->>'taskId' = a.action->>'taskId'
          and (b.created_at > a.created_at or (b.created_at = a.created_at and b.id > a.id))
     )

-- migration
-- A proposal for a ticket that already has live work can never start another
-- worker, so it is resolved rather than shown as an actionable duplicate.
update planning_actions a set status = 'superseded',
     result = coalesce(a.result, '{}'::jsonb) || jsonb_build_object(
       'ok', false,
       'error', 'This ticket already has an active worker, so this proposal can no longer start one.')
     where a.status = 'pending' and a.action->>'kind' = 'delegate' and exists (
       select 1 from workstreams w
        where w.project_task_id = a.action->>'taskId' and w.archived = false
          and w.status in ('queued','running','in_progress','needs_action','ready_for_review','ready_to_merge')
     )

-- migration
-- Design review v1 introduced its tables after the first planning board.
-- These statements are no-ops when the schema already created them.
create table if not exists design_reviews (
     id                       text primary key,
     project_id               text not null references projects(id) on delete cascade,
     project_task_id          text references project_tasks(id) on delete set null,
     title                    text not null,
     brief                    text not null,
     mode                     text not null,
     pack_id                  text,
     status                   text not null default 'in_progress',
     stage                    text not null default 'brief',
     chosen_direction_id      text,
     chosen_direction_version_id text,
     pinned_spec_version_id   text,
     handoff_version_id       text,
     handoff_project_task_id  text references project_tasks(id) on delete set null,
     last_error               text,
     created_at               timestamptz not null default now(),
     updated_at               timestamptz not null default now()
   )

-- migration
create index if not exists design_reviews_project_idx on design_reviews (project_id, updated_at desc)

-- migration
create index if not exists design_reviews_task_idx on design_reviews (project_task_id, updated_at desc)

-- migration
create table if not exists design_versions (
     id             text primary key,
     review_id      text not null references design_reviews(id) on delete cascade,
     stage          text not null,
     version        integer not null,
     artifact       jsonb not null,
     mode           text not null,
     pack_id        text,
     harness        text not null,
     harness_reason text not null,
     generator      text not null default 'builtin-v1',
     prompt         text not null default '',
     notes          text not null default '',
     status         text not null default 'draft',
     approved_at    timestamptz,
     approved_by    text,
     created_at     timestamptz not null default now(),
     unique (review_id, stage, version)
   )

-- migration
create index if not exists design_versions_review_idx on design_versions (review_id, stage, version)

-- migration
create table if not exists design_gate_decisions (
     id           text primary key,
     review_id    text not null references design_reviews(id) on delete cascade,
     gate         text not null,
     version_id   text not null references design_versions(id) on delete cascade,
     decision     text not null,
     direction_id text,
     note         text not null default '',
     actor_id     text not null default 'local-user',
     created_at   timestamptz not null default now()
   )

-- migration
create index if not exists design_gate_review_idx on design_gate_decisions (review_id, gate, created_at)

-- migration
create unique index if not exists design_gate_approved_idx
     on design_gate_decisions (review_id, gate) where decision = 'approved'

-- migration
-- Design work became feature-scoped: a real design ticket is linked to the
-- feature/implementation ticket it serves, and the review is owned by that
-- design ticket. Everything is additive so a v1 project-level review can be
-- backfilled into a design ticket at boot (see design-tickets.ts).
-- Attachment bytes moved out of the database; these describe where they went.
alter table attachments add column if not exists storage text not null default 'db'

-- migration
alter table attachments add column if not exists sha256 text

-- migration
alter table attachments alter column data drop not null

-- migration
create index if not exists attachments_sha_idx on attachments (sha256)

-- migration
alter table project_tasks add column if not exists kind text not null default 'feature'

-- migration
alter table project_tasks add column if not exists needs_design boolean not null default false

-- migration
alter table project_tasks add column if not exists design_skipped_at timestamptz

-- migration
alter table project_tasks add column if not exists design_skipped_by text

-- migration
alter table project_tasks add column if not exists design_skip_reason text

-- migration
alter table project_tasks add column if not exists discovery jsonb

-- migration
alter table project_tasks add column if not exists investigation jsonb

-- migration
alter table project_tasks add column if not exists design_for_task_id text references project_tasks(id) on delete set null

-- migration
alter table project_tasks add column if not exists design_intent text

-- migration
alter table project_tasks add column if not exists design_mode text

-- migration
alter table project_tasks add column if not exists design_pack_id text

-- migration
alter table project_tasks add column if not exists design_spec_version_id text

-- migration
alter table project_tasks add column if not exists design_spec_review_id text

-- migration
alter table design_reviews add column if not exists design_for_task_id text references project_tasks(id) on delete set null

-- migration
alter table design_reviews add column if not exists intent text not null default 'new_feature'

-- migration
alter table design_reviews add column if not exists context jsonb not null default '{}'::jsonb

-- migration
alter table design_reviews add column if not exists grounding jsonb not null default '{}'::jsonb

-- migration
alter table design_reviews add column if not exists design_count integer not null default 4

-- migration
create table if not exists design_direction_decisions (
     id           text primary key,
     review_id    text not null references design_reviews(id) on delete cascade,
     version_id   text not null references design_versions(id) on delete cascade,
     direction_id text not null,
     decision     text not null,
     note         text not null default '',
     actor_id     text not null default 'local-user',
     created_at   timestamptz not null default now(),
     check (decision in ('keep','discard')),
     unique (version_id, direction_id)
   )

-- migration
create index if not exists design_direction_review_idx
     on design_direction_decisions (review_id, version_id, created_at)

-- migration
create index if not exists design_reviews_feature_idx on design_reviews (design_for_task_id, updated_at desc)

-- migration
create index if not exists project_tasks_kind_idx on project_tasks (project_id, kind, status)

-- migration
-- Exactly one design ticket may serve a feature. The partial predicate keeps
-- ordinary feature tickets (null link) out of the constraint.
create unique index if not exists project_tasks_one_design_per_feature_idx
     on project_tasks (design_for_task_id) where kind = 'design' and design_for_task_id is not null

-- migration
-- Rough notes were introduced after the first planning board. The table and
-- its indexes are additive; no existing task/project column changes.
create table if not exists project_notes (
     id                text primary key,
     project_id        text not null references projects(id) on delete cascade,
     title             text not null default '',
     body              text not null default '',
     status            text not null default 'raw',
     promoted_task_id  text references project_tasks(id) on delete set null,
     promoted_at       timestamptz,
     archived_at       timestamptz,
     archived_from     text,
     revision          integer not null default 1,
     created_by        text not null default 'local-user',
     updated_by        text not null default 'local-user',
     created_at        timestamptz not null default now(),
     updated_at        timestamptz not null default now(),
     check (status in ('raw', 'shaping', 'promoted', 'archived')),
     check (archived_from is null or archived_from in ('raw', 'shaping')),
     check (title <> '' or body <> '')
   )

-- migration
create index if not exists project_notes_project_updated_idx
     on project_notes (project_id, updated_at desc)

-- migration
create index if not exists project_notes_project_status_idx
     on project_notes (project_id, status, updated_at desc)

-- migration
create unique index if not exists project_notes_promoted_task_idx
     on project_notes (promoted_task_id) where promoted_task_id is not null

-- migration
-- A note may produce several tickets, so the single promoted_task_id pointer
-- is joined by a link table. It is also the backlink collection on the
-- archived note. proposal_id makes a raced approval idempotent.
create table if not exists project_note_tickets (
     id          text primary key,
     project_id  text not null references projects(id) on delete cascade,
     note_id     text not null references project_notes(id) on delete cascade,
     task_id     text not null references project_tasks(id) on delete cascade,
     proposal_id text,
     created_at  timestamptz not null default now(),
     unique (note_id, task_id),
     unique (task_id)
   )

-- migration
create index if not exists project_note_tickets_note_idx
     on project_note_tickets (note_id, created_at)

-- migration
create unique index if not exists project_note_tickets_proposal_idx
     on project_note_tickets (proposal_id) where proposal_id is not null

-- migration
insert into project_note_tickets(id, project_id, note_id, task_id, proposal_id)
     select 'pnt_' || md5(id || ':' || promoted_task_id), project_id, id, promoted_task_id, null
       from project_notes
      where promoted_task_id is not null
     on conflict do nothing

-- migration
-- Promotion archives the source note. Convert legacy `promoted` rows so one
-- lifecycle rule covers every promoted note, and keep the backlink intact.
update project_notes
      set status = 'archived',
          archived_at = coalesce(archived_at, promoted_at, now()),
          archived_from = null
    where status = 'promoted'

-- migration
alter table project_notes add column if not exists dismissed_at timestamptz

-- migration
alter table project_notes add column if not exists dismissed_reason text

-- migration
alter table project_notes add column if not exists dismissed_from text

-- migration
alter table project_notes drop constraint if exists project_notes_status_check

-- migration
alter table project_notes add constraint project_notes_status_check
     check (status in ('raw','shaping','promoted','archived','dismissed'))

-- migration
alter table project_notes drop constraint if exists project_notes_dismissed_from_check

-- migration
alter table project_notes add constraint project_notes_dismissed_from_check
     check (dismissed_from is null or dismissed_from in ('raw','shaping'))

-- migration
-- Refinement session scope and per-note state. Proposals stay in
-- planning_actions; these rows only answer "what was in this session and
-- what happened to each note" after a reload.
create table if not exists note_refinement_sessions (
     id text primary key,
     project_id text not null references projects(id) on delete cascade,
     conversation_id text not null references planning_conversations(id) on delete cascade,
     status text not null default 'open',
     created_at timestamptz not null default now(),
     updated_at timestamptz not null default now(),
     check (status in ('open','completed'))
   )

-- migration
create index if not exists note_refinement_sessions_conversation_idx
     on note_refinement_sessions (conversation_id, created_at desc)

-- migration
create table if not exists note_refinement_items (
     id text primary key,
     session_id text not null references note_refinement_sessions(id) on delete cascade,
     note_id text not null references project_notes(id) on delete cascade,
     state text not null default 'proposed',
     reason text not null default '',
     created_at timestamptz not null default now(),
     updated_at timestamptz not null default now(),
     unique (session_id, note_id),
     check (state in ('proposed','dismissed','promoted'))
   )

-- migration
create index if not exists note_refinement_items_note_idx
     on note_refinement_items (note_id)

-- migration
create table if not exists note_refinement_revisions (
     id text primary key,
     session_id text not null references note_refinement_sessions(id) on delete cascade,
     action_id text not null,
     kind text not null,
     reason text not null default '',
     fields jsonb not null default '[]'::jsonb,
     related_action_ids jsonb not null default '[]'::jsonb,
     created_at timestamptz not null default now(),
     check (kind in ('revised','split','merged','dropped'))
   )

-- migration
create index if not exists note_refinement_revisions_session_idx
     on note_refinement_revisions (session_id, created_at)

-- migration
-- Global capture extends the existing note model additively. The note content
-- still lands in project_notes; only routing/provenance columns are added.
alter table project_notes add column if not exists capture_id text

-- migration
alter table project_notes add column if not exists captured_via text

-- migration
alter table project_notes add column if not exists route_basis text

-- migration
alter table project_notes add column if not exists route_confidence numeric

-- migration
alter table project_notes add column if not exists route_shorthand text

-- migration
create unique index if not exists project_notes_capture_idx
     on project_notes (capture_id) where capture_id is not null

-- migration
-- PM chat note creation is idempotent per (conversation, request, item), so
-- a retried batch returns the notes it already filed instead of duplicating
-- them. The index is partial because ordinary notes have no origin key.
alter table project_notes add column if not exists origin_key text

-- migration
create unique index if not exists project_notes_origin_key_idx
     on project_notes (origin_key) where origin_key is not null

-- migration
create table if not exists note_captures (
     id                text primary key,
     title             text not null default '',
     body              text not null,
     status            text not null default 'pending',
     project_id        text references projects(id) on delete set null,
     project_note_id   text references project_notes(id) on delete set null,
     route_basis       text,
     route_confidence  numeric,
     route_shorthand   text,
     reason            text,
     error             text,
     candidates        jsonb not null default '[]'::jsonb,
     acknowledged_at   timestamptz,
     created_by        text not null default 'local-user',
     created_at        timestamptz not null default now(),
     updated_at        timestamptz not null default now(),
     filed_at          timestamptz,
     check (status in ('pending', 'filed', 'needs_project', 'failed')),
     check (title <> '' or body <> '')
   )

-- migration
create index if not exists note_captures_status_idx
     on note_captures (status, created_at desc)

-- migration
create index if not exists note_captures_project_note_idx
     on note_captures (project_note_id)

-- migration
create table if not exists project_note_transfers (
     id                text primary key,
     note_id           text not null references project_notes(id) on delete cascade,
     from_project_id   text not null,
     to_project_id     text not null,
     moved_by          text not null default 'local-user',
     moved_at          timestamptz not null default now(),
     note_revision     integer not null default 1
   )

-- migration
create index if not exists project_note_transfers_note_idx
     on project_note_transfers (note_id, moved_at asc)

-- migration
-- External MCP access is a small settings extension over the existing
-- single-user boundary, not a new admin/role model. These tables are also
-- declared in SCHEMA; the migrations make them explicit for older installs.
alter table planning_conversations add column if not exists kind text not null default 'pm'

-- migration
create unique index if not exists planning_conversations_external_idx
     on planning_conversations(project_id) where kind = 'mcp'

-- migration
-- One canvas agent per project, and one design sub-agent per design ticket.
alter table planning_conversations add column if not exists design_task_id text references project_tasks(id) on delete cascade

-- migration
drop index if exists planning_conversations_canvas_idx

-- migration
create unique index if not exists planning_conversations_project_canvas_idx
     on planning_conversations(project_id) where kind = 'canvas' and design_task_id is null

-- migration
create unique index if not exists planning_conversations_ticket_canvas_idx
     on planning_conversations(design_task_id) where kind = 'canvas' and design_task_id is not null

-- migration
alter table planning_actions add column if not exists actor_kind text

-- migration
alter table planning_actions add column if not exists actor_id text

-- migration
alter table planning_actions add column if not exists actor_name text

-- migration
create table if not exists mcp_clients (
     id            text primary key,
     name          text not null,
     token_hash    text not null unique,
     token_prefix  text not null,
     created_by    text not null default 'local-user',
     last_used_at  timestamptz,
     revoked_at    timestamptz,
     revoked_by    text,
     created_at    timestamptz not null default now()
   )

-- migration
create table if not exists mcp_grants (
     id          text primary key,
     client_id   text not null references mcp_clients(id) on delete cascade,
     project_id  text not null references projects(id) on delete cascade,
     scopes      jsonb not null default '[]'::jsonb,
     created_by  text not null default 'local-user',
     revoked_at  timestamptz,
     revoked_by  text,
     created_at  timestamptz not null default now(),
     updated_at  timestamptz not null default now(),
     unique (client_id, project_id)
   )

-- migration
create index if not exists mcp_grants_project_idx on mcp_grants (project_id, client_id)

-- migration
create table if not exists mcp_calls (
     id          text primary key,
     client_id   text not null,
     client_name text not null,
     project_id  text,
     tool        text not null,
     request_key text,
     outcome     text not null,
     detail      jsonb not null default '{}'::jsonb,
     created_at  timestamptz not null default now(),
     check (outcome in ('ok', 'refused', 'failed'))
   )

-- migration
create index if not exists mcp_calls_client_idx on mcp_calls (client_id, created_at desc)

-- migration
create index if not exists mcp_calls_project_idx on mcp_calls (project_id, created_at desc)

-- migration
-- Breakouts reuse planning conversations and the existing note/action
-- stores; only the link row is new. This is additive for existing installs.
create table if not exists planning_breakouts (
     id text primary key,
     project_id text not null references projects(id) on delete cascade,
     parent_conversation_id text not null references planning_conversations(id) on delete cascade,
     conversation_id text not null unique references planning_conversations(id) on delete cascade,
     title text not null,
     problem text not null,
     status text not null default 'open',
     summary text,
     note_ids jsonb not null default '[]'::jsonb,
     action_ids jsonb not null default '[]'::jsonb,
     created_at timestamptz not null default now(),
     updated_at timestamptz not null default now(),
     returned_at timestamptz,
     check (status in ('open','returned'))
   )

-- migration
create index if not exists planning_breakouts_project_idx on planning_breakouts (project_id, updated_at desc)

-- migration
create index if not exists planning_breakouts_parent_idx on planning_breakouts (parent_conversation_id, updated_at desc)

-- migration
-- Routing policies arrived after the first planning board. The table is
-- additive; project selection is stored in projects.configuration.routing,
-- so no existing column changes.
create table if not exists routing_policies (
     id               text primary key,
     project_id       text not null references projects(id) on delete cascade,
     name             text not null,
     description      text not null default '',
     scope_account_id text references harness_profiles(id) on delete set null,
     position         integer not null default 0,
     version          integer not null default 1,
     definition       jsonb not null default '{}'::jsonb,
     archived_at      timestamptz,
     created_at       timestamptz not null default now(),
     updated_at       timestamptz not null default now()
   )

-- migration
create index if not exists routing_policies_project_idx
     on routing_policies (project_id, position, created_at)

-- migration
-- Shared tool management arrived after the first planning board. The tables
-- are additive and the default catalog is seeded by `seedToolCatalog`, so an
-- existing install keeps the tool set it had before this feature.
create table if not exists tool_definitions (
     id              text primary key,
     key             text not null unique,
     name            text not null,
     description     text not null default '',
     permission      text not null,
     parameters      jsonb not null default '[]'::jsonb,
     secret_ref      text,
     handler         text,
     current_version integer not null default 1,
     created_by      text not null default 'local-user',
     archived_at     timestamptz,
     created_at      timestamptz not null default now(),
     updated_at      timestamptz not null default now()
   )

-- migration
create table if not exists tool_versions (
     id          text primary key,
     tool_id     text not null references tool_definitions(id) on delete cascade,
     version     integer not null,
     name        text not null,
     description text not null default '',
     permission  text not null,
     parameters  jsonb not null default '[]'::jsonb,
     secret_ref  text,
     created_by  text not null default 'local-user',
     created_at  timestamptz not null default now(),
     unique (tool_id, version)
   )

-- migration
create index if not exists tool_versions_tool_idx on tool_versions (tool_id, version desc)

-- migration
create table if not exists tool_grants (
     id          text primary key,
     tool_id     text not null references tool_definitions(id) on delete cascade,
     version     integer not null,
     scope_kind  text not null,
     scope_id    text not null,
     granted_by  text not null default 'local-user',
     revoked_at  timestamptz,
     revoked_by  text,
     created_at  timestamptz not null default now(),
     updated_at  timestamptz not null default now(),
     unique (tool_id, scope_kind, scope_id),
     check (scope_kind in ('role','project'))
   )

-- migration
create index if not exists tool_grants_scope_idx on tool_grants (scope_kind, scope_id, revoked_at)

-- migration
create table if not exists tool_leases (
     lease_id    text not null,
     tool_key    text not null,
     tool_id     text not null,
     version     integer not null,
     scope_kind  text not null,
     scope_id    text not null,
     definition  jsonb not null default '{}'::jsonb,
     created_at  timestamptz not null default now(),
     primary key (lease_id, tool_key)
   )

-- migration
create index if not exists tool_leases_lease_idx on tool_leases (lease_id)

-- migration
-- Configuration requests arrived with the conversational credential widget.
-- Metadata only: values go to the existing credential store.
create table if not exists configuration_requests (
     id               text primary key,
     project_id       text not null references projects(id) on delete cascade,
     conversation_id  text not null references planning_conversations(id) on delete cascade,
     turn_id          text,
     request_key      text not null,
     name             text not null,
     purpose          text not null default '',
     destination      text not null default '',
     secret           boolean not null default true,
     required         boolean not null default false,
     requested_scope  text not null default 'project',
     status           text not null default 'pending',
     value_scope      text,
     set_by           text,
     set_at           timestamptz,
     created_at       timestamptz not null default now(),
     updated_at       timestamptz not null default now(),
     unique (conversation_id, request_key),
     check (requested_scope in ('project','account')),
     check (status in ('pending','set','revoked')),
     check (value_scope is null or value_scope in ('project','account'))
   )

-- migration
create index if not exists configuration_requests_project_idx
     on configuration_requests (project_id, created_at desc)

-- migration
-- The single chat store. Nullable columns without a default are a catalog
-- change only; the row backfill runs in migrateChatStore.
alter table events add column if not exists chat_surface text

-- migration
alter table events add column if not exists chat_id text

-- migration
alter table events add column if not exists turn_id text

-- migration
-- Durable project memory. Additive: fresh databases get the same tables from
-- SCHEMA; existing installs get them here. No existing row is rewritten.
create table if not exists memories (
     id text primary key,
     project_id text not null references projects(id) on delete cascade,
     title text not null default '',
     statement text not null,
     tags jsonb not null default '[]'::jsonb,
     importance integer not null default 3,
     status text not null default 'active',
     revision integer not null default 1,
     supersedes_id text references memories(id) on delete set null,
     superseded_by_id text references memories(id) on delete set null,
     source_session_surface text,
     source_session_id text,
     source_ref text,
     author_kind text not null default 'pm',
     author_id text not null default 'pm',
     assessed_by text not null default 'pm',
     assessed_at timestamptz not null default now(),
     created_at timestamptz not null default now(),
     updated_at timestamptz not null default now(),
     retired_at timestamptz,
     retired_by text,
     search_vector tsvector,
     check (statement <> ''),
     check (status in ('active','superseded','retired')),
     check (importance between 1 and 5)
   )

-- migration
create table if not exists memory_versions (
     id text primary key,
     memory_id text not null references memories(id) on delete cascade,
     project_id text not null references projects(id) on delete cascade,
     revision integer not null,
     title text not null default '',
     statement text not null,
     tags jsonb not null default '[]'::jsonb,
     importance integer not null default 3,
     status text not null default 'active',
     correction_reason text not null default '',
     corrected_by text not null default 'local-user',
     created_at timestamptz not null default now(),
     unique (memory_id, revision),
     check (status in ('active','superseded','retired'))
   )

-- migration
create table if not exists memory_shares (
     id text primary key,
     memory_id text not null references memories(id) on delete cascade,
     from_project_id text not null references projects(id) on delete cascade,
     to_project_id text not null references projects(id) on delete cascade,
     shared_by text not null default 'local-user',
     created_at timestamptz not null default now(),
     unique (memory_id, to_project_id),
     check (from_project_id <> to_project_id)
   )

-- migration
create table if not exists memory_candidates (
     id text primary key,
     project_id text not null references projects(id) on delete cascade,
     session_kind text not null,
     session_id text not null,
     task_id text references project_tasks(id) on delete set null,
     run_id text,
     author_kind text not null default 'worker',
     author_id text not null,
     statement text not null,
     evidence text not null default '',
     tags jsonb not null default '[]'::jsonb,
     status text not null default 'pending',
     content_hash text not null,
     memory_id text references memories(id) on delete set null,
     assessed_by text,
     assessed_at timestamptz,
     created_at timestamptz not null default now(),
     unique (session_kind, session_id, content_hash),
     check (status in ('pending','accepted','rejected')),
     check (statement <> '')
   )

-- migration
create table if not exists memory_assessments (
     id text primary key,
     project_id text not null references projects(id) on delete cascade,
     session_surface text not null default 'pm',
     session_id text not null,
     assessed_by text not null,
     assessed_at timestamptz not null default now(),
     summary text not null default '',
     decisions jsonb not null default '[]'::jsonb,
     created_at timestamptz not null default now(),
     unique (project_id, session_surface, session_id)
   )

-- migration
create table if not exists memory_injections (
     id text primary key,
     project_id text not null references projects(id) on delete cascade,
     subject_kind text not null default 'worker_run',
     subject_id text not null,
     surface text not null default '',
     query text not null default '',
     memory_ids jsonb not null default '[]'::jsonb,
     snapshot jsonb not null default '{}'::jsonb,
     token_estimate integer not null default 0,
     created_at timestamptz not null default now(),
     unique (subject_kind, subject_id),
     check (subject_kind in ('pm_turn','worker_run'))
   )

-- migration
create table if not exists memory_index_state (
     project_id text primary key references projects(id) on delete cascade,
     status text not null default 'ready',
     indexed_at timestamptz,
     error text,
     updated_at timestamptz not null default now(),
     check (status in ('ready','building','unavailable'))
   )

-- migration
-- Supervisor answers share the unified turn store but belong to the
-- authenticated operator's portfolio, rather than an invented project.
alter table chat_turns drop constraint if exists chat_turns_surface_check

-- migration
alter table chat_turns drop constraint if exists chat_turns_check

-- migration
-- The design canvas's agent is a planning-store conversation of its own surface.
alter table chat_turns add constraint chat_turns_surface_check check (surface in ('planning','breakout','canvas','design','supervisor'))

-- migration
alter table chat_turns add constraint chat_turns_check check (
     (surface='supervisor' and conversation_id is null and review_id is null) or
     (surface='design' and review_id=chat_id) or
     (surface in ('planning','breakout','canvas') and conversation_id=chat_id))

-- migration
-- Every turn of every chat, for readers that do not care which surface
-- stored it. Workstream turns are runs; their lease is fenced in memory.
alter table chat_turns add column if not exists waiting text

-- migration
alter table runs add column if not exists waiting text

-- migration
-- `waiting` is last: replacing a view may only add columns at its end.
create or replace view chat_turns_all as
     select id, surface, chat_id, request_key, status, adapter, model, profile_id, runtime_id,
            epoch, expires_at, attempt, progress, summary, error, created_at, started_at, finished_at, waiting
       from chat_turns
     union all
     select id, 'workstream', workstream_id, null, status, adapter, coalesce(model, ''), profile_id, runtime_id,
            0, null, attempt, '', summary, error, created_at, started_at, finished_at, waiting
       from runs

-- migration
-- Per-device runtime identity. `legacy_unclaimed` is added with a true
-- default, which backfills every existing row, then the default is reset so
-- newly enrolled runtimes start pending. The approval backfill keeps an
-- already-connected runtime working across the upgrade until its worker
-- presents a key for the one-time grandfathering.
alter table runtimes add column if not exists public_key text

-- migration
alter table runtimes add column if not exists fingerprint text

-- migration
alter table runtimes add column if not exists approval_state text not null default 'pending'

-- migration
alter table runtimes add column if not exists approved_by text

-- migration
alter table runtimes add column if not exists approved_at timestamptz

-- migration
alter table runtimes add column if not exists rejected_at timestamptz

-- migration
alter table runtimes add column if not exists removed_at timestamptz

-- migration
alter table runtimes add column if not exists key_changed_at timestamptz

-- migration
alter table runtimes add column if not exists legacy_unclaimed boolean not null default true

-- migration
alter table runtimes add column if not exists max_concurrent integer

-- migration
alter table runtimes alter column legacy_unclaimed set default false

-- migration
update runtimes set approval_state = 'approved' where legacy_unclaimed = true and approval_state = 'pending'

-- migration
-- Settings shows when a stored credential was last carried by a lease.
alter table harness_credentials add column if not exists last_used_at timestamptz

-- migration
-- Set when a harness refuses the account's credential, so a turn that may choose its account passes it over.
alter table harness_profiles add column if not exists credential_rejected_at timestamptz

-- migration
-- Billing is recorded on the run before the harness spends, and a
-- subscription run names the broker account it draws on.
alter table runs add column if not exists billing_mode text

-- migration
alter table runs add column if not exists billing_label text

-- migration
alter table runs add column if not exists billing_source text

-- migration
alter table runs add column if not exists broker_account_id text

-- migration
-- A run that stopped on a usage limit waits for its reset: when it continues by
-- itself (null: only by a manual resume), and how many automatic continues its
-- chain has used. The chain is capped, so a limit that never clears stops.
alter table runs add column if not exists paused_until timestamptz

-- migration
alter table runs add column if not exists continues integer not null default 0

-- migration
-- The agent found its checkout is the wrong repository of the project and
-- asked to move (`autopilot repo switch`): the repository it chose and why.
-- Applied when the run ends, so the wrong checkout is never pushed.
alter table runs add column if not exists repo_switch jsonb

-- migration
-- A mint capability is bound to the lease that carried it; the token is a
-- random secret, never the refresh token or an access token.
alter table leases add column if not exists broker_token text

-- migration
alter table leases add column if not exists broker_account_id text

-- migration
alter table leases add column if not exists broker_generation integer

-- migration
create index if not exists leases_broker_token_idx on leases (broker_token) where broker_token is not null

-- migration
create index if not exists broker_accounts_status_idx on broker_accounts (status, harness_id)

-- migration
-- An account is a profile: a subscription lineage belongs to the profile it was added as.
alter table broker_accounts add column if not exists profile_id text

-- migration
-- A harness declares its broker method in its module; the table no longer lists them.
alter table broker_accounts drop constraint if exists broker_accounts_harness_id_check

-- migration
-- Design, planning and breakout turns draw on subscription accounts too; the
-- mint capability is bound to the turn the way a run's is bound to its lease.
alter table chat_turns add column if not exists broker_token text

-- migration
alter table chat_turns add column if not exists broker_account_id text

-- migration
alter table chat_turns add column if not exists broker_generation integer

-- migration
create index if not exists chat_turns_broker_token_idx on chat_turns (broker_token) where broker_token is not null

-- migration
-- Settings groups the app's key and a worker's key on one machine into one computer.
alter table runtimes add column if not exists machine_id text

-- migration
alter table client_devices add column if not exists machine_id text

-- migration
-- The workspace configuration every client opens with: the installed plugins
-- and the layout of their contributions. One layout row ('default') today.
create table if not exists plugins (
     id            text primary key,
     manifest      jsonb not null,
     enabled       boolean not null default true,
     builtin       boolean not null default false,
     installed_at  timestamptz not null default now(),
     updated_at    timestamptz not null default now()
   )

-- migration
-- A plugin's own data, reachable only through the host's storage calls.
create table if not exists plugin_storage (
     plugin_id   text not null,
     collection  text not null,
     key         text not null,
     value       jsonb not null,
     updated_at  timestamptz not null default now(),
     primary key (plugin_id, collection, key)
   )

-- migration
create table if not exists workspace_layouts (
     id          text primary key,
     layout      jsonb,
     revision    integer not null default 0,
     updated_at  timestamptz not null default now()
   )

-- migration
-- What the plugins in effect provide, as the plugin runtime last put it in
-- effect (one row, id 'current'). The runtime keeps its own copy in memory;
-- this one is for the Rust server (apps/server), which runs no plugins yet.
create table if not exists plugin_runtime (
     id          text primary key,
     provides    jsonb not null,
     updated_at  timestamptz not null default now()
   )

-- migration
-- What the tracker in effect computes for a connection's view
-- (PublishedIntegration), kept current by the plugin runtime for the Rust server.
alter table project_integrations add column if not exists published jsonb

-- migration
-- A design run asks for tool approvals like an engineering run; its
-- approval belongs to the design review instead of a workstream.
alter table approvals alter column workstream_id drop not null

-- migration
alter table approvals add column if not exists review_id text references design_reviews(id) on delete cascade

-- migration
-- A plugin node queues its own agent turn, outside the workstream run tables.
create table if not exists node_turns (
     id               text primary key,
     project_id       text not null references projects(id) on delete cascade,
     agent            text not null,
     workstream_id    text references workstreams(id) on delete set null,
     status           text not null default 'queued',
     adapter          text not null,
     model            text not null default '',
     profile_id       text,
     runtime_id       text,
     lease_id         text,
     epoch            integer not null default 0,
     lease_expires_at timestamptz,
     title            text not null,
     objective        text not null default '',
     instructions     jsonb not null default '[]'::jsonb,
     output           jsonb,
     summary          text,
     error            text,
     waiting          text,
     created_at       timestamptz not null default now(),
     started_at       timestamptz,
     finished_at      timestamptz,
     check (status in ('queued','leased','running','completed','failed','cancelled'))
   )

-- migration
create index if not exists node_turns_queue_idx on node_turns (status, created_at)

-- migration
-- A harness session belongs to a workstream, whether an engineering run or a
-- node turn recorded it. run_id stays for the runs that already have one.
alter table sessions add column if not exists node_turn_id text

-- migration
alter table sessions add column if not exists workstream_id text

-- migration
alter table sessions alter column run_id drop not null

-- migration
create table if not exists project_initiatives (
 id text primary key,
 project_id text not null references projects(id) on delete cascade,
 title text not null,
 summary text not null default '',
 owner text not null default '',
 -- Items and completed phases, each with the evidence that was verified.
 items jsonb not null default '[]'::jsonb,
 phases jsonb not null default '{}'::jsonb,
 signed_off jsonb,
 request_key text,
 revision integer not null default 1,
 created_at timestamptz not null default now(),
 updated_at timestamptz not null default now()
);

-- migration
create table if not exists project_initiative_events (
 id text primary key,
 initiative_id text not null references project_initiatives(id) on delete cascade,
 project_id text not null references projects(id) on delete cascade,
 actor_kind text not null,
 actor_id text,
 actor_name text not null,
 conversation_id text,
 operation text not null,
 summary text not null,
 evidence jsonb not null default '[]'::jsonb,
 created_at timestamptz not null default now()
);

-- migration
-- A node turn can name the ticket it judges (Discovery runs before any workstream).
alter table node_turns add column if not exists project_task_id text references project_tasks(id) on delete set null

-- migration
-- A node turn (Review, Discovery) draws on subscription accounts too; its mint capability is bound to the turn.
alter table node_turns add column if not exists broker_token text

-- migration
alter table node_turns add column if not exists broker_account_id text

-- migration
alter table node_turns add column if not exists broker_generation integer

-- migration
create index if not exists node_turns_broker_token_idx on node_turns (broker_token) where broker_token is not null

-- migration
-- A project's own MCP servers (project-mcps.ts): what each one is, the
-- credentials it reads by variable name (values live in the project
-- credential store), the agents granted it, and what the last run that
-- loaded it reported. Never a credential value.
create table if not exists project_mcp_servers (
 id text primary key,
 project_id text not null references projects(id) on delete cascade,
 name text not null,
 description text not null default '',
 transport text not null default 'stdio',
 command text,
 args jsonb not null default '[]'::jsonb,
 url text,
 credentials jsonb not null default '[]'::jsonb,
 access jsonb not null default '[]'::jsonb,
 last_error text,
 last_checked_at timestamptz,
 created_at timestamptz not null default now(),
 updated_at timestamptz not null default now(),
 unique (project_id, name),
 check (transport in ('stdio','http'))
);

-- migration
-- An MCP server that signs in with OAuth (mcp-oauth.ts): how it proves who
-- is calling, the client id for a server without dynamic registration, and
-- the sign-in's state. Tokens live in the project credential store.
alter table project_mcp_servers add column if not exists auth text not null default 'credentials'

-- migration
alter table project_mcp_servers add column if not exists oauth_client_id text

-- migration
alter table project_mcp_servers add column if not exists oauth_connected boolean not null default false

-- migration
alter table project_mcp_servers add column if not exists oauth_error text

-- migration
alter table project_mcp_servers add column if not exists oauth_expires_at timestamptz

-- migration
-- A browser sign-in in progress: the single-use state the callback names,
-- the PKCE verifier and what the token request needs. Removed when used or expired.
create table if not exists project_mcp_oauth_flows (
 state text primary key,
 project_id text not null references projects(id) on delete cascade,
 mcp_id text not null references project_mcp_servers(id) on delete cascade,
 verifier text not null,
 redirect_uri text not null,
 client jsonb not null,
 created_at timestamptz not null default now(),
 expires_at timestamptz not null
);

-- migration
-- When each workstream's change request and CI were last read (repository-freshness.ts).
create table if not exists repository_readings (
 workstream_id text not null references workstreams(id) on delete cascade,
 kind text not null,
 attempted_at timestamptz not null,
 checked_at timestamptz,
 error text,
 primary key (workstream_id, kind)
);

-- migration
-- Both processes read and expire the active leases every second (lease-fence.ts).
create index if not exists leases_active_idx on leases (expires_at) where status = 'active'

-- migration
-- A Verify step's read-only checkout lease (checkout-provisioning.ts); the
-- Rust server's git endpoint authorizes its token.
create table if not exists checkout_leases (
 id text primary key,
 token text not null unique,
 runtime_id text not null,
 workstream_id text not null,
 repo_id text not null,
 read_refs jsonb not null default '[]'::jsonb,
 expires_at timestamptz not null,
 created_at timestamptz not null default now()
);

-- migration
-- A run a steering message stopped: its completion keeps the partial work
-- (commands.ts → completeRun, or the Rust server's run_completion.rs).
create table if not exists run_steering_interrupts (
 run_id text primary key references runs(id) on delete cascade,
 created_at timestamptz not null default now()
);

-- migration
-- The Verify step running for a workstream (checkout-provisioning.ts); the
-- Rust server answers verify-status from it.
create table if not exists verify_activity (
 workstream_id text primary key,
 state text not null,
 action text,
 runtime_name text,
 detail text,
 since timestamptz not null default now()
);

-- migration
-- What a workstream is for: 'work' changes a repository on a branch and ends in
-- a change request; 'investigation' only reads and reports its findings to the
-- PM that started it. It has no branch, no checkout and no change request.
alter table workstreams add column if not exists kind text not null default 'work'

-- migration
-- The computer this workstream's runs are limited to, when it needs something
-- only that computer has (an investigation using a cloud CLI login, say).
alter table workstreams add column if not exists required_runtime_id text

-- migration
-- Existing installs and legacy writers belong to the default profile.
insert into profiles (id, name) values ('profile_default', 'Default') on conflict (id) do nothing;

-- migration
alter table projects add column if not exists owner_profile_id text not null default 'profile_default' references profiles(id);

-- migration
alter table project_tasks add column if not exists owner_profile_id text not null default 'profile_default' references profiles(id);

-- migration
alter table project_notes add column if not exists owner_profile_id text not null default 'profile_default' references profiles(id);

-- migration
alter table memories add column if not exists owner_profile_id text not null default 'profile_default' references profiles(id);

-- migration
alter table workstreams add column if not exists owner_profile_id text not null default 'profile_default' references profiles(id);

-- migration
alter table tasks add column if not exists owner_profile_id text not null default 'profile_default' references profiles(id);

-- migration
alter table runs add column if not exists owner_profile_id text not null default 'profile_default' references profiles(id);

-- migration
alter table worktrees add column if not exists owner_profile_id text not null default 'profile_default' references profiles(id);

-- migration
alter table harness_profiles add column if not exists owner_profile_id text not null default 'profile_default' references profiles(id);

-- migration
alter table harness_credentials add column if not exists owner_profile_id text not null default 'profile_default' references profiles(id);

-- migration
alter table broker_accounts add column if not exists owner_profile_id text not null default 'profile_default' references profiles(id);

-- migration
alter table credential_vaults add column if not exists owner_profile_id text not null default 'profile_default' references profiles(id);

-- migration
alter table node_turns add column if not exists step_workstream_id text references workstreams(id) on delete set null

-- migration
create table if not exists workstream_links (
     id                  text primary key,
     project_id          text not null references projects(id) on delete cascade,
     from_workstream_id  text not null references workstreams(id) on delete cascade,
     to_workstream_id    text not null references workstreams(id) on delete cascade,
     relation            text not null,
     created_at          timestamptz not null default now(),
     check (relation in ('next','continue','return')),
     check (from_workstream_id <> to_workstream_id),
     unique (from_workstream_id, to_workstream_id, relation)
   )

-- migration
create index if not exists workstream_links_to_idx on workstream_links (to_workstream_id)

-- migration
create table if not exists signals (
  seq            bigserial primary key,
  kind           text not null,
  project_id     text references projects(id) on delete cascade,
  workstream_id  text references workstreams(id) on delete cascade,
  task_id        text,
  payload        jsonb not null default '{}'::jsonb,
  actor_id       text not null default 'system',
  created_at     timestamptz not null default now(),
  delivered_at   timestamptz
)

-- migration
create index if not exists signals_pending_idx on signals (seq) where delivered_at is null

-- migration
-- Continuations made before forks were linked name their source only in the
-- objective the fork writes ("This continues workstream `ws_…`"); link them
-- as `continue` so the PM can follow a ticket across them (`ticket_history`).
insert into workstream_links (id, project_id, from_workstream_id, to_workstream_id, relation)
select 'wslink_' || md5(source.id || '>' || w.id), source.project_id, source.id, w.id, 'continue'
  from workstreams w
  join workstreams source on source.id = substring(w.objective from 'This continues workstream `([^`]+)`')
 where w.objective like '%This continues workstream `%'
   and source.id <> w.id
on conflict (from_workstream_id, to_workstream_id, relation) do nothing

-- migration
-- A row belongs to the profile of the project or workstream it belongs to,
-- whichever process inserts it (profile data isolation).
create or replace function autopilot_owner_from_project() returns trigger language plpgsql as $$
begin
  select owner_profile_id into new.owner_profile_id from projects where id = new.project_id;
  if new.owner_profile_id is null then new.owner_profile_id := 'profile_default'; end if;
  return new;
end $$;
create or replace function autopilot_owner_from_workstream() returns trigger language plpgsql as $$
begin
  select owner_profile_id into new.owner_profile_id from workstreams where id = new.workstream_id;
  if new.owner_profile_id is null then new.owner_profile_id := 'profile_default'; end if;
  return new;
end $$;
drop trigger if exists autopilot_owner on project_tasks;
create trigger autopilot_owner before insert or update of project_id on project_tasks for each row execute function autopilot_owner_from_project();
drop trigger if exists autopilot_owner on project_notes;
create trigger autopilot_owner before insert or update of project_id on project_notes for each row execute function autopilot_owner_from_project();
drop trigger if exists autopilot_owner on memories;
create trigger autopilot_owner before insert or update of project_id on memories for each row execute function autopilot_owner_from_project();
drop trigger if exists autopilot_owner on workstreams;
create trigger autopilot_owner before insert or update of project_id on workstreams for each row execute function autopilot_owner_from_project();
drop trigger if exists autopilot_owner on tasks;
create trigger autopilot_owner before insert or update of workstream_id on tasks for each row execute function autopilot_owner_from_workstream();
drop trigger if exists autopilot_owner on runs;
create trigger autopilot_owner before insert or update of workstream_id on runs for each row execute function autopilot_owner_from_workstream();
drop trigger if exists autopilot_owner on worktrees;
create trigger autopilot_owner before insert or update of workstream_id on worktrees for each row execute function autopilot_owner_from_workstream()

-- migration
-- A captured note belongs to the profile that captured it and is routed only
-- to that profile's projects.
alter table note_captures add column if not exists owner_profile_id text not null default 'profile_default' references profiles(id)

-- migration
-- A release is carried out by a release agent: its workstream, what it
-- reported (status before and after, each check, each runbook step) and the
-- step a failed release stopped at.
alter table environment_releases add column if not exists workstream_id text;
alter table environment_releases add column if not exists steps jsonb not null default '[]'::jsonb;
alter table environment_releases add column if not exists failed_step text

-- migration
-- The worker's `complete` message, stored by the statement that takes it
-- (`fence_lease_ending`), and whether its pushed commit was integrated. A
-- control-plane restart before the run is finished then finishes it from
-- this instead of queuing the run to run again (`lease_fence::recover`).
alter table leases add column if not exists completion jsonb

-- migration
-- A harness account's name is unique within its profile, not across the
-- runner: two profiles may each have a "Work" Claude account.
alter table harness_profiles drop constraint if exists harness_profiles_harness_id_name_key;
create unique index if not exists harness_profiles_owner_name_idx on harness_profiles (owner_profile_id, harness_id, name)

-- migration
-- Settings that belong to a profile, not the install: the harness and model
-- defaults, the harness fallback order and account-scope configuration
-- values (`app_settings::PROFILE_KEYS`). The install's own preferences stay
-- in app_settings.
create table if not exists profile_settings (
  owner_profile_id text not null references profiles(id) on delete cascade,
  key              text not null,
  value            jsonb not null,
  updated_at       timestamptz not null default now(),
  primary key (owner_profile_id, key)
);
-- What the install had becomes the default profile's.
insert into profile_settings (owner_profile_id, key, value, updated_at)
select 'profile_default', key, value, updated_at from app_settings
 where key in ('harnessDefaults', 'harnessFallbackOrder') or key like 'config:%'
on conflict (owner_profile_id, key) do nothing;
delete from app_settings where key in ('harnessDefaults', 'harnessFallbackOrder') or key like 'config:%'

-- migration
-- A harness credential belongs to the profile of the harness account it is
-- attached to, and a subscription account to its harness account's profile
-- (one connected before accounts were profiles keeps the owner its insert
-- named), whichever process writes it.
create or replace function autopilot_owner_from_harness_profile() returns trigger language plpgsql as $$
declare
  owner text;
begin
  if new.profile_id is not null then
    select owner_profile_id into owner from harness_profiles where id = new.profile_id;
    if owner is not null then new.owner_profile_id := owner; end if;
  end if;
  if new.owner_profile_id is null then new.owner_profile_id := 'profile_default'; end if;
  return new;
end $$;
drop trigger if exists autopilot_owner on harness_credentials;
create trigger autopilot_owner before insert or update of profile_id on harness_credentials for each row execute function autopilot_owner_from_harness_profile();
drop trigger if exists autopilot_owner on broker_accounts;
create trigger autopilot_owner before insert or update of profile_id on broker_accounts for each row execute function autopilot_owner_from_harness_profile();
update harness_credentials hc set owner_profile_id = hp.owner_profile_id
  from harness_profiles hp where hp.id = hc.profile_id and hc.owner_profile_id <> hp.owner_profile_id;
update broker_accounts b set owner_profile_id = hp.owner_profile_id
  from harness_profiles hp where hp.id = b.profile_id and b.owner_profile_id <> hp.owner_profile_id

-- migration
-- Two profiles may connect the same vendor subscription: each holds its own
-- copy of the account, refreshed and revoked on its own.
alter table broker_accounts drop constraint if exists broker_accounts_harness_id_account_id_key;
create unique index if not exists broker_accounts_owner_account_idx on broker_accounts (owner_profile_id, harness_id, account_id)

-- migration
-- A settings ledger entry about a credential or a subscription account
-- belongs to that credential's profile; Settings shows each profile its own.
alter table settings_audit add column if not exists owner_profile_id text not null default 'profile_default' references profiles(id)

-- migration
-- A node turn asks before a tool call with its own bearer token, and keeps the
-- calls it was refused, so a review that lacked access says so.
alter table node_turns add column if not exists tool_token text;
alter table node_turns add column if not exists access_denied jsonb not null default '[]'::jsonb

-- migration
-- A node turn works on its own branch; it records the commit its checkout
-- started from and the head it pushed.
alter table node_turns add column if not exists branch text;
alter table node_turns add column if not exists base_sha text;
alter table node_turns add column if not exists head_sha text

-- migration
-- A runtime is a device; the machine it is on becomes its host. A row an older
-- build added gets its host at the next start.
alter table runtimes add column if not exists host_id text references hosts(id);
alter table runtimes add column if not exists kind text not null default 'physical';
insert into hosts (id, name, machine_id, last_seen)
select 'host_' || id, name, machine_id, last_seen from runtimes where host_id is null
on conflict (id) do nothing;
update runtimes set host_id = 'host_' || id where host_id is null

-- migration
-- A run says what it needs from the computer it runs on.
alter table runs add column if not exists needs jsonb not null default '[]'::jsonb

-- migration
-- A ticket says what its runs need from their computer, and a run remembers
-- which folders it changed, so later work there can be placed by it.
alter table project_tasks add column if not exists needs jsonb;
alter table runs add column if not exists touched jsonb

-- migration
-- A computer says which emulators and simulators it can make, and keeps a few.
alter table hosts add column if not exists makes jsonb not null default '[]'::jsonb;
alter table attached_devices add column if not exists template jsonb;
alter table attached_devices add column if not exists address text;
alter table attached_devices add column if not exists used_at timestamptz not null default now()

-- migration
-- Hosts make devices on demand. A switch counts its time from when its
-- computer was there, and the work of a made device is saved as one.
alter table env_switches add column if not exists chosen_at timestamptz;
alter table env_switches add column if not exists rescue_token text;
alter table made_devices add column if not exists makes jsonb not null default '[]'::jsonb;
insert into device_templates (id, name, driver, image, cpus, memory_mb, facts) values
  ('template_linux', 'Linux', 'docker', 'autopilot-device', 2, 4096,
   '[{"key":"harness.claude","value":"true"},{"key":"harness.codex","value":"true"},{"key":"harness.opencode","value":"true"},{"key":"toolchain.node","value":"22"},{"key":"toolchain.python","value":"3"}]'),
  ('template_linux_micro', 'Linux micro', 'apple-container', 'autopilot-device', 2, 4096,
   '[{"key":"harness.claude","value":"true"},{"key":"harness.codex","value":"true"},{"key":"harness.opencode","value":"true"},{"key":"toolchain.node","value":"22"},{"key":"toolchain.python","value":"3"}]'),
  ('template_linux_firecracker', 'Linux Firecracker', 'firecracker', 'autopilot-device', 2, 4096,
   '[{"key":"harness.claude","value":"true"},{"key":"harness.codex","value":"true"},{"key":"harness.opencode","value":"true"},{"key":"toolchain.node","value":"22"},{"key":"toolchain.python","value":"3"}]'),
  ('template_macos', 'macOS', 'tart', 'ghcr.io/cirruslabs/macos-tahoe-base:latest', 4, 8192,
   '[{"key":"harness.claude","value":"true"},{"key":"harness.codex","value":"true"},{"key":"harness.opencode","value":"true"},{"key":"toolchain.node","value":"true"},{"key":"gui","value":"true"}]'),
  ('template_macos_xcode', 'macOS Xcode', 'tart', 'ghcr.io/cirruslabs/macos-tahoe-xcode:27.2', 4, 8192,
   '[{"key":"harness.claude","value":"true"},{"key":"harness.codex","value":"true"},{"key":"harness.opencode","value":"true"},{"key":"toolchain.node","value":"true"},{"key":"gui","value":"true"},{"key":"toolchain.xcode","value":"27.2"}]')
on conflict (id) do update set problem = null

-- migration
-- OpenShell is gone. Work of an account that ran inside it asks for an isolated
-- computer instead: its runs, and the projects that name the account or used it.
update runs set needs = needs || '[{"need":"isolated","strength":"must","origin":"playbook","because":null}]'::jsonb
 where profile_id in (select id from harness_profiles where settings->>'openshell' = 'true')
   and jsonb_typeof(needs) = 'array' and not needs @> '[{"need":"isolated"}]'::jsonb;
update projects p set configuration = p.configuration || jsonb_build_object('playbook',
         case when jsonb_typeof(p.configuration->'playbook') = 'object' then p.configuration->'playbook' else '{}'::jsonb end
         || jsonb_build_object('needs', concat_ws(E'\n', nullif(btrim(p.configuration#>>'{playbook,needs}'), ''), 'isolated')))
 where jsonb_typeof(p.configuration) = 'object'
   and coalesce(p.configuration#>>'{playbook,needs}', '') !~ '(^|\n)[^\n>→]*\misolated\M'
   and exists (select 1 from harness_profiles hp where hp.settings->>'openshell' = 'true' and (
         p.configuration->'harnessAccounts'->>hp.harness_id = hp.id
         or p.configuration->'accounts'->>hp.harness_id = hp.id
         or exists (select 1 from runs r join workstreams w on w.id = r.workstream_id where r.profile_id = hp.id and w.project_id = p.id)));
update harness_profiles set settings = settings - '{openshell,openshellImage,openshellPolicy,openshellAllowHosts}'::text[]
 where jsonb_typeof(settings) = 'object' and settings ?| '{openshell,openshellImage,openshellPolicy,openshellAllowHosts}'::text[]

-- migration
-- A run has at most one active lease. Where an older build left two, the
-- newest keeps the run.
update leases l set status = 'expired'
 where l.status = 'active' and exists (
   select 1 from leases newer where newer.run_id = l.run_id and newer.status = 'active'
      and (newer.epoch, newer.created_at, newer.id) > (l.epoch, l.created_at, l.id));
create unique index if not exists leases_one_active_idx on leases (run_id) where status = 'active'

-- migration
-- Delegated work can end before a workstream is made for it.
alter table pm_reports alter column workstream_id drop not null

-- migration
-- A report is handled by the turn that completes with it, and so is a reply.
-- What ended before this counts as handled, and so do replies nobody took for
-- more than a day; otherwise the first start would wake every chat for them.
alter table agent_reports add column if not exists chat_surface text;
alter table agent_reports add column if not exists chat_id text;
alter table agent_reports add column if not exists turn_id text;
do $$
begin
  if not exists (select 1 from information_schema.columns where table_schema = current_schema() and table_name = 'agent_reports' and column_name = 'handled_at') then
    alter table agent_reports add column handled_at timestamptz;
    update agent_reports set handled_at = created_at;
  end if;
  if not exists (select 1 from information_schema.columns where table_schema = current_schema() and table_name = 'agent_exchanges' and column_name = 'read_turn_id') then
    alter table agent_exchanges add column read_turn_id text;
    update agent_exchanges set delivered_at = answered_at
     where status in ('answered','failed') and delivered_at is null and answered_at < now() - interval '1 day';
  end if;
end $$

-- migration
-- A run whose work goes on in another run owes that start from its ending until
-- the next workstream, or that it could not start, is stored.
alter table runs add column if not exists start_owed boolean not null default false

-- migration
-- Work that goes to a review agent ends with the review.
alter table agent_reports drop constraint if exists agent_reports_outcome_check;
alter table agent_reports add constraint agent_reports_outcome_check
  check (outcome in ('done','failed','stalled','cancelled','approved','out_of_rounds','needs_person'))

-- migration
-- A signal is delivered again until every receiver handled it. The messages
-- that wait for a run that works now are owed to the run after it.
do $$
begin
  if not exists (select 1 from information_schema.columns where table_schema = current_schema() and table_name = 'signals' and column_name = 'attempts') then
    alter table signals add column failed_at timestamptz;
    alter table signals add column attempts integer not null default 0;
    alter table signals add column next_at timestamptz not null default now();
    alter table signals add column error text;
    insert into owed_messages (event_seq, workstream_id)
      select distinct e.seq, e.workstream_id from events e join runs r on r.workstream_id = e.workstream_id
       where e.type = 'user.message' and r.status in ('queued','leased','running','recovering','pending_approval')
         and e.seq >= (select min(first.seq) from events first where first.run_id = r.id and first.type in ('run.queued','approval.requested'))
      on conflict do nothing;
  end if;
end $$

-- migration
-- Who decided a proposal, and who ended the wait of a reviewed change on the
-- user. The waits that were over before this counts are nobody's.
alter table planning_actions add column if not exists decided_by text;
alter table planning_actions add column if not exists decided_at timestamptz;
do $$
begin
  if not exists (select 1 from information_schema.columns where table_schema = current_schema() and table_name = 'review_handoffs' and column_name = 'resolved_at') then
    alter table review_handoffs add column resolved_at timestamptz;
    alter table review_handoffs add column resolved_by text;
    alter table review_handoffs add column resolved_with text;
    update review_handoffs h set resolved_at = h.updated_at, resolved_by = 'system', resolved_with = 'resolved'
      from workstreams w
     where w.id = h.workstream_id and h.stage in ('approved','needs_person','out_of_rounds')
       and (w.archived
         or coalesce(w.pr_status->>'merged', 'false') = 'true' or lower(coalesce(w.pr_status->>'state', '')) in ('merged','closed')
         or exists (select 1 from review_handoffs newer where newer.workstream_id = h.workstream_id and newer.id <> h.id and newer.created_at > h.created_at)
         or exists (select 1 from runs r where r.workstream_id = h.workstream_id and r.id <> h.run_id and r.mode is distinct from 'question' and r.created_at > h.updated_at));
  end if;
end $$

-- migration
-- Clients hear that what waits on the user, or what a project manager is doing,
-- changed, whichever statement changed it.
create or replace function autopilot_notify_project(kind text, data jsonb) returns void language plpgsql as $$
declare
  project text := coalesce(
    data->>'project_id',
    (select w.project_id from workstreams w where w.id = data->>'workstream_id'),
    (select r.project_id from design_reviews r where r.id = data->>'review_id'),
    data#>>'{scope,chat,projectId}',
    (select c.project_id from planning_conversations c where c.id = data->>'conversation_id'));
begin
  if project is not null then
    perform pg_notify('autopilot_stream', json_build_object('kind', kind, 'projectId', project)::text);
  end if;
end $$;
create or replace function autopilot_announce_project() returns trigger language plpgsql as $$
begin
  if tg_op = 'DELETE' then
    perform autopilot_notify_project(tg_argv[0], to_jsonb(old));
  elsif tg_op = 'INSERT' or old is distinct from new then
    perform autopilot_notify_project(tg_argv[0], to_jsonb(new));
  end if;
  return null;
end $$;
drop trigger if exists autopilot_pending on approvals;
create trigger autopilot_pending after insert or update of status or delete on approvals for each row execute function autopilot_announce_project('pending');
drop trigger if exists autopilot_pending on planning_actions;
create trigger autopilot_pending after insert or update of status, action, decided_by or delete on planning_actions for each row execute function autopilot_announce_project('pending');
drop trigger if exists autopilot_pending on configuration_requests;
create trigger autopilot_pending after insert or update of status or delete on configuration_requests for each row execute function autopilot_announce_project('pending');
drop trigger if exists autopilot_pending on attention_items;
create trigger autopilot_pending after insert or update or delete on attention_items for each row execute function autopilot_announce_project('pending');
drop trigger if exists autopilot_pending on review_handoffs;
create trigger autopilot_pending after insert or update of stage, resolved_at, reviewed_head on review_handoffs for each row execute function autopilot_announce_project('pending');
drop trigger if exists autopilot_pending on design_versions;
create trigger autopilot_pending after insert on design_versions for each row execute function autopilot_announce_project('pending');
drop trigger if exists autopilot_pending on design_gate_decisions;
create trigger autopilot_pending after insert on design_gate_decisions for each row execute function autopilot_announce_project('pending');
drop trigger if exists autopilot_pending on workstreams;
create trigger autopilot_pending after update of archived, pr_status on workstreams for each row
  when (old.archived is distinct from new.archived or old.pr_status->>'headSha' is distinct from new.pr_status->>'headSha') execute function autopilot_announce_project('pending');
-- Whether a failure waits on the user follows from its report, the turns that
-- take it and the project's autonomy, and a workstream's view says so too.
create or replace function autopilot_announce_failures() returns trigger language plpgsql as $$
declare
  changed jsonb := case when tg_op = 'DELETE' then to_jsonb(old) else to_jsonb(new) end;
  workstream text;
begin
  for workstream in
    select distinct a.workstream_id
      from attention_items a join agent_reports r on r.workstream_id = a.workstream_id and r.run_id = a.run_id join delegations d on d.id = r.delegation_id
     where a.kind = 'failure' and case tg_table_name
             when 'agent_reports' then r.delegation_id = changed->>'delegation_id' and r.episode = (changed->>'episode')::int
             when 'chat_wakes' then r.chat_surface = changed->>'surface' and r.chat_id = changed->>'chat_id' and r.handled_at is null
             when 'chat_turns' then r.turn_id = changed->>'id' and r.handled_at is null
             else d.project_id = changed->>'id' and r.handled_at is null end
  loop
    perform autopilot_notify_project('pending', jsonb_build_object('workstream_id', workstream));
    perform pg_notify('autopilot_stream', json_build_object('kind', 'workstream', 'workstreamId', workstream)::text);
  end loop;
  return null;
end $$;
drop trigger if exists autopilot_failures on agent_reports;
create trigger autopilot_failures after update on agent_reports for each row execute function autopilot_announce_failures();
drop trigger if exists autopilot_failures on chat_wakes;
create trigger autopilot_failures after insert or update of failures or delete on chat_wakes for each row execute function autopilot_announce_failures();
drop trigger if exists autopilot_failures on chat_turns;
create trigger autopilot_failures after update of status on chat_turns for each row when (new.status = 'cancelled') execute function autopilot_announce_failures();
drop trigger if exists autopilot_failures on projects;
create trigger autopilot_failures after update of configuration on projects for each row
  when (old.configuration#>>'{planning,autonomy}' is distinct from new.configuration#>>'{planning,autonomy}') execute function autopilot_announce_failures();
drop trigger if exists autopilot_activity on chat_turns;
create trigger autopilot_activity after insert or update of status on chat_turns for each row when (new.surface = 'planning') execute function autopilot_announce_project('activity');
drop trigger if exists autopilot_activity on delegations;
create trigger autopilot_activity after insert or update on delegations for each row execute function autopilot_announce_project('activity');
drop trigger if exists autopilot_activity on project_initiatives;
create trigger autopilot_activity after insert or update or delete on project_initiatives for each row execute function autopilot_announce_project('activity');
alter table runs add column if not exists steps jsonb;
alter table node_turns add column if not exists steps jsonb
