import { DEFAULT_PROFILE_ID, DEFAULT_PROFILE_NAME } from "@autopilot/contracts";

/**
 * C1 — Domain & event model.
 *
 * The execution split (task / run / session) is the load-bearing decision:
 *  - Task   = desired outcome, stable across attempts
 *  - Run    = one execution attempt, immutable start, terminal state
 *  - Session= harness-native conversation state (may not exist if not resumable)
 *
 * `project_tasks` adds the planning level above that: a board item that records
 * intent before a branch exists and can own several execution workstreams. It
 * is control-plane state like projects, not part of a workstream's event log.
 *
 * `events` is append-only and is the only source of truth for workstream state.
 * Every projection below can be rebuilt by replaying it.
 */
export const SCHEMA = /* sql */ `
-- Who data belongs to (packages/contracts/src/profiles.ts). The id is stable:
-- renaming a profile never changes it, and every profile-owned row names it in
-- owner_profile_id (added in MIGRATIONS, after the default profile exists, so
-- an existing install's rows are backfilled to it). Not a harness profile.
create table if not exists profiles (
  id          text primary key,
  name        text not null,
  status      text not null default 'active',
  created_at  timestamptz not null default now(),
  updated_at  timestamptz not null default now(),
  check (status in ('active','disabled'))
);

create table if not exists projects (
  id          text primary key,
  name        text not null,
  slug        text not null unique,
  description text not null default '',
  -- Lifecycle stage shown on the portfolio page. Task/workstream statuses are
  -- execution state; this describes the project itself.
  stage       text not null default 'active',
  organization text,
  sort_order  integer not null default 0,
  -- Project-level settings that are not tied to one repository. jsonb keeps
  -- new capabilities additive without a migration for every option.
  configuration jsonb not null default '{}'::jsonb,
  external_source text,
  external_id text,
  workspace_count integer not null default 0,
  open_workspace_count integer not null default 0,
  last_active_at timestamptz,
  created_at  timestamptz not null default now(),
  updated_at  timestamptz not null default now()
);

-- A project owns one or more repositories. project_id stays the ownership
-- link (rather than a join table) because a checkout belongs to exactly one
-- project; the read model exposes the collection instead of assuming one.
create table if not exists repos (
  id             text primary key,
  project_id     text not null references projects(id) on delete cascade,
  name           text not null,
  mirror_path    text not null,
  remote_url     text,
  source_path    text,
  default_branch text not null default 'main',
  sort_order     integer not null default 0,
  created_at     timestamptz not null default now(),
  updated_at     timestamptz not null default now()
);
-- Indexes that depend on migrated columns are created after the migrations run;
-- see MIGRATIONS. Creating them here would fail on a database whose tables
-- predate those columns, because "create table if not exists" does not alter.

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

-- The install's credential vault. Only ciphertext is stored: the symmetric
-- vault key is created in the native app, lives in the OS secure store, and
-- never appears in a request, row, log or export.
create table if not exists credential_vaults (
  id            text primary key,
  recovery_wrap jsonb not null,
  created_at    timestamptz not null default now(),
  updated_at    timestamptz not null default now()
);

-- One sealed copy of the vault key per approved runtime (and, when device
-- management lands in #264, per trusted client device). The envelope is
-- opaque to the control plane.
create table if not exists credential_vault_recipients (
  vault_id             text not null references credential_vaults(id) on delete cascade,
  recipient_kind       text not null,
  recipient_id         text not null,
  recipient_fingerprint text,
  envelope             jsonb not null,
  created_at           timestamptz not null default now(),
  primary key (vault_id, recipient_kind, recipient_id),
  check (recipient_kind in ('runtime','device'))
);

-- A headless credential attached to one harness profile. The value is only
-- the native app's AEAD ciphertext; the vault key is not stored beside it.
create table if not exists harness_credentials (
  id          text primary key,
  profile_id  text not null references harness_profiles(id) on delete cascade,
  harness_id  text not null,
  kind        text not null,
  vault_id    text not null references credential_vaults(id) on delete cascade,
  ciphertext  jsonb not null,
  created_at  timestamptz not null default now(),
  updated_at  timestamptz not null default now(),
  -- Set when a lease carries this credential, so Settings can show whether a
  -- stored value is actually in use. It is a timestamp, never the value.
  last_used_at timestamptz,
  unique (profile_id, kind)
);

-- Retained access an agent holds to one external environment. The credential is
-- the native app's ciphertext under the install vault key, like every other
-- vault entry; a read never returns it. Several environments of one kind are
-- several rows, each with its own identity.
create table if not exists access_grants (
  id              text primary key,
  project_id      text not null,
  environment     text not null,
  environment_key text not null,
  kind            text not null,
  identity        text not null,
  state           text not null default 'awaiting_identity',
  setup_mode      text not null default 'manual',
  setup           jsonb not null default '[]'::jsonb,
  vault_id        text references credential_vaults(id) on delete set null,
  ciphertext      jsonb,
  approved_by     text,
  approved_at     timestamptz,
  last_used_at    timestamptz,
  revoked_at      timestamptz,
  created_at      timestamptz not null default now(),
  updated_at      timestamptz not null default now()
);
create index if not exists access_grants_project_idx on access_grants (project_id, environment_key);
-- What an agent may investigate where the user's problem happens: a computer
-- (a runtime) or an app on one (its logs, data folder, process and port).
-- Approved once with a reach: the computer it was asked for, or every
-- computer the project uses. Reads inside it are retained for later runs.
create table if not exists investigation_targets (
  id               text primary key,
  project_id       text not null,
  name             text not null,
  name_key         text not null,
  kind             text not null default 'app',
  runtime_id       text not null,
  scope            text not null default '',
  details          jsonb not null default '{}'::jsonb,
  reach            text not null default 'computer',
  state            text not null default 'awaiting_approval',
  approval_id      text,
  requested_by_run text,
  approved_by      text,
  approved_at      timestamptz,
  last_used_at     timestamptz,
  last_used_for    text,
  revoked_at       timestamptz,
  created_at       timestamptz not null default now()
);
create index if not exists investigation_targets_project_idx on investigation_targets (project_id, name_key);
-- Claude Code-style permission rules for investigation commands. A null
-- project applies to every project, a null runtime to every computer the
-- project uses. origin_runtime_id is the computer a rule was written for, so
-- its reach can be narrowed again after widening.
create table if not exists investigation_rules (
  id                text primary key,
  level             text not null,
  behavior          text not null,
  pattern           text not null,
  project_id        text,
  runtime_id        text,
  origin_runtime_id text,
  source            text,
  created_by        text,
  created_at        timestamptz not null default now()
);
create index if not exists investigation_rules_project_idx on investigation_rules (project_id);
-- Where a repository is checked out on someone's computer. The path is that
-- computer's; the control plane records it and never opens it.
create table if not exists repo_local_sources (
  repo_id    text not null references repos(id) on delete cascade,
  machine_id text not null,
  path       text not null,
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now(),
  primary key (repo_id, machine_id)
);

-- A local configuration file of a repository, as the native app's AEAD
-- ciphertext under the install vault key.
create table if not exists project_vault_files (
  id             text primary key,
  project_id     text not null references projects(id) on delete cascade,
  repo_id        text not null references repos(id) on delete cascade,
  rel_path       text not null,
  vault_id       text not null references credential_vaults(id) on delete cascade,
  ciphertext     jsonb not null,
  size           integer not null,
  sha256         text not null,
  mode           integer not null,
  source_machine text,
  created_at     timestamptz not null default now(),
  updated_at     timestamptz not null default now(),
  unique (repo_id, rel_path)
);

-- One subscription account the credential broker owns.
--
-- The refresh token is the native app's XChaCha20-Poly1305 ciphertext under the
-- install vault key, exactly like a headless credential. The broker opens the
-- vault key from a sealed copy (broker_vault_keys) whose X25519 secret lives
-- outside this database, so a database backup alone cannot refresh an account.
-- No plaintext token, access token or ciphertext is ever returned by a read.
create table if not exists broker_accounts (
  id                  text primary key,
  harness_id          text not null,
  display_name        text not null default '',
  account_id          text not null,
  plan_type           text,
  -- Always subscription for this table; it exists so a row can be marked
  -- credit-backed when live billing evidence has not been recorded.
  billing_evidence    text not null default 'unverified',
  status              text not null default 'active',
  status_reason       text,
  vault_id            text not null references credential_vaults(id) on delete cascade,
  -- Null after revocation: the lineage is invalidated rather than kept for a
  -- later retry. A reconnect writes a fresh ciphertext.
  ciphertext          jsonb,
  -- Short-lived access token, also encrypted under the vault key. Cleared on a
  -- reconnect and when the account is revoked.
  access_ciphertext   jsonb,
  access_expires_at   timestamptz,
  generation          integer not null default 1,
  token_endpoint      text not null,
  client_id           text not null,
  oauth_scope         text,
  last_refresh_at     timestamptz,
  last_mint_at        timestamptz,
  live_billing_tested_at timestamptz,
  revoked_at          timestamptz,
  created_at          timestamptz not null default now(),
  updated_at          timestamptz not null default now(),
  unique (harness_id, account_id),
  -- Any harness with a broker sign-in method; checked in code against the registry.
  check (billing_evidence in ('unverified','recorded')),
  check (status in ('active','needs_reconnect','revoked'))
);

-- The one refresher allowed to spend this account's refresh token. The row is
-- the durable lease: owner_id is an API-process instance, expires_at is
-- refreshed by the holder, and a loser must stop rather than race. generation
-- fences a lease that was taken before a rotation.
create table if not exists broker_refresh_leases (
  account_id  text primary key references broker_accounts(id) on delete cascade,
  owner_id    text not null,
  generation  integer not null,
  acquired_at timestamptz not null default now(),
  expires_at  timestamptz not null
);

-- A durable refresh-attempt record. in_flight is written before the vendor
-- call and replaced by an outcome afterwards, so a crash between the vendor's
-- rotation and the persist leaves evidence. The next mint treats that as
-- needs_reconnect instead of replaying the old token.
create table if not exists broker_refresh_attempts (
  id               text primary key,
  account_id       text not null references broker_accounts(id) on delete cascade,
  owner_id         text not null,
  generation_before integer not null,
  generation_after  integer,
  started_at       timestamptz not null default now(),
  committed_at     timestamptz,
  outcome          text not null default 'in_flight',
  error_code       text,
  error_detail     text,
  retry_safe       boolean not null default false,
  check (outcome in ('in_flight','rotated','failed','abandoned'))
);
create index if not exists broker_refresh_attempts_account_idx
  on broker_refresh_attempts (account_id, started_at desc);

-- The install vault key sealed to the broker's X25519 public key. The envelope
-- is useless without the broker secret held outside the database. One row.
create table if not exists broker_vault_keys (
  id            text primary key,
  envelope      jsonb not null,
  fingerprint   text,
  created_at    timestamptz not null default now(),
  updated_at    timestamptz not null default now()
);

-- A native app installation that the operator trusted as a client device.
-- It holds no lease; it holds a wrapped copy of the vault key so a second Mac
-- can decrypt credentials locally after the user approves it.
create table if not exists client_devices (
  id                text primary key,
  name              text not null,
  host              text,
  os                text,
  arch              text,
  public_key        text not null,
  fingerprint       text not null unique,
  approval_state    text not null default 'pending',
  approved_by       text,
  approved_at       timestamptz,
  rejected_at       timestamptz,
  removed_at        timestamptz,
  last_seen         timestamptz,
  created_at        timestamptz not null default now()
);

-- Who approved, revoked or rotated something in the credential vault. This is
-- a dedicated ledger rather than the workstream event log: Settings actions
-- are install-wide and must stay readable after the runtime row changes.
create table if not exists settings_audit (
  id             text primary key,
  action         text not null,
  subject_kind   text not null,
  subject_id     text not null,
  subject_label  text not null default '',
  actor_id       text not null,
  detail         jsonb not null default '{}'::jsonb,
  created_at     timestamptz not null default now()
);
create index if not exists settings_audit_created_idx on settings_audit (created_at desc);

-- A planning task is the level above a workstream: it records intent before
-- any branch or run exists, and one planning task can own several execution
-- workstreams. Status and sort_order belong to the board; workstream status is
-- the progress of a specific sub-task, not of the task itself.
create table if not exists project_tasks (
  id                text primary key,
  project_id        text not null references projects(id) on delete cascade,
  title             text not null,
  objective         text not null default '',
  status            text not null default 'backlog',
  sort_order        integer not null default 0,
  -- A design ticket is the same board item with a different kind. It uses the
  -- same statuses and columns; its stage state lives in design_reviews.
  kind              text not null default 'feature',
  -- Default-off flag on a feature ticket. Setting it creates/links one design
  -- ticket; clearing it before any design work started removes that ticket.
  needs_design      boolean not null default false,
  -- A human skipped this feature's design gate: who, when and why. Stored as a
  -- skip, never as an approval; clearing it restores the block.
  design_skipped_at timestamptz,
  design_skipped_by text,
  design_skip_reason text,
  -- An explicit worker harness/account/model for this ticket. All null means
  -- the project worker default applies; an explicit adapter never silently
  -- falls back to it. A run copies these values when it starts.
  worker_adapter    text,
  worker_model      text,
  worker_profile_id text,
  -- Discovery, the first phase of an engineering run: what the agent inspected,
  -- what it could not, the risks, its recommendation, and the human decision on
  -- a split. One JSON record so the board, the ticket and the run read one state.
  discovery         jsonb,
  -- A repeat report's investigation: why the earlier fixes didn't hold, as the
  -- investigation run wrote it before any code (repeat-report.ts).
  investigation     jsonb,
  -- A design ticket points at the feature/implementation ticket it serves.
  design_for_task_id text references project_tasks(id) on delete set null,
  design_intent     text,
  design_mode       text,
  design_pack_id    text,
  -- On the implementation ticket: the exact G3-pinned spec attached to it.
  -- Plain text because design_versions/design_reviews are created below this
  -- table; the ownership rules are enforced by the design flow.
  design_spec_version_id text,
  design_spec_review_id  text,
  -- External tracker identity (Linear, GitHub Issues). Kept nullable on the
  -- same row so a sync adopts this task instead of duplicating it.
  external_source   text,
  external_id       text,
  -- The human-facing ticket key ("ENG-123") and its numeric part are copied
  -- out of external_metadata so a card can show the ticket reference without
  -- parsing provider JSON.
  external_identifier text,
  external_number   integer,
  external_url      text,
  external_metadata jsonb not null default '{}'::jsonb,
  -- The provider's workflow state is cached separately from the board status.
  -- It is what lets a later sync distinguish "moved in Linear" from "moved on
  -- our board" without trusting a timestamp alone.
  external_state_id   text,
  external_state_name text,
  external_state_type text,
  external_updated_at timestamptz,
  -- Assignment is intentionally explicit. assignee_id is the provider's
  -- user id (Linear user id for an imported ticket) so a claim can be pushed
  -- back without guessing from a display name.
  assignee_id       text,
  assignee_name     text,
  assignee_email    text,
  -- A snapshot of the last agreed local and remote values. Both sides are
  -- stored so a two-way sync can tell which side changed since the last pass.
  sync_state        jsonb not null default '{}'::jsonb,
  last_synced_at    timestamptz,
  -- Display state for an imported ticket the viewer does not want on the
  -- board. It is deliberately outside status and outside the sync snapshot:
  -- a later import/update of the same issue must not rewrite or clear it.
  ignored_at        timestamptz,
  created_at        timestamptz not null default now(),
  updated_at        timestamptz not null default now()
);
create index if not exists project_tasks_board_idx on project_tasks (status, sort_order);
create index if not exists project_tasks_project_idx on project_tasks (project_id, status, sort_order);

-- Rough notes are the project-scoped capture layer above the planning board.
-- A note always belongs to exactly one project and never becomes a second chat,
-- ticket or wiki. promoted_task_id is the only origin link; the ticket row is
-- not modified. The partial unique index makes one ticket have at most one
-- origin note, while the promotion transaction enforces one ticket per note.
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
  dismissed_at      timestamptz,
  dismissed_reason  text,
  dismissed_from    text,
  revision          integer not null default 1,
  created_by        text not null default 'local-user',
  updated_by        text not null default 'local-user',
  -- Global capture and the PM chat reuse this table instead of introducing a
  -- second note store. These columns record how the destination was chosen;
  -- notes created in the project editor leave them null. All are additive.
  capture_id        text,
  captured_via      text,
  route_basis       text,
  route_confidence  numeric,
  route_shorthand   text,
  -- Stable per-request key for notes the PM filed from chat. The unique
  -- partial index makes a retried request return its original note instead of
  -- creating a duplicate; ordinary notes leave this null.
  origin_key        text,
  created_at        timestamptz not null default now(),
  updated_at        timestamptz not null default now(),
  check (status in ('raw', 'shaping', 'promoted', 'archived', 'dismissed')),
  check (archived_from is null or archived_from in ('raw', 'shaping')),
  check (dismissed_from is null or dismissed_from in ('raw', 'shaping')),
  check (title <> '' or body <> '')
);
create index if not exists project_notes_project_updated_idx
  on project_notes (project_id, updated_at desc);
create index if not exists project_notes_project_status_idx
  on project_notes (project_id, status, updated_at desc);
create unique index if not exists project_notes_promoted_task_idx
  on project_notes (promoted_task_id)
  where promoted_task_id is not null;
-- The capture index depends on a migrated column, so it is created in
-- MIGRATIONS after the ALTER; creating it here would break an existing install.

-- The intake row for global capture. A note is accepted here before its
-- destination is known, so pending/failed/needs_project survives reload and a
-- restart. Once filed, project_notes is the single note store and this row is
-- the routing history that links back to it.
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
);
create index if not exists note_captures_status_idx
  on note_captures (status, created_at desc);
create index if not exists note_captures_project_note_idx
  on note_captures (project_note_id);

-- Append-only provenance for a note that moved projects. Project names are
-- resolved on read so this stays honest even if a project is later renamed.
create table if not exists project_note_transfers (
  id                text primary key,
  note_id           text not null references project_notes(id) on delete cascade,
  from_project_id   text not null,
  to_project_id     text not null,
  moved_by          text not null default 'local-user',
  moved_at          timestamptz not null default now(),
  note_revision     integer not null default 1
);
create index if not exists project_note_transfers_note_idx
  on project_note_transfers (note_id, moved_at asc);

-- A note may produce several independently valuable tickets. The link is the
-- backlink from the archived note to every ticket, and the ticket read model
-- joins through it. unique(task_id) keeps one origin note per ticket; the
-- nullable proposal_id makes an approved refinement proposal create a ticket
-- once even if two windows race the approval. promoted_task_id above remains
-- the legacy single-pointer fallback for rows written before this table.
create table if not exists project_note_tickets (
  id          text primary key,
  project_id  text not null references projects(id) on delete cascade,
  note_id     text not null references project_notes(id) on delete cascade,
  task_id     text not null references project_tasks(id) on delete cascade,
  proposal_id text,
  created_at  timestamptz not null default now(),
  unique (note_id, task_id),
  unique (task_id)
);
create index if not exists project_note_tickets_note_idx
  on project_note_tickets (note_id, created_at);
create unique index if not exists project_note_tickets_proposal_idx
  on project_note_tickets (proposal_id)
  where proposal_id is not null;

-- A note may produce several independently valuable tickets. The link is the
-- backlink from the archived note to every ticket, and the ticket read model
-- joins through it. unique(task_id) keeps one origin note per ticket; the
-- nullable proposal_id makes an approved refinement proposal create a ticket
-- once even if two windows race the approval. promoted_task_id above remains
-- the legacy single-pointer fallback for rows written before this table.
create table if not exists project_note_tickets (
  id          text primary key,
  project_id  text not null references projects(id) on delete cascade,
  note_id     text not null references project_notes(id) on delete cascade,
  task_id     text not null references project_tasks(id) on delete cascade,
  proposal_id text,
  created_at  timestamptz not null default now(),
  unique (note_id, task_id),
  unique (task_id)
);
create index if not exists project_note_tickets_note_idx
  on project_note_tickets (note_id, created_at);
create unique index if not exists project_note_tickets_proposal_idx
  on project_note_tickets (proposal_id)
  where proposal_id is not null;

-- Integrations are per project, not per install: two projects can point at
-- different tickets, teams or providers, and disabling one must not affect the
-- others. provider is the extension point for future trackers; the provider
-- driver owns the meaning of config.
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
);
create index if not exists project_integrations_project_idx on project_integrations (project_id, provider);
create unique index if not exists project_integrations_project_provider_name_idx
  on project_integrations (project_id, provider, name);

-- The environments a project is supposed to have. This is inventory, not
-- infrastructure: it records what the product declares and which integration
-- reports each environment's state. Nothing here deploys anything.
--
-- derived marks an inventory filled from the project on first read so an
-- existing project never opens on an empty environment tab. Editing a derived
-- row keeps the flag; it only says where the row came from.
create table if not exists project_environments (
  id              text primary key,
  project_id      text not null references projects(id) on delete cascade,
  name            text not null,
  kind            text not null default 'custom',
  url             text,
  provider        text not null default 'none',
  protected       boolean not null default false,
  derived         boolean not null default false,
  repository_id   text references repos(id) on delete set null,
  release_flow    jsonb,
  detection       jsonb,
  required_checks jsonb not null default '[]'::jsonb,
  required_flags  jsonb not null default '[]'::jsonb,
  sort_order      integer not null default 0,
  created_at      timestamptz not null default now(),
  updated_at      timestamptz not null default now()
);
create index if not exists project_environments_project_idx
  on project_environments (project_id, sort_order, created_at);
create unique index if not exists project_environments_project_name_idx
  on project_environments (project_id, name);

-- One reading of an environment's state. Readings are append-only: the newest
-- row is the last known state, and an old row is exactly what makes a "stale"
-- label honest. A provider that cannot be reached writes nothing.
create table if not exists environment_observations (
  id             text primary key,
  environment_id text not null references project_environments(id) on delete cascade,
  health         text not null default 'unknown',
  version        text,
  commit_sha     text,
  deployed_at    timestamptz,
  checks         jsonb not null default '[]'::jsonb,
  flags          jsonb not null default '[]'::jsonb,
  detail         text,
  checked_at     timestamptz not null default now(),
  created_at     timestamptz not null default now()
);
create index if not exists environment_observations_environment_idx
  on environment_observations (environment_id, checked_at desc);

-- Every production release attempt, including the ones the guard refused.
-- A blocked or failed attempt keeps the previous observation untouched, so the
-- inventory still shows what is actually deployed.
create table if not exists environment_releases (
  id             text primary key,
  project_id     text not null references projects(id) on delete cascade,
  environment_id text not null references project_environments(id) on delete cascade,
  version        text not null,
  commit_sha     text,
  status         text not null default 'blocked',
  triggered_by   text not null,
  confirmation   text not null default '',
  message        text not null default '',
  blockers       jsonb not null default '[]'::jsonb,
  created_at     timestamptz not null default now(),
  started_at     timestamptz,
  finished_at    timestamptz
);
create index if not exists environment_releases_project_idx
  on environment_releases (project_id, created_at desc);
create index if not exists environment_releases_environment_idx
  on environment_releases (environment_id, created_at desc);

create table if not exists workstreams (
  id           text primary key,
  project_id   text not null references projects(id) on delete cascade,
  project_task_id text references project_tasks(id) on delete set null,
  repo_id      text references repos(id),
  title        text not null,
  objective    text not null default '',
  status       text not null default 'queued',
  branch       text not null,
  base_branch  text not null default 'main',
  external_source text,
  external_id  text,
  pr_url       text,
  pr_number    integer,
  pr_provider  text,
  pr_status    jsonb,
  imported_session jsonb,
  external_path text,
  repo_ready   boolean not null default true,
  workspace_mode text,
  head_sha     text,
  -- The base commit the branch left from. Kept because a fast-forward merge
  -- makes the current base contain the branch, so base..branch is empty.
  branch_base_sha text,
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
  -- 'work' for normal turns and 'conflict_fix' for a run asked to merge the
  -- latest base. The worker uses it to grant the narrow git exception.
  mode           text not null default 'work',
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
  -- Consumption recorded when the run ends. Null means "not measured", never
  -- zero: the status bar must be able to say which numbers are unavailable.
  input_tokens      bigint,
  output_tokens     bigint,
  cost_usd          numeric(14, 6),
  duration_ms       bigint,
  usage_source      text,
  usage_detail      text,
  usage_recorded_at timestamptz,
  -- Stated before the harness starts, so spend is never silent. subscription
  -- draws on the broker account; credits uses the profile's API key.
  billing_mode      text,
  billing_label     text,
  billing_source    text,
  broker_account_id text,
  waiting        text,
  created_at     timestamptz not null default now()
);

-- Images attached to a task or a steering message.
--
-- The bytes live on disk in a content-addressed store (<dataDir>/attachments),
-- not in this table: base64 payloads bloat the embedded database's memory and
-- every row read pays for them. The sha256 column names the file; storage='db'
-- marks a legacy row whose data column has not been migrated yet.
create table if not exists attachments (
  id             text primary key,
  workstream_id  text references workstreams(id) on delete cascade,
  task_id        text references tasks(id) on delete cascade,
  run_id         text references runs(id) on delete cascade,
  name           text not null,
  mime_type      text not null,
  size           integer not null,
  storage        text not null default 'db',
  sha256         text,
  data           text,
  created_at     timestamptz not null default now()
);
create index if not exists attachments_workstream_idx on attachments (workstream_id);
create index if not exists attachments_task_idx on attachments (task_id);

-- Session exists only where the harness can actually resume. Absence is
-- information, not a null to paper over.
-- One-off data migrations that must not re-run on every boot.
create table if not exists schema_markers (
  id          text primary key,
  detail      jsonb not null default '{}'::jsonb,
  applied_at  timestamptz not null default now()
);

-- A plugin node's agent turn. It is not a workstream run: the engineering
-- queue stays the only writer of runs, and a node opts in by enqueueing here.
create table if not exists node_turns (
  id               text primary key,
  project_id       text not null references projects(id) on delete cascade,
  agent            text not null,
  workstream_id    text references workstreams(id) on delete set null,
  -- The ticket a turn judges before any workstream exists (Discovery), so
  -- the workstream started on it later lists the turn among its stages.
  project_task_id  text references project_tasks(id) on delete set null,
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
);
create index if not exists node_turns_queue_idx on node_turns (status, created_at);

create table if not exists sessions (
  id                  text primary key,
  run_id              text references runs(id) on delete cascade,
  node_turn_id        text references node_turns(id) on delete cascade,
  workstream_id       text,
  harness_session_id  text,
  resumable           boolean not null default false,
  created_at          timestamptz not null default now(),
  check (run_id is not null or node_turn_id is not null)
);

create table if not exists events (
  seq            bigserial primary key,
  workstream_id  text,
  run_id         text,
  type           text not null,
  payload        jsonb not null default '{}'::jsonb,
  actor_id       text not null default 'local-user',
  created_at     timestamptz not null default now(),
  -- Every chat's transcript lives here; workstream_id and run_id stay set only
  -- for workstream rows, so workstream readers never see another surface.
  chat_surface   text,
  chat_id        text,
  turn_id        text
);
create index if not exists events_workstream_idx on events (workstream_id, seq);
create index if not exists events_chat_idx on events (chat_surface, chat_id, seq);
-- Completion folds the run's published screenshots into run.completed, and the
-- pull-request tool reads its deferred request by run, so run-scoped reads need
-- their own index.
create index if not exists events_run_idx on events (run_id, seq);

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

-- Agent tool calls the user chose to "always allow" for a project
-- (bash:<words> or tool:<Name>, see contracts/tool-approval.ts).
create table if not exists tool_approval_rules (
  project_id  text not null,
  rule        text not null,
  created_at  timestamptz not null default now(),
  created_by  text,
  primary key (project_id, rule)
);

create table if not exists runtimes (
  id                text primary key,
  name              text not null,
  host              text,
  os                text,
  arch              text,
  capabilities      jsonb not null default '{}'::jsonb,
  status            text not null default 'offline',
  token             text not null,
  -- Per-device identity. The public key is the device's proof; the private
  -- half is only ever in the runtime's OS secure store.
  public_key        text,
  fingerprint       text,
  approval_state    text not null default 'pending',
  approved_by       text,
  approved_at       timestamptz,
  rejected_at       timestamptz,
  removed_at        timestamptz,
  key_changed_at    timestamptz,
  -- True only for rows that existed before per-device keys. Their first
  -- presented key is approved once (upgrade grandfathering), never silently.
  legacy_unclaimed  boolean not null default false,
  -- How many agents it runs at once, when set in the app; null follows the worker or the default.
  max_concurrent    integer,
  last_seen         timestamptz,
  created_at        timestamptz not null default now()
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

-- A durable recovery point for one run. It survives an API restart and a lost
-- worker, and names the branch and worktree a resumed attempt must keep using.
-- steps_done/safe_point are updated from the events the worker reports, so
-- a resumed run continues instead of repeating work.
create table if not exists run_checkpoints (
  run_id             text primary key references runs(id) on delete cascade,
  workstream_id      text not null,
  branch             text,
  worktree_path      text,
  base_sha           text,
  head_sha           text,
  steps_done         integer not null default 0,
  steps_total        integer not null default 0,
  -- The last event sequence that is known to be durable for this run.
  safe_event_seq     bigint,
  -- A short, human-readable description of where the run can continue from.
  safe_point         text not null default '',
  resume_session_id  text,
  interruptions      integer not null default 0,
  recoveries         integer not null default 0,
  last_interrupted_at timestamptz,
  last_resumed_at    timestamptz,
  -- Set when recovery is exhausted: the run waits for one explicit resume.
  parked_reason      text,
  updated_at         timestamptz not null default now()
);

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

-- External MCP clients authenticate with a bearer token. Only a SHA-256 hash
-- and a short display prefix are stored; the plaintext token is returned once,
-- when the client is created, and can never be read back or shown in a list.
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
);

-- A grant is the per-client, per-project scope list. Revoking a grant keeps
-- the row for audit and can be re-enabled without minting a new token.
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
);
create index if not exists mcp_grants_project_idx on mcp_grants (project_id, client_id);

-- Every authenticated tool call is recorded with the client identity. Reads
-- are audited too: "who saw this project" is part of attributable access.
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
);
create index if not exists mcp_calls_client_idx on mcp_calls (client_id, created_at desc);
create index if not exists mcp_calls_project_idx on mcp_calls (project_id, created_at desc);

-- Shared tool library. A definition is managed once; every edit appends an
-- immutable version, and grants pin the version they were made against. The
-- definition itself never stores a credential: secret_ref names an entry in
-- an existing secret store (an environment variable or a project integration
-- field), and the value is resolved at use time.
create table if not exists tool_definitions (
  id              text primary key,
  key             text not null unique,
  name            text not null,
  description     text not null default '',
  permission      text not null,
  parameters      jsonb not null default '[]'::jsonb,
  secret_ref      text,
  -- The runtime handler this definition maps to. Null means the definition is
  -- management-only until a runtime ships a handler for the key.
  handler         text,
  current_version integer not null default 1,
  created_by      text not null default 'local-user',
  archived_at     timestamptz,
  created_at      timestamptz not null default now(),
  updated_at      timestamptz not null default now()
);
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
);
create index if not exists tool_versions_tool_idx on tool_versions (tool_id, version desc);

-- A grant is deliberately scoped: role grants apply everywhere, project grants
-- only in one project. A project grant wins over a role grant for the same
-- tool. Revoking keeps the row for audit; a re-grant re-enables it.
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
);
create index if not exists tool_grants_scope_idx on tool_grants (scope_kind, scope_id, revoked_at);

-- Snapshot of the tools a lease was issued with. The row is the version pin:
-- a later definition edit must not change what a running worker may call.
-- Access is still checked against live grants so revocation takes effect.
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
);
create index if not exists tool_leases_lease_idx on tool_leases (lease_id);

-- PM conversations are planning state, never code branches or pull requests.
-- The kind column separates an ordinary PM conversation from the visible
-- approval surface used by external MCP clients. Both are planning state; an
-- MCP conversation never talks to a harness and cannot fabricate a PM turn.
create table if not exists planning_plans (
 project_id text primary key references projects(id) on delete cascade,
 body text not null, revision integer not null default 1,
 updated_at timestamptz not null default now()
);
create table if not exists planning_conversations (
 id text primary key, project_id text not null references projects(id) on delete cascade,
 title text not null, kind text not null default 'pm',
 -- A canvas-kind conversation for one design ticket: that ticket's design
 -- sub-agent, which works on the ticket's isolated canvas. Null for the
 -- project's own canvas agent.
 design_task_id text references project_tasks(id) on delete cascade,
 created_at timestamptz not null default now(), updated_at timestamptz not null default now()
);
create index if not exists planning_conversations_project on planning_conversations(project_id, updated_at);
create unique index if not exists planning_conversations_external_idx
  on planning_conversations(project_id) where kind = 'mcp';
create unique index if not exists planning_conversations_project_canvas_idx
  on planning_conversations(project_id) where kind = 'canvas' and design_task_id is null;
create unique index if not exists planning_conversations_ticket_canvas_idx
  on planning_conversations(design_task_id) where kind = 'canvas' and design_task_id is not null;
create table if not exists planning_actions (
 id text primary key, conversation_id text not null references planning_conversations(id) on delete cascade,
 -- A chat_turns id. No foreign key, so a downgraded build that writes
 -- planning_turns again can still record actions.
 turn_id text not null, request_key text not null,
 action jsonb not null, reason text not null, expected_updated_at timestamptz,
 project_task_id text,
 -- Who originated the action. PM actions leave these null; an MCP proposal
 -- records the named client so an approval or start is attributable.
 actor_kind text, actor_id text, actor_name text,
 status text not null default 'pending', result jsonb, created_at timestamptz not null default now(),
 unique(conversation_id,request_key)
);

-- A named credential requested from a conversation, and its presence state.
-- Values never live here: they are written to the existing project credential
-- store (project_integrations, provider 'config') or the account setting
-- store. This ledger only says what was asked, for which scope, and whether
-- the value is set, so the conversation never carries the secret.
create table if not exists configuration_requests (
  id               text primary key,
  project_id       text not null references projects(id) on delete cascade,
  conversation_id  text not null references planning_conversations(id) on delete cascade,
  -- A chat_turns id. No foreign key, for the same reason planning_actions has none.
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
);
create index if not exists configuration_requests_project_idx
  on configuration_requests (project_id, created_at desc);


-- A breakout is a focused second conversation inside one project, linked to
-- the PM thread that opened it. It is not a second project, board or note
-- store: its conversation is a planning_conversations row and its findings
-- return through project_notes and planning_actions. A breakout can only be
-- opened from a PM conversation, so nested breakouts cannot exist in v1.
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
);
create index if not exists planning_breakouts_project_idx on planning_breakouts (project_id, updated_at desc);
create index if not exists planning_breakouts_parent_idx on planning_breakouts (parent_conversation_id, updated_at desc);

-- Agent threads (agent-threads.ts): one per pair of agents, the asking chat
-- and the agent it asks (a project's PM, or a workstream's worker). The
-- answerer's chat is where it answers: the PM's hidden thread conversation,
-- or the workstream itself.
create table if not exists agent_threads (
 id text primary key,
 project_id text not null references projects(id) on delete cascade,
 asker_kind text not null,
 asker_surface text not null,
 asker_chat_id text not null,
 asker_name text not null,
 answerer_kind text not null,
 answerer_id text not null,
 answerer_surface text not null,
 answerer_chat_id text not null,
 answerer_name text not null,
 created_at timestamptz not null default now(),
 updated_at timestamptz not null default now(),
 unique (asker_surface, asker_chat_id, answerer_kind, answerer_id),
 check (asker_kind in ('head_of_product','pm')),
 check (answerer_kind in ('pm','workstream'))
);
create index if not exists agent_threads_answerer_idx on agent_threads (answerer_surface, answerer_chat_id);
-- One question and its reply. delivered_at is when the asking agent's turn
-- took the reply; until then a turn of its own is started for it.
create table if not exists agent_exchanges (
 id text primary key,
 thread_id text not null references agent_threads(id) on delete cascade,
 request_key text not null,
 asked_turn_id text,
 question text not null,
 status text not null default 'waiting',
 answer text,
 answer_turn_id text,
 error text,
 created_at timestamptz not null default now(),
 answered_at timestamptz,
 delivered_at timestamptz,
 unique (thread_id, request_key),
 check (status in ('waiting','asked','answered','failed'))
);
create index if not exists agent_exchanges_thread_idx on agent_exchanges (thread_id, created_at);

-- One row per reported worker event; the primary key is the dedupe rule.
-- The report itself is the pm.report row in the PM conversation.
create table if not exists pm_reports (
 dedupe_key text primary key,
 project_id text not null references projects(id) on delete cascade,
 conversation_id text not null references planning_conversations(id) on delete cascade,
 workstream_id text not null,
 source_seq bigint not null,
 kind text not null,
 disposition text not null,
 created_at timestamptz not null default now()
);
create index if not exists pm_reports_conversation_idx on pm_reports (conversation_id, created_at desc);
-- The last event seq the reporter has read, so a restart resumes instead of
-- replaying history or dropping events emitted while the API was down.
create table if not exists pm_report_cursor (
 id text primary key,
 seq bigint not null
);
-- When each workstream's forge state was last read (domain/repository-freshness.ts):
-- the last attempt, the last successful read and why the last attempt failed.
-- Bookkeeping for the pollers, not a projection: the readings themselves are
-- events (change.observed, ci.observed).
create table if not exists repository_readings (
 workstream_id text not null references workstreams(id) on delete cascade,
 kind text not null,
 attempted_at timestamptz not null,
 checked_at timestamptz,
 error text,
 primary key (workstream_id, kind)
);

-- Initiatives: the PM's living account of one outcome above its tickets
-- (domain/initiatives.ts). Ticket status stays on project_tasks; an
-- initiative only reads it. Every change is a row in the events table.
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
create unique index if not exists project_initiatives_request_idx on project_initiatives(project_id, request_key) where request_key is not null;
create index if not exists project_initiatives_project_idx on project_initiatives(project_id, updated_at);
create index if not exists project_initiative_events_idx on project_initiative_events(initiative_id, created_at);

-- A refinement session is the scope of one PM refinement run. Notes and their
-- per-session state live here so the surface survives a reload; the proposals
-- themselves stay in planning_actions rather than a second proposal store.
create table if not exists note_refinement_sessions (
 id text primary key,
 project_id text not null references projects(id) on delete cascade,
 conversation_id text not null references planning_conversations(id) on delete cascade,
 status text not null default 'open',
 created_at timestamptz not null default now(),
 updated_at timestamptz not null default now(),
 check (status in ('open','completed'))
);
create index if not exists note_refinement_sessions_conversation_idx
  on note_refinement_sessions (conversation_id, created_at desc);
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
);
create index if not exists note_refinement_items_note_idx
  on note_refinement_items (note_id);
-- What the discussion changed in a draft (revise, split, merge, drop) and why.
-- The draft itself stays in planning_actions; this is only its history.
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
);
create index if not exists note_refinement_revisions_session_idx
  on note_refinement_revisions (session_id, created_at);

-- Design reviews belong to one design ticket. They are deliberately not a
-- board column and they never change a ticket's status by themselves: the ticket
-- owns board state, the review owns stages, versions and gates.
create table if not exists design_reviews (
  id                       text primary key,
  project_id               text not null references projects(id) on delete cascade,
  -- The design ticket that owns this review.
  project_task_id          text references project_tasks(id) on delete set null,
  -- The feature/implementation ticket this design serves.
  design_for_task_id       text references project_tasks(id) on delete set null,
  intent                   text not null default 'new_feature',
  context                  jsonb not null default '{}'::jsonb,
  -- Current-product evidence captured for this pass: commit, screenshots,
  -- components/tokens/conventions and exactly what is missing. It is an
  -- evidence pack, not a component store.
  grounding                jsonb not null default '{}'::jsonb,
  title                    text not null,
  brief                    text not null,
  mode                     text not null,
  pack_id                  text,
  status                   text not null default 'in_progress',
  stage                    text not null default 'brief',
  -- How many directions the next/current iteration asks for. A per-review
  -- setting, not a fixed workflow constant; earlier version rows are untouched.
  design_count             integer not null default 4,
  chosen_direction_id      text,
  chosen_direction_version_id text,
  pinned_spec_version_id   text,
  handoff_version_id       text,
  handoff_project_task_id  text references project_tasks(id) on delete set null,
  last_error               text,
  created_at               timestamptz not null default now(),
  updated_at               timestamptz not null default now()
);
create index if not exists design_reviews_project_idx on design_reviews (project_id, updated_at desc);
create index if not exists design_reviews_task_idx on design_reviews (project_task_id, updated_at desc);

-- One row per run of a stage. Re-running inserts a new version; artifact
-- content is never updated, so an approved/pinned version cannot drift.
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
);
create index if not exists design_versions_review_idx on design_versions (review_id, stage, version);

-- Gate history is kept even when a gate is rejected. Approval is unique per
-- review/gate because v1 has exactly three gates and each is decided once.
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
);
create index if not exists design_gate_review_idx on design_gate_decisions (review_id, gate, created_at);
create unique index if not exists design_gate_approved_idx
  on design_gate_decisions (review_id, gate) where decision = 'approved';

-- A carry-forward decision is not a gate. A row says one direction in one
-- directions version was kept or discarded; the version itself is immutable.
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
);
create index if not exists design_direction_review_idx
  on design_direction_decisions (review_id, version_id, created_at);

-- Model-routing policies authored in the native routing pane. A row is the
-- whole graph (nodes and typed connections) plus the ordered project scope.
-- The node-kind behaviour lives in @autopilot/contracts, not in this table.
create table if not exists routing_policies (
  id               text primary key,
  project_id       text not null references projects(id) on delete cascade,
  name             text not null,
  description      text not null default '',
  -- Optional harness-account (profile) scope; null means the project's fleet.
  scope_account_id text references harness_profiles(id) on delete set null,
  position         integer not null default 0,
  version          integer not null default 1,
  definition       jsonb not null default '{}'::jsonb,
  archived_at      timestamptz,
  created_at       timestamptz not null default now(),
  updated_at       timestamptz not null default now()
);
create index if not exists routing_policies_project_idx
  on routing_policies (project_id, position, created_at);

-- Durable project memory. This is deliberately not a transcript store: a row
-- is one concise claim written by the PM at the end of a session, with its
-- assessment provenance. search_vector is maintained on every write so
-- retrieval never depends on a model call or a background worker.
create table if not exists memories (
  id                     text primary key,
  project_id             text not null references projects(id) on delete cascade,
  title                  text not null default '',
  statement              text not null,
  tags                   jsonb not null default '[]'::jsonb,
  importance             integer not null default 3,
  status                 text not null default 'active',
  revision               integer not null default 1,
  supersedes_id          text references memories(id) on delete set null,
  superseded_by_id       text references memories(id) on delete set null,
  source_session_surface text,
  source_session_id      text,
  source_ref             text,
  author_kind            text not null default 'pm',
  author_id              text not null default 'pm',
  assessed_by            text not null default 'pm',
  assessed_at            timestamptz not null default now(),
  created_at             timestamptz not null default now(),
  updated_at             timestamptz not null default now(),
  retired_at             timestamptz,
  retired_by             text,
  search_vector          tsvector,
  check (statement <> ''),
  check (status in ('active','superseded','retired')),
  check (importance between 1 and 5)
);
create index if not exists memories_project_status_idx
  on memories (project_id, status, updated_at desc);
create index if not exists memories_supersedes_idx on memories (supersedes_id);
create index if not exists memories_search_idx on memories using gin (search_vector);

-- Append-only statement history. A correction or retirement adds a version;
-- the memory row points at the current one. Nothing here is updated.
create table if not exists memory_versions (
  id                text primary key,
  memory_id         text not null references memories(id) on delete cascade,
  project_id        text not null references projects(id) on delete cascade,
  revision          integer not null,
  title             text not null default '',
  statement         text not null,
  tags              jsonb not null default '[]'::jsonb,
  importance        integer not null default 3,
  status            text not null default 'active',
  correction_reason text not null default '',
  corrected_by      text not null default 'local-user',
  created_at        timestamptz not null default now(),
  unique (memory_id, revision),
  check (status in ('active','superseded','retired'))
);
create index if not exists memory_versions_memory_idx
  on memory_versions (memory_id, revision desc);

-- Sharing is an explicit, auditable action. Retrieval checks this table (not
-- a prompt rule) and only the owning project may share or correct a memory.
create table if not exists memory_shares (
  id              text primary key,
  memory_id       text not null references memories(id) on delete cascade,
  from_project_id text not null references projects(id) on delete cascade,
  to_project_id   text not null references projects(id) on delete cascade,
  shared_by       text not null default 'local-user',
  created_at      timestamptz not null default now(),
  unique (memory_id, to_project_id),
  check (from_project_id <> to_project_id)
);
create index if not exists memory_shares_to_idx
  on memory_shares (to_project_id, created_at desc);

-- A working agent's candidate learning. This is an inbox, not memory: only a
-- PM assessment can promote one into memories.
create table if not exists memory_candidates (
  id            text primary key,
  project_id    text not null references projects(id) on delete cascade,
  session_kind  text not null,
  session_id    text not null,
  task_id       text references project_tasks(id) on delete set null,
  run_id        text,
  author_kind   text not null default 'worker',
  author_id     text not null,
  statement     text not null,
  evidence      text not null default '',
  tags          jsonb not null default '[]'::jsonb,
  status        text not null default 'pending',
  content_hash  text not null,
  memory_id     text references memories(id) on delete set null,
  assessed_by   text,
  assessed_at   timestamptz,
  created_at    timestamptz not null default now(),
  unique (session_kind, session_id, content_hash),
  check (status in ('pending','accepted','rejected')),
  check (statement <> '')
);
create index if not exists memory_candidates_project_idx
  on memory_candidates (project_id, status, created_at desc);

-- One assessment per session. The unique key makes "write once per session"
-- a database rule even if a PM retries the tool call after a dropped reply.
create table if not exists memory_assessments (
  id              text primary key,
  project_id      text not null references projects(id) on delete cascade,
  session_surface text not null default 'pm',
  session_id      text not null,
  assessed_by     text not null,
  assessed_at     timestamptz not null default now(),
  summary         text not null default '',
  decisions       jsonb not null default '[]'::jsonb,
  created_at      timestamptz not null default now(),
  unique (project_id, session_surface, session_id)
);
create index if not exists memory_assessments_project_idx
  on memory_assessments (project_id, assessed_at desc);

-- The exact cited set a PM turn or worker run started with. Immutable: a later
-- correction changes memories, never this snapshot. One per subject.
create table if not exists memory_injections (
  id             text primary key,
  project_id     text not null references projects(id) on delete cascade,
  subject_kind   text not null default 'worker_run',
  subject_id     text not null,
  surface        text not null default '',
  query          text not null default '',
  memory_ids     jsonb not null default '[]'::jsonb,
  snapshot       jsonb not null default '{}'::jsonb,
  token_estimate integer not null default 0,
  created_at     timestamptz not null default now(),
  unique (subject_kind, subject_id),
  check (subject_kind in ('pm_turn','worker_run'))
);
create index if not exists memory_injections_project_idx
  on memory_injections (project_id, created_at desc);

-- Honest index state for the UI. search_vector is written synchronously, so
-- building normally means a rebuild is in flight; unavailable stays until
-- a retry succeeds.
create table if not exists memory_index_state (
  project_id text primary key references projects(id) on delete cascade,
  status     text not null default 'ready',
  indexed_at timestamptz,
  error      text,
  updated_at timestamptz not null default now(),
  check (status in ('ready','building','unavailable'))
);

-- Every leased chat turn that is not a workstream run: PM, breakout and design.
-- Workstream turns stay in runs (sessions, attachments, worktrees and the
-- projections key on them); chat_turns_all reads both. The lease columns are
-- the fence: a worker write must match runtime_id, lease_id and epoch while
-- the turn is running and expires_at is in the future.
create table if not exists chat_turns (
  id               text primary key,
  surface          text not null,
  chat_id          text not null,
  -- The owning row, so deleting a conversation or review still removes its turns.
  conversation_id  text references planning_conversations(id) on delete cascade,
  review_id        text references design_reviews(id) on delete cascade,
  request_key      text,
  status           text not null default 'queued',
  adapter          text not null,
  model            text not null default '',
  profile_id       text,
  runtime_id       text,
  lease_id         text,
  token            text,
  epoch            integer not null default 0,
  expires_at       timestamptz,
  attempt          integer not null default 1,
  progress         text not null default '',
  -- Why a queued turn has not started, when the dispatcher knows; cleared when it starts.
  waiting          text,
  summary          text,
  error            text,
  -- Surface-specific fields; design keeps stage, request and notes here.
  data             jsonb not null default '{}'::jsonb,
  created_at       timestamptz not null default now(),
  started_at       timestamptz,
  finished_at      timestamptz,
  unique (surface, chat_id, request_key),
  check (surface in ('planning','breakout','canvas','design','supervisor')),
  check ((surface = 'supervisor' and conversation_id is null and review_id is null) or (surface = 'design' and review_id = chat_id) or (surface in ('planning','breakout','canvas') and conversation_id = chat_id))
);
create unique index if not exists chat_turns_one_active_idx on chat_turns (surface, chat_id) where status in ('queued','running');
create index if not exists chat_turns_queue_idx on chat_turns (status, created_at);
create index if not exists chat_turns_chat_idx on chat_turns (chat_id, created_at);
create index if not exists chat_turns_token_idx on chat_turns (token) where token is not null;

-- One row per chat.send requestKey: a retry returns the stored result instead
-- of sending twice. 'pending' while the first request is still running.
create table if not exists chat_requests (
  surface      text not null,
  chat_id      text not null,
  request_key  text not null,
  status       text not null default 'pending',
  result       jsonb,
  created_at   timestamptz not null default now(),
  primary key (surface, chat_id, request_key)
);

-- The harness/account/model a user explicitly chose for one chat
-- (chat.harness.select). Kept until they choose again, and applied to every
-- turn sent without one, so every client shows and runs the same choice.
-- No row: the surface's default routing.
create table if not exists chat_harness_choices (
  surface      text not null,
  chat_id      text not null,
  adapter      text not null,
  profile_id   text,
  model        text,
  updated_at   timestamptz not null default now(),
  primary key (surface, chat_id)
);

-- Messages a chat accepted while a turn was running, waiting to be delivered
-- (chat/pending.ts). Delivery order is steer before queue, then position.
-- A delivered row keeps the turn it became; a failed one keeps its reason.
create table if not exists chat_pending_messages (
  id            text primary key,
  surface       text not null,
  chat_id       text not null,
  request_key   text not null,
  position      bigint not null,
  text          text not null,
  attachments   jsonb not null default '[]'::jsonb,
  mode          text not null default 'queue',
  status        text not null default 'pending',
  error         text,
  adapter       text,
  model         text,
  profile_id    text,
  turn_id       text,
  created_at    timestamptz not null default now(),
  updated_at    timestamptz not null default now(),
  delivered_at  timestamptz,
  unique (surface, chat_id, request_key),
  check (mode in ('queue','steer')),
  check (status in ('pending','delivering','delivered','failed','removed'))
);
create index if not exists chat_pending_messages_chat_idx on chat_pending_messages (surface, chat_id, status, position);
`;

