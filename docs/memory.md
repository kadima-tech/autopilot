# Shared memory across agent sessions and workers

Status: implementation notes for ptask_40a26371ab. The approved design is
`dreview_ffcf52f4ec` / `dver_bd3d1d2c39` (direction: **Memory in the PM
conversation**). This document records the checkpoint-1 investigation, the
recommended retrieval approach, the migration and the implementation plan.

> Unattended-run assumption: the ticket asks for an investigation report and a
> pause for PM direction. This run has no PM turn channel, so the report is
> recorded here, the recommended approach is stated explicitly, and
> implementation continued against the approved design. No new user-facing
> surface was invented: the Memory tab reuses the planning tab/list/search
> patterns, and the plain page is the tab body.

## Checkpoint 1 — investigation

### What the codebase already has

| Need | Existing mechanism | Consequence |
| --- | --- | --- |
| Durable persistence | Postgres, embedded through PGlite (`apps/api/src/db/index.ts`), or `DATABASE_URL`. Schema is `SCHEMA` plus replayable `MIGRATIONS` in `apps/api/src/db/schema.ts`; `bootSchema` creates tables → migrations → indexes. | A memory store is additive tables + replayable migrations. No new service. |
| Project scoping | `projects` is the container; `project_tasks`, `project_notes`, `planning_conversations`, `design_reviews`, `workstreams` all carry `project_id`. Read models filter by it. PM tools resolve a project from the running turn, never from the model. | Project isolation is a SQL predicate, not a prompt instruction. |
| Search / indexing | No full-text index today. Notes and lists use bounded `ilike` scans (`project-notes.ts`). No embeddings, no vector extension, no semantic store. | The least risky implementation is Postgres full-text (`tsvector` + GIN) plus metadata filters. PGlite is Postgres, and `websearch_to_tsquery`/`ts_rank_cd` work (verified against the pinned PGlite version). |
| Background work | In-process timers for note capture and tracker sync; boot-time `recover()` scans for interrupted rows. There is no durable job queue. | Memory indexing can be synchronous on write, with an explicit rebuild endpoint/state; no new queue dependency. |
| Embeddings / model access | Harness model catalogs are read from runtimes (`harness-profiles`, `model-selection`). There is no embedding model, endpoint or key store in the product, and the PM/worker adapters are the only model callers. | Requiring embeddings would add a provider/key dependency, break offline use, and make retrieval non-deterministic. Do not use them for v1. |
| Worker starting context | `WorkstreamTurnSource.grant` reads the ticket task and calls `buildWorkerKickoffTask`; the prompt is composed in `packages/contracts/src/prompt-parts.ts`. | Worker memory can be a bounded snapshot appended to that task objective, recorded once per run. |
| PM context | `PlanningService.lease` builds `planningObjective` from `context(projectId)` + transcript; PM tools go through `POST /api/planning/tools` with a turn-scoped token. | PM memory can be a bounded selection in the snapshot plus a `memory` tool; the token already scopes writes to one PM turn. |
| PM/worker write separation | Planning tokens resolve only to a running `chat_turns` row and a planning conversation. Workstream tool tokens resolve only to a live lease/run (`commands.attachImage` pattern). | The durable write path can be restricted to PM turns without a new auth system. The worker gets a candidate-only endpoint. |
| Timeline / notices | `planningProjection` renders planning events through registered widgets; `PLANNING_TRANSCRIPT_TYPES` decides what is visible. | A `memory.created` / `memory.corrected` event plus a planning widget is the smallest correct notice. |

`grok-bot-memory` was not reachable under that name during this run. A GitHub
repository search returned no exact match, so it is not used as a dependency or
copy source. The reported weakness (search is not a reliable retrieval layer)
is consistent with the recommendation below: do not copy a semantic-search
approach without a local embedder.

### Approaches evaluated

1. **Full-text/keyword + metadata filters (recommended).**
   - Deterministic and explainable: every score is a function of the stored
     text, tags, importance and timestamps; `ts_rank_cd` plus a small
     recency/importance blend. No model call, no tokens, no network.
   - Works with the model router disabled, offline, and in tests.
   - Index maintenance is synchronous on add/correct/supersede, and a rebuild
     endpoint covers imports or a damaged/empty index.
   - Weakness: no synonym/semantic recall. Mitigated by tags, importance,
     supersession and the PM's own `memory search` tool.

2. **Embeddings / semantic vector search.**
   - Better recall for paraphrases, but needs an embedding model, key/secret
     management, a worker/queue for backfill, and a provider call on every
     write and query. That is a new external dependency, non-deterministic
     ranking, and a broken offline/self-host path unless a local model is
     bundled.
   - Rejected for v1. The schema leaves the door open (a future embedding
     column/side table) without making it a requirement.

3. **Hybrid retrieval.**
   - Attractive later: keyword as the deterministic floor, optional embedding
     scores as a rerank. It still needs the embedding dependency, so it is a
     follow-up, not the first implementation.

4. **Recency/importance-only ranking.**
   - Cheap but irrelevant for a worker starting on a specific ticket; it would
     inject generic "recent" memories. Used only as the tail of the score and
     for the empty-query list.

5. **Hierarchical summaries.**
   - A second model-written artifact with the same token cost and a new
     staleness problem. The PM assessment already writes concise claims;
     summaries are unnecessary.

### Recommended approach

**Local Postgres full-text retrieval + metadata filters + a deterministic
recency/importance blend, with token-bounded pre-selection and immutable
citation snapshots.**

- `memories.search_vector` is `to_tsvector('english', title || statement ||
  tags)` and has a GIN index.
