-- Stable user identity, separate from harness account profiles.
create table if not exists profiles (
  id text primary key,
  name text not null,
  status text not null default 'active' check (status in ('active', 'disabled')),
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now()
);

-- The database both processes share, applied at every boot before anything
-- reads it (`autopilot_contracts::database`).
--
-- The execution split (task / run / session) is the load-bearing decision:
--  - Task   = desired outcome, stable across attempts
--  - Run    = one execution attempt, immutable start, terminal state
--  - Session= harness-native conversation state (may not exist if not resumable)
--
-- `project_tasks` adds the planning level above that: a board item that records
-- intent before a branch exists and can own several execution workstreams. It
-- is control-plane state like projects, not part of a workstream's event log.
--
-- `events` is append-only and is the only source of truth for workstream state.
-- Every projection below can be rebuilt by replaying it.
--
-- Indexes are hoisted out and built after `migrations.sql` (`splitSchema`), so
-- an index may name a column only a migration adds.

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
-- What a repository's files say about it: its folders, and the files that name
-- a toolchain. Read from the forge or the mirror when work starts.
create table if not exists repository_layouts (
  repo_id  text primary key references repos(id) on delete cascade,
  layout   jsonb not null,
  read_at  timestamptz not null default now()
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
  -- What its runs need from their computer, as stated on the ticket. Null when
  -- nothing was stated; an empty list says a person removed every guess.
  needs             jsonb,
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
  -- The release agent's workstream, and what it reported: the tracked status
  -- before and after, each check and each runbook step.
  workstream_id  text,
  steps          jsonb not null default '[]'::jsonb,
  failed_step    text,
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
  -- 'work' ends in a change request; 'investigation' only reads and reports
  -- its findings to the PM that started it (no branch, checkout or change request).
  kind         text not null default 'work',
  -- When set, this workstream's runs go only to that computer (an investigation
  -- that needs a tool or login only that computer has).
  required_runtime_id text,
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
  -- 'work' for normal turns, 'conflict_fix' for a run asked to merge the
  -- latest base (the worker uses it to grant the narrow git exception), and
  -- 'question' for a question answered from the conversation with no checkout.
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
  -- What it needs from the computer it runs on, beyond what Autopilot adds
  -- itself: [{need, strength: must|guess, origin, because}].
  needs          jsonb not null default '[]'::jsonb,
  -- The folders it changed, for guessing what later work there needs.
  touched        jsonb,
  -- The plan it declared, from its last run.steps event.
  steps          jsonb,
  created_at     timestamptz not null default now()
);
create index if not exists runs_start_owed_idx on runs (id) where start_owed;

-- A step that follows a run's ending, kept until it is done.
create table if not exists owed_steps (
  run_id         text not null references runs(id) on delete cascade,
  step           text not null check (step in ('open_change','continue_discovery')),
  workstream_id  text not null references workstreams(id) on delete cascade,
  detail         jsonb not null default '{}'::jsonb,
  attempts       integer not null default 0,
  next_at        timestamptz not null default now(),
  error          text,
  primary key (run_id, step)
);
create index if not exists owed_steps_workstream_idx on owed_steps (workstream_id);

-- A `user.message` event that no run has been given yet.
create table if not exists owed_messages (
  event_seq      bigint primary key,
  workstream_id  text not null references workstreams(id) on delete cascade,
  -- Set by a stop and by closing the work, until someone writes again.
  held           boolean not null default false,
  created_at     timestamptz not null default now()
);
create index if not exists owed_messages_workstream_idx on owed_messages (workstream_id);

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
  -- The turn's own workstream: the workflow step (discovery, review, debt)
  -- it is, listed beside the engineering work. workstream_id stays the work
  -- it judges.
  step_workstream_id text references workstreams(id) on delete set null,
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
  -- The turn's bearer token for the tool-approval endpoint, and the tool calls
  -- it was refused: a turn nobody can answer an approval for is told no.
  tool_token       text,
  access_denied    jsonb not null default '[]'::jsonb,
  -- The plan it declared, from its last run.steps event.
  steps            jsonb,
  -- A turn's own branch, the commit its checkout started from and the head it
  -- pushed: a review merges only the commit it was given.
  branch           text,
  base_sha         text,
  head_sha         text,
  created_at       timestamptz not null default now(),
  started_at       timestamptz,
  finished_at      timestamptz,
  check (status in ('queued','leased','running','completed','failed','cancelled'))
);
create index if not exists node_turns_queue_idx on node_turns (status, created_at);

