/**
 * C1 — Domain & event model.
 *
 * The three-level split (task / run / session) is the load-bearing decision:
 *  - Task   = desired outcome, stable across attempts
 *  - Run    = one execution attempt, immutable start, terminal state
 *  - Session= harness-native conversation state (may not exist if not resumable)
 *
 * `events` is append-only and is the only source of truth. Every projection
 * below can be rebuilt by replaying it.
 */
export const SCHEMA = /* sql */ `
create table if not exists projects (
  id          text primary key,
  name        text not null,
  slug        text not null unique,
  created_at  timestamptz not null default now()
);

create table if not exists repos (
  id             text primary key,
  project_id     text not null references projects(id) on delete cascade,
  name           text not null,
  mirror_path    text not null,
  remote_url     text,
  default_branch text not null default 'main',
  created_at     timestamptz not null default now()
);

create table if not exists harness_profiles (
  id             text primary key,
  harness_id     text not null,
  name           text not null,
  source_path    text,
  config_dir_env text,
  config         jsonb not null default '{}'::jsonb,
  settings       jsonb not null default '{}'::jsonb,
  created_at     timestamptz not null default now(),
  unique (harness_id, name)
);

create table if not exists workstreams (
  id           text primary key,
  project_id   text not null references projects(id) on delete cascade,
  repo_id      text references repos(id),
  title        text not null,
  objective    text not null default '',
  status       text not null default 'queued',
  branch       text not null,
  base_branch  text not null default 'main',
  pr_url       text,
  pr_number    integer,
  pr_provider  text,
  stats        jsonb not null default '{}'::jsonb,
  archived     boolean not null default false,
  created_at   timestamptz not null default now(),
  updated_at   timestamptz not null default now()
);

create table if not exists tasks (
  id                 text primary key,
  workstream_id      text not null references workstreams(id) on delete cascade,
  title              text not null,
  objective          text not null default '',
  risk               text not null default 'low',
  status             text not null default 'queued',
  requires_approval  boolean not null default false,
  routing            jsonb,
  created_at         timestamptz not null default now()
);

create table if not exists runs (
  id             text primary key,
  task_id        text not null references tasks(id) on delete cascade,
  workstream_id  text not null references workstreams(id) on delete cascade,
  attempt        integer not null default 1,
  status         text not null default 'queued',
  adapter        text not null,
  model          text,
  runtime_id     text,
  branch         text,
  base_sha       text,
  worktree_path  text,
  summary        text,
  error          text,
  started_at     timestamptz,
  finished_at    timestamptz,
  created_at     timestamptz not null default now()
);

-- Session exists only where the harness can actually resume. Absence is
-- information, not a null to paper over.
create table if not exists sessions (
  id                  text primary key,
  run_id              text not null references runs(id) on delete cascade,
  harness_session_id  text,
  resumable           boolean not null default false,
  created_at          timestamptz not null default now()
);

create table if not exists events (
  seq            bigserial primary key,
  workstream_id  text,
  run_id         text,
  type           text not null,
  payload        jsonb not null default '{}'::jsonb,
  actor_id       text not null default 'local-user',
  created_at     timestamptz not null default now()
);
create index if not exists events_workstream_idx on events (workstream_id, seq);

create table if not exists attention_items (
  id             text primary key,
  workstream_id  text not null references workstreams(id) on delete cascade,
  run_id         text,
  dedupe_key     text not null unique,
  kind           text not null,
  severity       text not null default 'normal',
  title          text not null,
  detail         text not null default '',
  action         text not null,
  approval_id    text,
  created_at     timestamptz not null default now()
);
create index if not exists attention_workstream_idx on attention_items (workstream_id);
create index if not exists attention_dedupe_idx on attention_items (dedupe_key);

-- Approval is a first-class record with scope + resolver, not a UI affordance.
create table if not exists approvals (
  id             text primary key,
  workstream_id  text not null references workstreams(id) on delete cascade,
  task_id        text,
  run_id         text,
  action         text not null,
  scope          jsonb not null default '{}'::jsonb,
  status         text not null default 'pending',
  note           text,
  requested_at   timestamptz not null default now(),
  resolved_at    timestamptz,
  resolved_by    text
);

create table if not exists runtimes (
  id            text primary key,
  name          text not null,
  host          text,
  os            text,
  arch          text,
  capabilities  jsonb not null default '{}'::jsonb,
  status        text not null default 'offline',
  token         text not null,
  last_seen     timestamptz,
  created_at    timestamptz not null default now()
);

-- A lease is the only thing that authorises a worker to write for a run.
-- epoch is the fencing token: writes carrying a stale epoch are rejected.
create table if not exists leases (
  id          text primary key,
  run_id      text not null,
  runtime_id  text not null,
  epoch       integer not null,
  expires_at  timestamptz not null,
  status      text not null default 'active',
  created_at  timestamptz not null default now()
);
create index if not exists leases_run_idx on leases (run_id);

create table if not exists worktrees (
  id             text primary key,
  workstream_id  text not null,
  run_id         text,
  path           text not null,
  branch         text not null,
  base_ref       text not null,
  status         text not null default 'active',
  created_at     timestamptz not null default now()
);
create index if not exists worktrees_workstream_idx on worktrees (workstream_id);

create table if not exists command_log (
  idempotency_key  text primary key,
  command          text not null,
  response         jsonb not null,
  created_at       timestamptz not null default now()
);

-- Application preferences belong to the install, not to a harness profile.
-- Values are jsonb so new preferences can be added without a migration.
create table if not exists app_settings (
  key         text primary key,
  value       jsonb not null,
  updated_at  timestamptz not null default now()
);
`;

/**
 * Additive migrations.
 *
 * `create table if not exists` cannot evolve an existing database, and this app
 * keeps one PGlite dir per install. Every statement here must be a no-op when
 * already applied so boot stays replayable.
 */
export const MIGRATIONS: string[] = [
  `alter table workstreams add column if not exists pr_number integer`,
  `alter table workstreams add column if not exists pr_provider text`,
  `alter table repos add column if not exists provider text`,
  `alter table runs add column if not exists profile_id text`,
  `alter table harness_profiles add column if not exists settings jsonb not null default '{}'::jsonb`,
];