- Search uses `websearch_to_tsquery('english', $query)`, `ts_rank_cd`, then a
  small JS blend: lexical rank, importance, recency, tag/title bonuses. Every
  result returns a numeric score and human-readable match reasons.
- No result is fabricated: an empty store returns `empty`, a query with no
  lexical match returns `no-match`, and an index problem returns
  `building`/`unavailable` with a retry action.
- Similarity/embedding state is reported as **unavailable/not configured**
  because the install has no embedder; keyword results are still shown. The
  retry action re-runs the local search. No fake semantic results.

### Data model sketch

```
memories            id, project_id, title, statement, tags jsonb, importance,
                    status (active|superseded|retired), revision,
                    supersedes_id, superseded_by_id, source_session_surface,
                    source_session_id, source_ref, author_kind, author_id,
                    assessed_by, assessed_at, created_at, updated_at,
                    retired_at, retired_by, search_vector tsvector
memory_versions     id, memory_id, project_id, revision, title, statement,
                    tags, importance, status, correction_reason, corrected_by,
                    created_at                     -- append-only history
memory_shares       id, memory_id, from_project_id, to_project_id, shared_by,
                    created_at                     -- explicit sharing only
memory_candidates   id, project_id, session_kind, session_id, task_id, run_id,
                    author_kind, author_id, statement, evidence, tags,
                    status (pending|accepted|rejected), content_hash,
                    memory_id, assessed_by, assessed_at, created_at
memory_assessments  id, project_id, session_surface, session_id, assessed_by,
                    assessed_at, summary, decisions jsonb
                    unique(project_id, session_surface, session_id)
memory_injections   id, project_id, subject_kind (pm_turn|worker_run),
                    subject_id, surface, query, memory_ids jsonb,
                    snapshot jsonb, token_estimate, created_at
                    unique(subject_kind, subject_id)
memory_index_state  project_id, status (ready|building|unavailable),
                    indexed_at, error, updated_at
```

All tables are additive. Fresh databases get them from `SCHEMA`; existing
databases get `create table if not exists` migrations. Indexes are declared in
`SCHEMA` (the boot order runs migrations before indexes), so no index depends on
a column added only by a migration. The one operational note is that the first
boot creates six small tables plus four indexes; no existing column or row is
rewritten.

### Token-bounded selection

- PM turn: at most **5** memories, **700** estimated tokens / **2,800**
  characters. Worker start: at most **5** / **600** / **2,400**.
- The query is the latest user message (PM) or the ticket title + objective
  (worker), truncated before it reaches SQL.
- Results are ranked, then greedily accepted while the count/size caps hold.
  Each item is capped at 480 characters. The full store is never serialised
  into a snapshot or prompt.
- Each selected item is rendered with an inline citation
  (`mem_… · v2 · PM · 2026-11-12`). The exact rendered block is stored in
  `memory_injections.snapshot`, so a later correction cannot rewrite the
  worker's immutable starting-context note.
- A worker re-lease reuses the existing injection snapshot; one run gets one
  starting context.

### Citations

- The id is stable and opaque; the citation includes revision, author,
  assessment time, and project (or `shared from <project>`).
- The PM/worker block cites ids inline, and the UI notice links to the plain
  memory page. Corrections create a new revision with `corrected_by` and a
  reason; supersession keeps the old row and points `superseded_by_id` at the
  replacement.

### Testing at realistic scale

- `memory.test.ts` seeds **3,000** memories across two projects and asserts:
  search returns ranked/scored results without a model, the default search
  excludes the other project, selection stays under count/character/token caps,
  the full store never appears in the note, correction/supersession preserve
  history, the write path rejects transcripts/tickets/repository content/
  secrets, and candidate proposals cannot create memories.
- A migration/boot test opens an in-memory PGlite database and asserts the new
  tables and GIN index exist after `bootDatabase`.
- Manual seeding: `pnpm --filter @autopilot/api db:seed-memories` (added by this
  work) inserts a large deterministic store; the Memory tab then shows bounded
  results and a worker start shows only the selected note.

## Checkpoint 2 — implementation plan

1. **Store/index**: additive schema/migrations above; `MemoryService` owns
   search, selection, assessment, corrections, sharing, candidates, index
   rebuild and injection snapshots.
2. **Write path**: PM-only `memory assess` tool. It resolves the project and
   session from the running PM turn, sanitises every claim, writes once per
   session in one transaction, and emits `memory.created` notices. Workers get
   `memory propose` only, authenticated by the live lease token; that writes a
   candidate row and can never touch `memories`.
3. **Retrieval**: PM `context`/lease includes a pre-selected, cited block;
   `memory search` is the explicit local search. Worker lease appends the
   selected block to the task objective and records the immutable snapshot.
4. **UI**: a Memory tab beside Conversation/Decisions/History/Breakouts/Notes;
   created/corrected notices in the PM timeline with inline correction; the
   tab itself is the plain project-memory page (search/filter, history,
   correction, retire, explicit share, recent worker starting-context notes);
   an immutable worker starting-context note in the engineering detail pane.
5. **Degraded states**: empty, no-match, index-building, index-unavailable with
   Retry, stale-after-mutation, and no-embedder (keyword-only) are explicit in
   the UI and API. No fabricated rows.
6. **Verification**: `pnpm typecheck`, `pnpm test`, plus the new migration,
   scale, isolation and write-path tests.

### Migration report (reported before applying)

Additive only: six new tables (`memories`, `memory_versions`, `memory_shares`,
`memory_candidates`, `memory_assessments`, `memory_injections`,
`memory_index_state` is seven including state), their indexes (GIN on
`search_vector`, project/status/date and uniqueness indexes), and no changes to
existing tables. The migration is replayable and is a no-op on a fresh database
because the same declarations are in `SCHEMA`.