-- Workstreams form a chain shaped like the workflow they follow: each row is
-- one hand-off of control. 'next' goes forward (discovery -> engineering ->
-- review), 'continue' carries a step on in a new workstream, 'return' hands
-- control back to an earlier step.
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
);
create index if not exists workstream_links_to_idx on workstream_links (to_workstream_id);

-- A user action (a merge, a close, a ticket moved, a design approved), recorded
-- where it happens and delivered once to workstream types and plugins.
create table if not exists signals (
  seq            bigserial primary key,
  kind           text not null,
  project_id     text references projects(id) on delete cascade,
  workstream_id  text references workstreams(id) on delete cascade,
  task_id        text,
  payload        jsonb not null default '{}'::jsonb,
  actor_id       text not null default 'system',
  created_at     timestamptz not null default now(),
  -- Set once every receiver handled it, or it was given up.
  delivered_at   timestamptz,
  failed_at      timestamptz,
  attempts       integer not null default 0,
  next_at        timestamptz not null default now(),
  error          text
);
create index if not exists signals_pending_idx on signals (seq) where delivered_at is null;

-- Which receivers have handled a signal that is not delivered to all yet.
create table if not exists signal_deliveries (
  signal_seq    bigint not null references signals(seq) on delete cascade,
  receiver      text not null,
  delivered_at  timestamptz not null default now(),
  primary key (signal_seq, receiver)
);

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
-- What waited on the user in a workstream and does so no longer: the projector
-- deletes the attention item and keeps this. resolved_by is the actor of the
-- event that ended it.
create table if not exists resolved_attention_items (
  id             text primary key,
  workstream_id  text not null references workstreams(id) on delete cascade,
  run_id         text,
  dedupe_key     text not null,
  kind           text not null,
  title          text not null,
  decision       text not null,
  created_at     timestamptz not null,
  resolved_by    text not null,
  resolved_at    timestamptz not null default now()
);
create index if not exists resolved_attention_idx on resolved_attention_items (resolved_at desc);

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
create index if not exists approvals_pending_idx on approvals (requested_at) where status = 'pending';
create index if not exists approvals_resolved_idx on approvals (resolved_at desc) where resolved_at is not null;

-- Agent tool calls the user chose to "always allow" for a project
-- (bash:<words> or tool:<Name>, see contracts/tool-approval.ts).
create table if not exists tool_approval_rules (
  project_id  text not null,
  rule        text not null,
  created_at  timestamptz not null default now(),
  created_by  text,
  primary key (project_id, rule)
);

-- A machine that offers devices. Each worker's machine is one, and offers
-- itself as a device: its runtimes row.
create table if not exists hosts (
  id          text primary key,
  name        text not null,
  machine_id  text,
  -- What it can make devices with, as last checked: [{driver, ready, problem}].
  drivers     jsonb not null default '[]'::jsonb,
  -- The emulators and simulators it can make: [{platform, name, facts}].
  makes       jsonb not null default '[]'::jsonb,
  last_seen   timestamptz,
  created_at  timestamptz not null default now()
);