/**
 * Additive migrations.
 *
 * `create table if not exists` cannot evolve an existing database, and this app
 * keeps one PGlite dir per install. Every statement here must be a no-op when
 * already applied so boot stays replayable.
 */
/**
 * The tables whose rows belong to one profile directly. Everything else hangs
 * off one of these (a repository off its project, an event off its
 * workstream) and belongs to the same profile through it.
 */
export const PROFILE_OWNED_TABLES = [
  "projects",
  "project_tasks",
  "project_notes",
  "memories",
  "workstreams",
  "tasks",
  "runs",
  "worktrees",
  "harness_profiles",
  "harness_credentials",
  "broker_accounts",
  "credential_vaults",
] as const;

export const MIGRATIONS: string[] = [
  // Which application an environment belongs to, how its deployed version is
  // read (release flow) and what automatic detection found. Null for an
  // environment declared before detection existed.
  `alter table project_environments add column if not exists repository_id text references repos(id) on delete set null`,
  `alter table project_environments add column if not exists release_flow jsonb`,
  `alter table project_environments add column if not exists detection jsonb`,
  // The ticket as the run started from it (`RunTaskSnapshot`). Null for a run
  // that predates snapshots or has no linked ticket; never backfilled, since
  // the live ticket is not what that run was given.
  `alter table runs add column if not exists task_snapshot jsonb`,
  // What the run was given and could reach when it was leased (`RunContextSnapshot`).
  // Null for a run that predates capture; never backfilled from live state.
  `alter table runs add column if not exists context_snapshot jsonb`,
  // A named failure state the clients can act on (`design_missing`), beside
  // the human message in `error`. Null for every other failure.
  `alter table runs add column if not exists error_code text`,
  // Distinguish a conflict-resolution turn from ordinary work. Old rows are
  // ordinary work, which is the safe default.
  `alter table runs add column if not exists mode text not null default 'work'`,
  // Images wait with the message they were sent with.
  `alter table chat_pending_messages add column if not exists attachments jsonb not null default '[]'::jsonb`,
  `create table if not exists planning_plans (
 project_id text primary key references projects(id) on delete cascade,
 body text not null, revision integer not null default 1,
 updated_at timestamptz not null default now()
);`,
  `alter table workstreams add column if not exists pr_number integer`,
  `alter table workstreams add column if not exists pr_provider text`,
  `alter table repos add column if not exists provider text`,
  `alter table repos add column if not exists ci_provider text`,
  `alter table repos add column if not exists ci_target text`,
  `alter table runs add column if not exists profile_id text`,
  // Consumption is additive so an existing install keeps its runs; null is
  // "not measured" and is labelled in the UI rather than rendered as zero.
  `alter table runs add column if not exists input_tokens bigint`,
  `alter table runs add column if not exists output_tokens bigint`,
  `alter table runs add column if not exists cost_usd numeric(14,6)`,
  `alter table runs add column if not exists duration_ms bigint`,
  `alter table runs add column if not exists usage_source text`,
  `alter table runs add column if not exists usage_detail text`,
  `alter table runs add column if not exists usage_recorded_at timestamptz`,
  `alter table harness_profiles add column if not exists settings jsonb not null default '{}'::jsonb`,
  `alter table projects add column if not exists organization text`,
  `alter table projects add column if not exists sort_order integer not null default 0`,
  `alter table projects add column if not exists external_source text`,
  `alter table projects add column if not exists external_id text`,
  `alter table projects add column if not exists workspace_count integer not null default 0`,
  `alter table projects add column if not exists open_workspace_count integer not null default 0`,
  `alter table projects add column if not exists last_active_at timestamptz`,
  // A project is the container above repositories; these columns describe the
  // container itself rather than whichever repository used to stand in for it.
  `alter table projects add column if not exists description text not null default ''`,
  // Existing projects are ongoing, so the default preserves what users saw.
  `alter table projects add column if not exists stage text not null default 'active'`,
  `alter table projects add column if not exists configuration jsonb not null default '{}'::jsonb`,
  `alter table projects add column if not exists updated_at timestamptz not null default now()`,
  // Repositories are ordered within a project and can be added after creation.
  `alter table repos add column if not exists sort_order integer not null default 0`,
  `alter table repos add column if not exists updated_at timestamptz not null default now()`,
  `create index if not exists repos_project_idx on repos (project_id, sort_order, created_at)`,
  `alter table repos add column if not exists source_path text`,
  `alter table workstreams add column if not exists external_source text`,
  `alter table workstreams add column if not exists external_id text`,
  `create unique index if not exists projects_external_idx on projects (external_source, external_id)`,
  // Only an imported Conductor workspace is unique by external id. A GitHub
  // issue can legitimately own several workstreams (a retry or a continuation),
  // and they all point at the same issue. The old unqualified index made the
  // second one fail with a duplicate-key error instead of creating it.
  `drop index if exists workstreams_external_idx`,
  `create unique index if not exists workstreams_conductor_external_idx
     on workstreams (external_source, external_id)
     where external_source = 'conductor' and external_id is not null`,
  // "Running" absorbed the retired "in_progress" state. Normalize rows written
  // before the projection rebuild replays their import events, so no legacy row
  // is stranded outside every status filter.
  `update workstreams set status = 'running' where status = 'in_progress'`,
  `alter table leases add column if not exists tool_token text`,
  // A lease belongs to one worker process, not to a runtime id that a restart
  // preserves. The incarnation lets a reconnecting process adopt only work it
  // is still running; a new process revokes the previous one's leases.
  `alter table leases add column if not exists runtime_incarnation text`,
  // A git-transport lease can be reconstructed after an API restart: the token
  // and the ref the worker pushes to must survive the process, or its next
  // fetch/push and the completion integration would fail.
  `alter table leases add column if not exists git jsonb`,
  // Last provider reading for a linked change request. Mergeability is external
  // state, so it is cached rather than derived from the event log.
  `alter table workstreams add column if not exists pr_status jsonb`,
  // The harness/model of a session adopted from an external tool (Conductor).
  // A workstream has no run yet in that case, so the session cannot live on the
  // run row; it is read for display and for the next turn's routing.
  `alter table workstreams add column if not exists imported_session jsonb`,
  // The source tool's checkout for an imported workstream. Its working tree
  // holds changes that were never committed, so the diff view must read it
  // directly rather than pretending an empty mirror branch is the whole story.
  `alter table workstreams add column if not exists external_path text`,
  // False while a new workstream's mirror, base and branch are still being
  // prepared; its runs are not leased until then.
  `alter table workstreams add column if not exists repo_ready boolean not null default true`,
  // Where the branch lives: 'forge' (the worker pushes it there; the control
  // plane keeps only head_sha) or 'mirror'. Null until a runtime first claims it.
  `alter table workstreams add column if not exists workspace_mode text`,
  `alter table workstreams add column if not exists head_sha text`,
  // The base commit the branch was created from. A merge moves the base onto
  // the branch, after which the fork point cannot be recovered from the refs;
  // the Changes panel needs it to keep showing the work that was merged.
  `alter table workstreams add column if not exists branch_base_sha text`,
  // The runtime whose checkout alone holds commits of this workstream that
  // did not reach the remote, and their head. Its runs go only to that runtime.
  `alter table workstreams add column if not exists unpushed_runtime_id text`,
  `alter table workstreams add column if not exists unpushed_sha text`,
  // Set when the forge refused those commits in a way pushing again would repeat.
  `alter table workstreams add column if not exists unpushed_refused text`,
  // The seq of the last event the projection folded in.
  `alter table workstreams add column if not exists version bigint not null default 0`,
  // A commit a run made that may not have left its computer; head_sha is what is known to have.
  `alter table run_checkpoints add column if not exists local_head_sha text`,
  // The branch's CI as last observed (`ci.observed`).
  `alter table workstreams add column if not exists ci_status jsonb`,
  // A workstream can execute one planning task. The FK is nullable because
  // imported/standalone workstreams were never planned on the board.
  `alter table workstreams add column if not exists project_task_id text references project_tasks(id) on delete set null`,
  `create index if not exists workstreams_project_task_idx on workstreams (project_task_id)`,
  // The external identity is only unique while it exists; local tasks keep a
  // null source/id pair and must not collide with each other.
  `create unique index if not exists project_tasks_external_idx on project_tasks (external_source, external_id) where external_id is not null`,
  // Two-way tracker sync needs the provider's ticket key, workflow state,
  // assignee and the last agreed snapshot. All are additive so databases
  // created by the local-only board keep working.
  `alter table project_tasks add column if not exists external_identifier text`,
  `alter table project_tasks add column if not exists external_number integer`,
  `alter table project_tasks add column if not exists external_state_id text`,
  `alter table project_tasks add column if not exists external_state_name text`,
  `alter table project_tasks add column if not exists external_state_type text`,
  `alter table project_tasks add column if not exists external_updated_at timestamptz`,
  `alter table project_tasks add column if not exists assignee_id text`,
  `alter table project_tasks add column if not exists assignee_name text`,
  `alter table project_tasks add column if not exists assignee_email text`,
  // A ticket may pin its worker harness/account/model; null means the project
  // worker default. Runs keep their own copy, so changing this never rewrites
  // a run that already started.
  `alter table project_tasks add column if not exists worker_adapter text`,
  `alter table project_tasks add column if not exists worker_model text`,
  `alter table project_tasks add column if not exists worker_profile_id text`,
  // The project application (configuration.applications id) a ticket's work
  // belongs to; null means the project's only application.
  `alter table project_tasks add column if not exists application_id text`,
  `alter table project_tasks add column if not exists sync_state jsonb not null default '{}'::jsonb`,
  `alter table project_tasks add column if not exists last_synced_at timestamptz`,
  // Ignoring is display state, so it lives outside status and the sync
  // snapshot. A sync that pulls the same issue leaves this column alone.
  `alter table project_tasks add column if not exists ignored_at timestamptz`,
  `create index if not exists project_tasks_assignee_idx on project_tasks (assignee_id)`,
  // Integrations are project-scoped. They were introduced after the first
  // planning board, so an install that already has data needs the table too.
  `create table if not exists project_integrations (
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
   )`,
  `create index if not exists project_integrations_project_idx on project_integrations (project_id, provider)`,
  `create unique index if not exists project_integrations_project_provider_name_idx
     on project_integrations (project_id, provider, name)`,
  // One live worker-start proposal per ticket. The column is denormalized from
  // the action JSON so reconciliation and apply checks can use an index; rows
  // stay behind when superseded so the decision history is not erased.
  `alter table planning_actions add column if not exists project_task_id text`,
  `update planning_actions set project_task_id = action->>'taskId'
     where project_task_id is null and action ? 'taskId'`,
  `create index if not exists planning_actions_task_idx on planning_actions (project_task_id, status)`,
  // The ticket a request was raised for before its work starts (discovery's missing credentials).
  `alter table configuration_requests add column if not exists project_task_id text`,
  // Normalize duplicates that predate the supersession rule. A later read
  // reconciliation repeats this for rows inserted by an older build.
  `update planning_actions a set status = 'superseded',
     result = coalesce(a.result, '{}'::jsonb) || jsonb_build_object(
       'ok', false,
       'error', 'Replaced by a newer worker-start proposal for this ticket.')
     where a.status = 'pending' and a.action->>'kind' = 'delegate' and exists (
       select 1 from planning_actions b
        where b.status = 'pending' and b.action->>'kind' = 'delegate'
          and b.action->>'taskId' = a.action->>'taskId'
          and (b.created_at > a.created_at or (b.created_at = a.created_at and b.id > a.id))
     )`,
  // A proposal for a ticket that already has live work can never start another
  // worker, so it is resolved rather than shown as an actionable duplicate.
  `update planning_actions a set status = 'superseded',
     result = coalesce(a.result, '{}'::jsonb) || jsonb_build_object(
       'ok', false,
       'error', 'This ticket already has an active worker, so this proposal can no longer start one.')
     where a.status = 'pending' and a.action->>'kind' = 'delegate' and exists (
       select 1 from workstreams w
        where w.project_task_id = a.action->>'taskId' and w.archived = false
          and w.status in ('queued','running','in_progress','needs_action','ready_for_review','ready_to_merge')
     )`,
  // Design review v1 introduced its tables after the first planning board.
  // These statements are no-ops when the schema already created them.
  `create table if not exists design_reviews (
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
   )`,
  `create index if not exists design_reviews_project_idx on design_reviews (project_id, updated_at desc)`,
  `create index if not exists design_reviews_task_idx on design_reviews (project_task_id, updated_at desc)`,
  `create table if not exists design_versions (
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
   )`,
  `create index if not exists design_versions_review_idx on design_versions (review_id, stage, version)`,
  `create table if not exists design_gate_decisions (
     id           text primary key,
     review_id    text not null references design_reviews(id) on delete cascade,
     gate         text not null,
     version_id   text not null references design_versions(id) on delete cascade,
     decision     text not null,
     direction_id text,
     note         text not null default '',
     actor_id     text not null default 'local-user',
     created_at   timestamptz not null default now()
   )`,
  `create index if not exists design_gate_review_idx on design_gate_decisions (review_id, gate, created_at)`,
  `create unique index if not exists design_gate_approved_idx
     on design_gate_decisions (review_id, gate) where decision = 'approved'`,
  // Design work became feature-scoped: a real design ticket is linked to the
  // feature/implementation ticket it serves, and the review is owned by that
  // design ticket. Everything is additive so a v1 project-level review can be
  // backfilled into a design ticket at boot (see design-tickets.ts).
  // Attachment bytes moved out of the database; these describe where they went.
  `alter table attachments add column if not exists storage text not null default 'db'`,
  `alter table attachments add column if not exists sha256 text`,
  `alter table attachments alter column data drop not null`,
  `create index if not exists attachments_sha_idx on attachments (sha256)`,
  `alter table project_tasks add column if not exists kind text not null default 'feature'`,
  `alter table project_tasks add column if not exists needs_design boolean not null default false`,
  `alter table project_tasks add column if not exists design_skipped_at timestamptz`,
  `alter table project_tasks add column if not exists design_skipped_by text`,
  `alter table project_tasks add column if not exists design_skip_reason text`,
  `alter table project_tasks add column if not exists discovery jsonb`,
  `alter table project_tasks add column if not exists investigation jsonb`,
  `alter table project_tasks add column if not exists design_for_task_id text references project_tasks(id) on delete set null`,
  `alter table project_tasks add column if not exists design_intent text`,
  `alter table project_tasks add column if not exists design_mode text`,
  `alter table project_tasks add column if not exists design_pack_id text`,
  `alter table project_tasks add column if not exists design_spec_version_id text`,
  `alter table project_tasks add column if not exists design_spec_review_id text`,
  `alter table design_reviews add column if not exists design_for_task_id text references project_tasks(id) on delete set null`,
  `alter table design_reviews add column if not exists intent text not null default 'new_feature'`,
  `alter table design_reviews add column if not exists context jsonb not null default '{}'::jsonb`,
  `alter table design_reviews add column if not exists grounding jsonb not null default '{}'::jsonb`,
  `alter table design_reviews add column if not exists design_count integer not null default 4`,
  `create table if not exists design_direction_decisions (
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
   )`,
  `create index if not exists design_direction_review_idx
     on design_direction_decisions (review_id, version_id, created_at)`,
  `create index if not exists design_reviews_feature_idx on design_reviews (design_for_task_id, updated_at desc)`,
  `create index if not exists project_tasks_kind_idx on project_tasks (project_id, kind, status)`,
  // Exactly one design ticket may serve a feature. The partial predicate keeps
  // ordinary feature tickets (null link) out of the constraint.
  `create unique index if not exists project_tasks_one_design_per_feature_idx
     on project_tasks (design_for_task_id) where kind = 'design' and design_for_task_id is not null`,
  // Rough notes were introduced after the first planning board. The table and
  // its indexes are additive; no existing task/project column changes.
  `create table if not exists project_notes (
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
   )`,
  `create index if not exists project_notes_project_updated_idx
     on project_notes (project_id, updated_at desc)`,
  `create index if not exists project_notes_project_status_idx
     on project_notes (project_id, status, updated_at desc)`,
  `create unique index if not exists project_notes_promoted_task_idx
     on project_notes (promoted_task_id) where promoted_task_id is not null`,
  // A note may produce several tickets, so the single promoted_task_id pointer
  // is joined by a link table. It is also the backlink collection on the
  // archived note. proposal_id makes a raced approval idempotent.
  `create table if not exists project_note_tickets (
     id          text primary key,
     project_id  text not null references projects(id) on delete cascade,
     note_id     text not null references project_notes(id) on delete cascade,
     task_id     text not null references project_tasks(id) on delete cascade,
     proposal_id text,
     created_at  timestamptz not null default now(),
     unique (note_id, task_id),
     unique (task_id)
   )`,
  `create index if not exists project_note_tickets_note_idx
     on project_note_tickets (note_id, created_at)`,
  `create unique index if not exists project_note_tickets_proposal_idx
     on project_note_tickets (proposal_id) where proposal_id is not null`,
  `insert into project_note_tickets(id, project_id, note_id, task_id, proposal_id)
     select 'pnt_' || md5(id || ':' || promoted_task_id), project_id, id, promoted_task_id, null
       from project_notes
      where promoted_task_id is not null
     on conflict do nothing`,
  // Promotion archives the source note. Convert legacy `promoted` rows so one
  // lifecycle rule covers every promoted note, and keep the backlink intact.
  `update project_notes
      set status = 'archived',
          archived_at = coalesce(archived_at, promoted_at, now()),
          archived_from = null
    where status = 'promoted'`,
  `alter table project_notes add column if not exists dismissed_at timestamptz`,
  `alter table project_notes add column if not exists dismissed_reason text`,
  `alter table project_notes add column if not exists dismissed_from text`,
  `alter table project_notes drop constraint if exists project_notes_status_check`,
  `alter table project_notes add constraint project_notes_status_check
     check (status in ('raw','shaping','promoted','archived','dismissed'))`,
  `alter table project_notes drop constraint if exists project_notes_dismissed_from_check`,
  `alter table project_notes add constraint project_notes_dismissed_from_check
     check (dismissed_from is null or dismissed_from in ('raw','shaping'))`,
  // Refinement session scope and per-note state. Proposals stay in
  // planning_actions; these rows only answer "what was in this session and
  // what happened to each note" after a reload.
  `create table if not exists note_refinement_sessions (
     id text primary key,
     project_id text not null references projects(id) on delete cascade,
     conversation_id text not null references planning_conversations(id) on delete cascade,
     status text not null default 'open',
     created_at timestamptz not null default now(),
     updated_at timestamptz not null default now(),
     check (status in ('open','completed'))
   )`,
  `create index if not exists note_refinement_sessions_conversation_idx
     on note_refinement_sessions (conversation_id, created_at desc)`,
  `create table if not exists note_refinement_items (
     id text primary key,
     session_id text not null references note_refinement_sessions(id) on delete cascade,
     note_id text not null references project_notes(id) on delete cascade,
     state text not null default 'proposed',
     reason text not null default '',
     created_at timestamptz not null default now(),
     updated_at timestamptz not null default now(),
     unique (session_id, note_id),
     check (state in ('proposed','dismissed','promoted'))
   )`,
  `create index if not exists note_refinement_items_note_idx
     on note_refinement_items (note_id)`,
  `create table if not exists note_refinement_revisions (
     id text primary key,
     session_id text not null references note_refinement_sessions(id) on delete cascade,
     action_id text not null,
     kind text not null,
     reason text not null default '',
     fields jsonb not null default '[]'::jsonb,
     related_action_ids jsonb not null default '[]'::jsonb,
     created_at timestamptz not null default now(),
     check (kind in ('revised','split','merged','dropped'))
   )`,
  `create index if not exists note_refinement_revisions_session_idx
     on note_refinement_revisions (session_id, created_at)`,

  // Global capture extends the existing note model additively. The note content
  // still lands in project_notes; only routing/provenance columns are added.
  `alter table project_notes add column if not exists capture_id text`,
  `alter table project_notes add column if not exists captured_via text`,
  `alter table project_notes add column if not exists route_basis text`,
  `alter table project_notes add column if not exists route_confidence numeric`,
  `alter table project_notes add column if not exists route_shorthand text`,
  `create unique index if not exists project_notes_capture_idx
     on project_notes (capture_id) where capture_id is not null`,
  // PM chat note creation is idempotent per (conversation, request, item), so
  // a retried batch returns the notes it already filed instead of duplicating
  // them. The index is partial because ordinary notes have no origin key.
  `alter table project_notes add column if not exists origin_key text`,
  `create unique index if not exists project_notes_origin_key_idx
     on project_notes (origin_key) where origin_key is not null`,
  `create table if not exists note_captures (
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
   )`,
  `create index if not exists note_captures_status_idx
     on note_captures (status, created_at desc)`,
  `create index if not exists note_captures_project_note_idx
     on note_captures (project_note_id)`,
  `create table if not exists project_note_transfers (
     id                text primary key,
     note_id           text not null references project_notes(id) on delete cascade,
     from_project_id   text not null,
     to_project_id     text not null,
     moved_by          text not null default 'local-user',
     moved_at          timestamptz not null default now(),
     note_revision     integer not null default 1
   )`,
  `create index if not exists project_note_transfers_note_idx
     on project_note_transfers (note_id, moved_at asc)`,

  // External MCP access is a small settings extension over the existing
  // single-user boundary, not a new admin/role model. These tables are also
  // declared in SCHEMA; the migrations make them explicit for older installs.
  `alter table planning_conversations add column if not exists kind text not null default 'pm'`,
  `create unique index if not exists planning_conversations_external_idx
     on planning_conversations(project_id) where kind = 'mcp'`,
  // One canvas agent per project, and one design sub-agent per design ticket.
  `alter table planning_conversations add column if not exists design_task_id text references project_tasks(id) on delete cascade`,
  `drop index if exists planning_conversations_canvas_idx`,
  `create unique index if not exists planning_conversations_project_canvas_idx
     on planning_conversations(project_id) where kind = 'canvas' and design_task_id is null`,
  `create unique index if not exists planning_conversations_ticket_canvas_idx
     on planning_conversations(design_task_id) where kind = 'canvas' and design_task_id is not null`,
  `alter table planning_actions add column if not exists actor_kind text`,
  `alter table planning_actions add column if not exists actor_id text`,
  `alter table planning_actions add column if not exists actor_name text`,
  `create table if not exists mcp_clients (
     id            text primary key,
     name          text not null,
     token_hash    text not null unique,
     token_prefix  text not null,
     created_by    text not null default 'local-user',
     last_used_at  timestamptz,
     revoked_at    timestamptz,
     revoked_by    text,
     created_at    timestamptz not null default now()
   )`,
  `create table if not exists mcp_grants (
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
   )`,
  `create index if not exists mcp_grants_project_idx on mcp_grants (project_id, client_id)`,
  `create table if not exists mcp_calls (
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
   )`,
  `create index if not exists mcp_calls_client_idx on mcp_calls (client_id, created_at desc)`,
  `create index if not exists mcp_calls_project_idx on mcp_calls (project_id, created_at desc)`,

  // Breakouts reuse planning conversations and the existing note/action
  // stores; only the link row is new. This is additive for existing installs.
  `create table if not exists planning_breakouts (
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
   )`,
  `create index if not exists planning_breakouts_project_idx on planning_breakouts (project_id, updated_at desc)`,
  `create index if not exists planning_breakouts_parent_idx on planning_breakouts (parent_conversation_id, updated_at desc)`,

  // Routing policies arrived after the first planning board. The table is
  // additive; project selection is stored in projects.configuration.routing,
  // so no existing column changes.
  `create table if not exists routing_policies (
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
   )`,
  `create index if not exists routing_policies_project_idx
     on routing_policies (project_id, position, created_at)`,

  // Shared tool management arrived after the first planning board. The tables
  // are additive and the default catalog is seeded by `seedToolCatalog`, so an
  // existing install keeps the tool set it had before this feature.
  `create table if not exists tool_definitions (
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
   )`,
  `create table if not exists tool_versions (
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
   )`,
  `create index if not exists tool_versions_tool_idx on tool_versions (tool_id, version desc)`,
  `create table if not exists tool_grants (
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
   )`,
  `create index if not exists tool_grants_scope_idx on tool_grants (scope_kind, scope_id, revoked_at)`,
  `create table if not exists tool_leases (
     lease_id    text not null,
     tool_key    text not null,
     tool_id     text not null,
     version     integer not null,
     scope_kind  text not null,
     scope_id    text not null,
     definition  jsonb not null default '{}'::jsonb,
     created_at  timestamptz not null default now(),
     primary key (lease_id, tool_key)
   )`,
  `create index if not exists tool_leases_lease_idx on tool_leases (lease_id)`,

  // Configuration requests arrived with the conversational credential widget.
  // Metadata only: values go to the existing credential store.
  `create table if not exists configuration_requests (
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
   )`,
  `create index if not exists configuration_requests_project_idx
     on configuration_requests (project_id, created_at desc)`,

  // The single chat store. Nullable columns without a default are a catalog
  // change only; the row backfill runs in migrateChatStore.
  `alter table events add column if not exists chat_surface text`,
  `alter table events add column if not exists chat_id text`,
  `alter table events add column if not exists turn_id text`,

  // Durable project memory. Additive: fresh databases get the same tables from
  // SCHEMA; existing installs get them here. No existing row is rewritten.
  `create table if not exists memories (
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
   )`,
  `create table if not exists memory_versions (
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
   )`,
  `create table if not exists memory_shares (
     id text primary key,
     memory_id text not null references memories(id) on delete cascade,
     from_project_id text not null references projects(id) on delete cascade,
     to_project_id text not null references projects(id) on delete cascade,
     shared_by text not null default 'local-user',
     created_at timestamptz not null default now(),
     unique (memory_id, to_project_id),
     check (from_project_id <> to_project_id)
   )`,
  `create table if not exists memory_candidates (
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
   )`,
  `create table if not exists memory_assessments (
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
   )`,
  `create table if not exists memory_injections (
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
   )`,
  `create table if not exists memory_index_state (
     project_id text primary key references projects(id) on delete cascade,
     status text not null default 'ready',
     indexed_at timestamptz,
     error text,
     updated_at timestamptz not null default now(),
     check (status in ('ready','building','unavailable'))
   )`,
  // Supervisor answers share the unified turn store but belong to the
  // authenticated operator's portfolio, rather than an invented project.
  `alter table chat_turns drop constraint if exists chat_turns_surface_check`,
  `alter table chat_turns drop constraint if exists chat_turns_check`,
  // The design canvas's agent is a planning-store conversation of its own surface.
  `alter table chat_turns add constraint chat_turns_surface_check check (surface in ('planning','breakout','canvas','design','supervisor'))`,
  `alter table chat_turns add constraint chat_turns_check check (
     (surface='supervisor' and conversation_id is null and review_id is null) or
     (surface='design' and review_id=chat_id) or
     (surface in ('planning','breakout','canvas') and conversation_id=chat_id))`,
  // Every turn of every chat, for readers that do not care which surface
  // stored it. Workstream turns are runs; their lease is fenced in memory.
  `alter table chat_turns add column if not exists waiting text`,
  `alter table runs add column if not exists waiting text`,
  // `waiting` is last: replacing a view may only add columns at its end.
  `create or replace view chat_turns_all as
     select id, surface, chat_id, request_key, status, adapter, model, profile_id, runtime_id,
            epoch, expires_at, attempt, progress, summary, error, created_at, started_at, finished_at, waiting
       from chat_turns
     union all
     select id, 'workstream', workstream_id, null, status, adapter, coalesce(model, ''), profile_id, runtime_id,
            0, null, attempt, '', summary, error, created_at, started_at, finished_at, waiting
       from runs`,
  // Per-device runtime identity. `legacy_unclaimed` is added with a true
  // default, which backfills every existing row, then the default is reset so
  // newly enrolled runtimes start pending. The approval backfill keeps an
  // already-connected runtime working across the upgrade until its worker
  // presents a key for the one-time grandfathering.
  `alter table runtimes add column if not exists public_key text`,
  `alter table runtimes add column if not exists fingerprint text`,
  `alter table runtimes add column if not exists approval_state text not null default 'pending'`,
  `alter table runtimes add column if not exists approved_by text`,
  `alter table runtimes add column if not exists approved_at timestamptz`,
  `alter table runtimes add column if not exists rejected_at timestamptz`,
  `alter table runtimes add column if not exists removed_at timestamptz`,
  `alter table runtimes add column if not exists key_changed_at timestamptz`,
  `alter table runtimes add column if not exists legacy_unclaimed boolean not null default true`,
  `alter table runtimes add column if not exists max_concurrent integer`,
  `alter table runtimes alter column legacy_unclaimed set default false`,
  `update runtimes set approval_state = 'approved' where legacy_unclaimed = true and approval_state = 'pending'`,
  // Settings shows when a stored credential was last carried by a lease.
  `alter table harness_credentials add column if not exists last_used_at timestamptz`,
  // Set when a harness refuses the account's credential, so a turn that may choose its account passes it over.
  `alter table harness_profiles add column if not exists credential_rejected_at timestamptz`,
  // Billing is recorded on the run before the harness spends, and a
  // subscription run names the broker account it draws on.
  `alter table runs add column if not exists billing_mode text`,
  `alter table runs add column if not exists billing_label text`,
  `alter table runs add column if not exists billing_source text`,
  `alter table runs add column if not exists broker_account_id text`,
  // A run that stopped on a usage limit waits for its reset: when it continues by
  // itself (null: only by a manual resume), and how many automatic continues its
  // chain has used. The chain is capped, so a limit that never clears stops.
  `alter table runs add column if not exists paused_until timestamptz`,
  `alter table runs add column if not exists continues integer not null default 0`,
  // The agent found its checkout is the wrong repository of the project and
  // asked to move (`autopilot repo switch`): the repository it chose and why.
  // Applied when the run ends, so the wrong checkout is never pushed.
  `alter table runs add column if not exists repo_switch jsonb`,
  // A mint capability is bound to the lease that carried it; the token is a
  // random secret, never the refresh token or an access token.
  `alter table leases add column if not exists broker_token text`,
  `alter table leases add column if not exists broker_account_id text`,
  `alter table leases add column if not exists broker_generation integer`,
  `create index if not exists leases_broker_token_idx on leases (broker_token) where broker_token is not null`,
  `create index if not exists broker_accounts_status_idx on broker_accounts (status, harness_id)`,
  // An account is a profile: a subscription lineage belongs to the profile it was added as.
  `alter table broker_accounts add column if not exists profile_id text`,
  // A harness declares its broker method in its module; the table no longer lists them.
  `alter table broker_accounts drop constraint if exists broker_accounts_harness_id_check`,
  // Design, planning and breakout turns draw on subscription accounts too; the
  // mint capability is bound to the turn the way a run's is bound to its lease.
  `alter table chat_turns add column if not exists broker_token text`,
  `alter table chat_turns add column if not exists broker_account_id text`,
  `alter table chat_turns add column if not exists broker_generation integer`,
  `create index if not exists chat_turns_broker_token_idx on chat_turns (broker_token) where broker_token is not null`,
  // Settings groups the app's key and a worker's key on one machine into one computer.
  `alter table runtimes add column if not exists machine_id text`,
  `alter table client_devices add column if not exists machine_id text`,
  // The workspace configuration every client opens with: the installed plugins
  // and the layout of their contributions. One layout row ('default') today.
  `create table if not exists plugins (
     id            text primary key,
     manifest      jsonb not null,
     enabled       boolean not null default true,
     builtin       boolean not null default false,
     installed_at  timestamptz not null default now(),
     updated_at    timestamptz not null default now()
   )`,
  // A plugin's own data, reachable only through the host's storage calls.
  `create table if not exists plugin_storage (
     plugin_id   text not null,
     collection  text not null,
     key         text not null,
     value       jsonb not null,
     updated_at  timestamptz not null default now(),
     primary key (plugin_id, collection, key)
   )`,
  `create table if not exists workspace_layouts (
     id          text primary key,
     layout      jsonb,
     revision    integer not null default 0,
     updated_at  timestamptz not null default now()
   )`,
  // What the plugins in effect provide, as the plugin runtime last put it in
  // effect (one row, id 'current'). The runtime keeps its own copy in memory;
  // this one is for the Rust server (apps/server), which runs no plugins yet.
  `create table if not exists plugin_runtime (
     id          text primary key,
     provides    jsonb not null,
     updated_at  timestamptz not null default now()
   )`,
  // What the tracker in effect computes for a connection's view
  // (PublishedIntegration), kept current by the plugin runtime for the Rust server.
  `alter table project_integrations add column if not exists published jsonb`,
  // A design run asks for tool approvals like an engineering run; its
  // approval belongs to the design review instead of a workstream.
  `alter table approvals alter column workstream_id drop not null`,
  `alter table approvals add column if not exists review_id text references design_reviews(id) on delete cascade`,
  // A plugin node queues its own agent turn, outside the workstream run tables.
  `create table if not exists node_turns (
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
   )`,
  `create index if not exists node_turns_queue_idx on node_turns (status, created_at)`,
  // A harness session belongs to a workstream, whether an engineering run or a
  // node turn recorded it. run_id stays for the runs that already have one.
  `alter table sessions add column if not exists node_turn_id text`,
  `alter table sessions add column if not exists workstream_id text`,
  `alter table sessions alter column run_id drop not null`,
  `create table if not exists project_initiatives (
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
);`,
  `create table if not exists project_initiative_events (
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
);`,
  // A node turn can name the ticket it judges (Discovery runs before any workstream).
  `alter table node_turns add column if not exists project_task_id text references project_tasks(id) on delete set null`,
  // A node turn (Review, Discovery) draws on subscription accounts too; its mint capability is bound to the turn.
  `alter table node_turns add column if not exists broker_token text`,
  `alter table node_turns add column if not exists broker_account_id text`,
  `alter table node_turns add column if not exists broker_generation integer`,
  `create index if not exists node_turns_broker_token_idx on node_turns (broker_token) where broker_token is not null`,
  // A project's own MCP servers (project-mcps.ts): what each one is, the
  // credentials it reads by variable name (values live in the project
  // credential store), the agents granted it, and what the last run that
  // loaded it reported. Never a credential value.
  `create table if not exists project_mcp_servers (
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
);`,
  // An MCP server that signs in with OAuth (mcp-oauth.ts): how it proves who
  // is calling, the client id for a server without dynamic registration, and
  // the sign-in's state. Tokens live in the project credential store.
  `alter table project_mcp_servers add column if not exists auth text not null default 'credentials'`,
  `alter table project_mcp_servers add column if not exists oauth_client_id text`,
  `alter table project_mcp_servers add column if not exists oauth_connected boolean not null default false`,
  `alter table project_mcp_servers add column if not exists oauth_error text`,
  `alter table project_mcp_servers add column if not exists oauth_expires_at timestamptz`,
  // A browser sign-in in progress: the single-use state the callback names,
  // the PKCE verifier and what the token request needs. Removed when used or expired.
  `create table if not exists project_mcp_oauth_flows (
 state text primary key,
 project_id text not null references projects(id) on delete cascade,
 mcp_id text not null references project_mcp_servers(id) on delete cascade,
 verifier text not null,
 redirect_uri text not null,
 client jsonb not null,
 created_at timestamptz not null default now(),
 expires_at timestamptz not null
);`,
  // When each workstream's change request and CI were last read (repository-freshness.ts).
  `create table if not exists repository_readings (
 workstream_id text not null references workstreams(id) on delete cascade,
 kind text not null,
 attempted_at timestamptz not null,
 checked_at timestamptz,
 error text,
 primary key (workstream_id, kind)
);`,
  // Profiles (packages/contracts/src/profiles.ts). The default profile is the
  // single-user setup every install had before profiles; it exists before any
  // owner column so the column's default can backfill existing rows to it.
  `insert into profiles (id, name) values ('${DEFAULT_PROFILE_ID}', '${DEFAULT_PROFILE_NAME}') on conflict (id) do nothing`,
  // Every profile-owned row names its profile. Rows that predate profiles, and
  // writers that do not name one yet, belong to the default profile.
  ...PROFILE_OWNED_TABLES.map(
    (table) =>
      `alter table ${table} add column if not exists owner_profile_id text not null default '${DEFAULT_PROFILE_ID}' references profiles(id)`,
  ),
];

/**
 * Split the bootstrap SQL into tables and indexes.
 *
 * `create table if not exists` does not alter an existing table, so a column
 * added to a definition only reaches existing installs through a migration.
 * An index that mentions such a column must therefore be built *after* the
 * migrations — otherwise boot dies with `column "…" does not exist` the moment
 * anyone upgrades (this happened twice: repos.sort_order, then
 * planning_conversations.kind).
 *
 * Indexes are hoisted out of the schema text mechanically so the ordering can
 * never depend on remembering where to put one.
 */
export function splitSchema(sql: string): { tables: string; indexes: string } {
  const indexes: string[] = [];
  const tables = sql.replace(/(^|\n)(create\s+(?:unique\s+)?index[\s\S]*?;)/gi, (_match, lead: string, statement: string) => {
    indexes.push(statement);
    return lead;
  });
  return { tables, indexes: indexes.join("\n") };
}