-- A device: where a harness runs. Its id is what leases, tokens and approval name.
create table if not exists runtimes (
  id                text primary key,
  -- The machine that offers it; null until its worker has connected once.
  host_id           text references hosts(id),
  -- physical | container | vm | microvm
  kind              text not null default 'physical',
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

-- What a host can make a device from. Every project can use one without a
-- project_id.
create table if not exists device_templates (
  id          text primary key,
  project_id  text,
  name        text not null,
  -- docker | apple-container | tart | firecracker
  driver      text not null default 'docker',
  -- For Linux autopilot-device (each host builds it), or an image that starts
  -- from it; for macOS a Tart image.
  image       text not null,
  cpus        integer not null default 2,
  memory_mb   integer not null default 4096,
  -- What a device made from it has: [{key, value}]. Never a secret.
  facts       jsonb not null default '[]'::jsonb,
  -- Why nothing is made from it any more, such as a fact its device lacked.
  problem     text,
  created_at  timestamptz not null default now()
);

-- A device that a host made on demand; its runtimes row has the same id. The
-- row is there before the host is told, and the id is never used again.
create table if not exists made_devices (
  device_id    text primary key references runtimes(id),
  -- The computer whose worker made it. It opens vault items for the device.
  made_by      text not null references runtimes(id),
  template_id  text not null,
  template     text not null,
  driver       text not null,
  image        text not null,
  cpus         integer not null,
  memory_mb    integer not null,
  -- creating | ready | draining | gone
  state        text not null default 'creating',
  -- False while it is suspended.
  awake        boolean not null default true,
  -- Lets the worker inside enrol once; null when it has.
  ticket       text,
  -- What the host is doing for it.
  detail       text,
  -- The simulators it can make inside itself.
  makes        jsonb not null default '[]'::jsonb,
  -- Why it could not be made or used.
  problem      text,
  -- Its unpushed work is safe elsewhere, or there is none: it may be destroyed.
  saved        boolean not null default false,
  used_at      timestamptz not null default now(),
  drained_at   timestamptz,
  gone_at      timestamptz,
  created_at   timestamptz not null default now()
);
create index if not exists made_devices_host_idx on made_devices (made_by) where state <> 'gone';

-- What a made device exists for. Without a claim or a lease it is drained.
create table if not exists device_claims (
  device_id    text not null references made_devices(device_id),
  -- workstream | switch
  holder_kind  text not null,
  holder_id    text not null,
  created_at   timestamptz not null default now(),
  primary key (device_id, holder_kind, holder_id)
);

-- What a device has. device_id is a runtimes id or an attached_devices id.
create table if not exists device_facts (
  device_id   text not null,
  key         text not null,
  -- probed (measured on the device) | declared (a person says so) | template
  source      text not null,
  value       text not null,
  checked_at  timestamptz not null default now(),
  primary key (device_id, key, source)
);

-- A phone or tablet connected to a device. No harness runs on it; an agent
-- drives it from there. One phone is one row, whatever it is connected to.
create table if not exists attached_devices (
  id           text primary key,
  -- The device it is connected to, or was last.
  parent_id    text not null references runtimes(id),
  -- android | ios
  platform     text not null,
  physical     boolean not null,
  -- The phone's own serial number or UDID; for an emulator or simulator that
  -- Autopilot made, the name it gave it.
  hardware_id  text not null,
  name         text not null,
  -- May agents use it: ask (nobody has answered) | yes | no
  allowed      text not null default 'ask',
  -- ready | attention (a person must do something on it) | absent | making |
  -- removing. The last two are for made ones: the row is there before the
  -- device and until its computer says the device is gone.
  state        text not null,
  attention    text,
  -- What an emulator or simulator was made from; null for a connected phone.
  template     jsonb,
  -- What adb and simctl call a running emulator or simulator.
  address      text,
  -- When a run last gave it back.
  used_at      timestamptz not null default now(),
  seen_at      timestamptz not null default now(),
  created_at   timestamptz not null default now(),
  unique (platform, hardware_id)
);

-- A run that has a phone, or a computer switch that keeps one for it. A phone
-- has at most one row, and is free only when it has none: the worker it is
-- connected to says that the old access is closed and the run's apps are gone.
create table if not exists device_holds (
  id            text primary key,
  device_id     text not null unique references attached_devices(id),
  run_id        text not null,
  -- The lease whose run has it; for a claim, the one that asked for the switch.
  lease_id      text not null,
  -- The switch a claim belongs to.
  switch_id     text,
  -- claimed | held | closing | cleaning
  state         text not null,
  -- The worker opened the access.
  opened_at     timestamptz,
  -- Apps the run installed, to be removed.
  installed     jsonb not null default '[]'::jsonb,
  used_at       timestamptz not null default now(),
  -- Since when the phone is away, while the run keeps it.
  absent_since  timestamptz,
  rebooting     boolean not null default false,
  -- Failed attempts at removing the run's apps, and why the last one failed.
  failures      integer not null default 0,
  problem       text,
  created_at    timestamptz not null default now()
);

-- Runs in line for phones, oldest first. A run in line holds none.
create table if not exists device_waits (
  run_id      text primary key,
  lease_id    text not null,
  switch_id   text,
  -- The computer the run uses them from.
  runtime_id  text not null,
  -- The phones it wants, all at once: ["ios>=18+physical"].
  needs       jsonb not null,
  -- A run that stops asking loses its place.
  asked_at    timestamptz not null default now(),
  created_at  timestamptz not null default now()
);

-- Why a run or turn is on the device it is on, or why it still waits. A job
-- has one row per placement, and at most one waiting row (no device).
create table if not exists placements (
  id           text primary key,
  -- workstream | node | planning | design | supervisor
  job_kind     text not null,
  job_id       text not null,
  epoch        integer,
  device_id    text,
  reason       text not null,
  -- The device ranking prefers, when it is not the one that got the job.
  preferred    jsonb,
  needs        jsonb not null default '[]'::jsonb,
  dropped      jsonb not null default '[]'::jsonb,
  considered   jsonb not null default '[]'::jsonb,
  created_at   timestamptz not null default now()
);
create index if not exists placements_job_idx on placements (job_id, created_at desc);
create unique index if not exists placements_waiting_idx on placements (job_id) where device_id is null;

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

-- A run moving to another computer (`ap env switch`). At most one is open per
-- run. Until it is committed the run keeps the lease it has; committing ends
-- that lease and opens the new one in the same transaction.
create table if not exists env_switches (
  id                  text primary key,
  run_id              text not null,
  workstream_id       text not null,
  -- The lease that asked, and the computer that holds it.
  lease_id            text not null,
  from_runtime_id     text not null,
  -- The computer it moves to, once chosen; it keeps a slot there.
  to_runtime_id       text,
  -- The worker process that was ready there.
  to_incarnation      text,
  -- What the agent asked for: [{need, strength, origin, because}].
  needs               jsonb not null,
  why                 text not null default '',
  -- preparing | ready | committed | rolled_back; a rescue is saving first
  status              text not null default 'preparing',
  -- Why it did not move, or what it waits for.
  detail              text,
  -- The agent was told how it ended.
  told                boolean not null default false,
  -- The encrypted work: its digest, and its key sealed to each computer.
  package_sha256      text,
  package_keys        jsonb,
  ready_at            timestamptz,
  committed_at        timestamptz,
  -- When the computer was chosen and there, so waiting for either costs no time.
  chosen_at           timestamptz,
  -- Set when no agent asked: the work was saved from a made device before it
  -- was destroyed. It is the token the device sends the package with.
  rescue_token        text,
  -- The computer that last restored the package, and when its work was handed in.
  landed_runtime_id   text,
  settled_at          timestamptz,
  created_at          timestamptz not null default now()
);
create unique index if not exists env_switches_open_idx on env_switches (run_id) where status in ('preparing', 'ready');
create index if not exists env_switches_workstream_idx on env_switches (workstream_id, created_at desc);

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

-- A worker's credential for the ap command outside a run. Each hello revokes
-- the runtime's earlier tokens, so only the current process can use one.
create table if not exists device_tokens (
  token_hash  text primary key,
  runtime_id  text not null,
  incarnation text,
  created_at  timestamptz not null default now(),
  revoked_at  timestamptz
);
create index if not exists device_tokens_runtime_idx on device_tokens (runtime_id) where revoked_at is null;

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
 -- Who applied or dismissed it. A pending action that has one is being applied
 -- by the project manager itself and waits on nobody.
 decided_by text, decided_at timestamptz,
 unique(conversation_id,request_key)
);
create index if not exists planning_actions_pending_idx on planning_actions (created_at) where status = 'pending';
create index if not exists planning_actions_decided_idx on planning_actions (decided_at desc) where decided_at is not null;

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
-- One question and its reply. read_turn_id is the asking agent's turn that last
-- took the reply, and delivered_at is when a turn that took it completed; until
-- then a turn of its own is started for it.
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
 read_turn_id text,
 unique (thread_id, request_key),
 check (status in ('waiting','asked','answered','failed'))
);
create index if not exists agent_exchanges_thread_idx on agent_exchanges (thread_id, created_at);

-- Work an agent handed to another, and who hears how it ends. It is open while
-- ended_at is null. run_id is the run whose ending counts; while it is null the
-- work waits for its next run, and a start of its ticket takes it up. A run
-- started after an ending opens the next episode.
create table if not exists delegations (
 id text primary key,
 request_key text not null unique,
 project_id text not null references projects(id) on delete cascade,
 kind text not null default 'work',
 title text not null,
 asker_kind text not null,
 asker_id text not null,
 asker_surface text,
 asker_chat_id text,
 ticket_id text,
 workstream_id text references workstreams(id) on delete set null,
 run_id text,
 episode int not null default 1,
 created_at timestamptz not null default now(),
 ended_at timestamptz,
 check (kind in ('work','investigation')),
 check (asker_kind in ('chat','workstream','client'))
);
create index if not exists delegations_workstream_idx on delegations (workstream_id);
create index if not exists delegations_ticket_idx on delegations (ticket_id);
create index if not exists delegations_asker_idx on delegations (asker_kind, asker_id, created_at desc);
create index if not exists delegations_project_idx on delegations (project_id, created_at desc);
-- How an episode of a delegation ended, written with the ending itself. The
-- primary key is what makes it one report. chat_surface and chat_id are the chat
-- that must hear it, null when none does. turn_id is that chat's turn that last
-- took it, and handled_at is when a turn that took it completed; until then the
-- chat is woken for it, unless a later episode replaced it.
create table if not exists agent_reports (
 delegation_id text not null references delegations(id) on delete cascade,
 episode int not null,
 outcome text not null,
 summary text not null default '',
 workstream_id text,
 run_id text,
 source_seq bigint,
 created_at timestamptz not null default now(),
 chat_surface text,
 chat_id text,
 turn_id text,
 handled_at timestamptz,
 primary key (delegation_id, episode),
 constraint agent_reports_outcome_check check (outcome in ('done','failed','stalled','cancelled','approved','out_of_rounds','needs_person'))
);
create index if not exists agent_reports_unhandled_idx on agent_reports (chat_surface, chat_id) where handled_at is null and chat_id is not null;
-- The review of what one finished run changed, written with the run's ending.
-- While its stage is opening, reviewing or returning, the delegation is not
-- over and nothing is reported. attempts counts the review turns that broke
-- off in this round; summary is what the review said, and feedback the message
-- the engineer goes on with.
create table if not exists review_handoffs (
 id text primary key,
 workstream_id text not null references workstreams(id) on delete cascade,
 run_id text not null,
 round int not null,
 max_rounds int not null,
 stage text not null default 'opening',
 turn_id text,
 attempts int not null default 0,
 feedback text,
 summary text,
 reviewed_head text,
 created_at timestamptz not null default now(),
 updated_at timestamptz not null default now(),
 -- When a change that was the user's to merge or decide on waited on them no
 -- longer, who ended that and how.
 resolved_at timestamptz,
 resolved_by text,
 resolved_with text,
 check (stage in ('opening','reviewing','returning','returned','approved','out_of_rounds','needs_person','unreviewed','settled','superseded'))
);
create unique index if not exists review_handoffs_open_idx on review_handoffs (workstream_id) where stage in ('opening','reviewing','returning');
create index if not exists review_handoffs_workstream_idx on review_handoffs (workstream_id, created_at desc);
create index if not exists review_handoffs_turn_idx on review_handoffs (turn_id);
create index if not exists review_handoffs_waiting_idx on review_handoffs (updated_at) where stage in ('approved','needs_person','out_of_rounds') and resolved_at is null;
create index if not exists review_handoffs_resolved_idx on review_handoffs (resolved_at desc) where resolved_at is not null;
-- What a person decided about a change that went through review: head is the
-- commit they read, and stage what the review had come to until then.
create table if not exists person_reviews (
 id text primary key,
 handoff_id text not null references review_handoffs(id) on delete cascade,
 decision text not null check (decision in ('approve','request_changes')),
 stage text not null,
 head text,
 comments text,
 actor_id text not null,
 created_at timestamptz not null default now()
);
create index if not exists person_reviews_handoff_idx on person_reviews (handoff_id, created_at desc);
create index if not exists person_reviews_created_idx on person_reviews (created_at desc);
-- What happened to delegated work that is not its ending: its change request
-- could not be opened, or it waits for an approval. The chat is woken for it
-- like for a report, for an approval only while that is pending.
create table if not exists agent_notices (
 id text primary key,
 delegation_id text not null references delegations(id) on delete cascade,
 kind text not null,
 summary text not null default '',
 workstream_id text,
 run_id text,
 approval_id text,
 created_at timestamptz not null default now(),
 chat_surface text not null,
 chat_id text not null,
 turn_id text,
 handled_at timestamptz,
 check (kind in ('change_failed','approval_requested'))
);
create index if not exists agent_notices_unhandled_idx on agent_notices (chat_surface, chat_id) where handled_at is null;
-- What a PM's chat is told about work that goes on: by the agent that does it,
-- by the user, or from a breakout. It ends nothing, and wakes the chat like a
-- report does. `closing` is the last one of a breakout, sent as it returned.
create table if not exists agent_updates (
 seq bigint generated always as identity unique,
 id text primary key,
 -- The run, the workstream whose user, or the breakout that sent it.
 scope text not null,
 request_key text,
 project_id text not null references projects(id) on delete cascade,
 author text not null,
 summary text not null,
 delegation_id text references delegations(id) on delete set null,
 workstream_id text,
 run_id text,
 breakout_id text references planning_breakouts(id) on delete cascade,
 note_ids jsonb not null default '[]'::jsonb,
 action_ids jsonb not null default '[]'::jsonb,
 closing boolean not null default false,
 created_at timestamptz not null default now(),
 chat_surface text not null,
 chat_id text not null,
 turn_id text,
 handled_at timestamptz,
 unique (scope, author, request_key),
 check (author in ('agent','user'))
);
create index if not exists agent_updates_unhandled_idx on agent_updates (chat_surface, chat_id) where handled_at is null;
create index if not exists agent_updates_delegation_idx on agent_updates (delegation_id);
create index if not exists agent_updates_breakout_idx on agent_updates (breakout_id);
-- Chats whose woken turns fail: how often in a row, why, and when the next is
-- tried. A turn that completes removes the row.
create table if not exists chat_wakes (
 surface text not null,
 chat_id text not null,
 failures int not null default 0,
 error text not null default '',
 next_at timestamptz not null,
 primary key (surface, chat_id)
);

-- One row per reported worker event; the primary key is the dedupe rule.
-- The report itself is the pm.report row in the PM conversation.
create table if not exists pm_reports (
 dedupe_key text primary key,
 project_id text not null references projects(id) on delete cascade,
 conversation_id text not null references planning_conversations(id) on delete cascade,
 workstream_id text,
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

-- What each computer reported about a project's services (`services.report`):
-- their state, which workstreams hold an assignment, how many containers run.
-- Runtime state only, never a credential: the declaration is the compose file
-- in the repository, and the passwords stay on the computer that made them.
create table if not exists project_service_reports (
  project_id  text not null references projects(id) on delete cascade,
  runtime_id  text not null references runtimes(id) on delete cascade,
  report      jsonb not null,
  updated_at  timestamptz not null default now(),
  primary key (project_id, runtime_id)
);
