# Repository model

A maintained, advisory map of each repository. It exists so an agent starts in
the right place instead of rediscovering the layout, entry points, key files and
conventions task after task.

> It is a map, not a copy. The code is authoritative and a disagreement is
> reported, never silently worked around.

## What is stored

One row per repository in `repo_models` (`apps/api/src/db/schema.ts`):

| Column | Meaning |
|---|---|
| `repo_id` | The repository the map belongs to. |
| `commit_sha` | The **merged base-branch commit** the map describes. |
| `default_branch` | Branch used to resolve that commit. |
| `model` | The JSON map: layout, modules, entry points, key files, conventions, exclusions. |
| `refreshed_at` / `refreshed_by` | When and why the map was last rebuilt (`merge`, `boot`, `mismatch`, `worker`, `manual`). |
| `last_error` | The most recent rebuild failure, kept without discarding a usable map. |
| `mismatch_count` / `last_mismatch_at` / `last_mismatch` | Worker-reported disagreements and their provenance. |

The model stores **paths and derived facts only**. It never stores file bodies,
secrets, or files git does not track. Manifest reads are bounded; environment
files, keys, credential files, binaries and generated output are counted and
dropped before any list is built. The counts are kept so the map can say what it
left out without naming a sensitive file.

## Refresh

`RepoModelService.refresh()` resolves the commit through
`RepoManager.resolveBaseCommit()`, which accepts only the repository's base
branch (`refs/heads/<default-branch>`, then `refs/remotes/origin/<default-branch>`).
There is no branch or commit argument: the merge is what moves the base, so a
worktree or an in-flight branch can never become the modelled commit.

Refreshes happen:

- after a successful local fast-forward integration;
- after a provider-confirmed merge (`integrate` and `reconcileMergedChange`);
- at boot for any missing or stale map (a merge can happen while the platform is
  down);
- on demand (`POST /api/repos/:id/model/refresh`);
- after a worker files a mismatch report.

A refresh is idempotent and serialised per repository. A failure is recorded in
`last_error` and never turns a successful merge into an error; the previous map
stays usable and the next read reports it as stale.

## Staleness

`RepoModelService.status()` reads the current base commit on every call and
compares it with `commit_sha`:

- `current` — the map describes the base branch tip.
- `stale` — the base advanced (`behind` counts merged commits) or no longer
  contains the modelled commit.
- `missing` — no map has been built yet.
- `unknown` — the base branch could not be read.

Read it at `GET /api/repos/:id/model`; the response carries `{ model, status }`.
The PM snapshot (`PlanningService.context`) carries the same model and status
per repository, so the PM can answer "where does X live" and "is this map
current" without a discovery pass.

## Workers

On lease, `WorkerHub` materialises the map read-only at
`.autopilot/repository-model.md` in the run's worktree and puts a
`RepositoryModelReference` on the task (`path`, `commit`, `refreshedAt`, `stale`,
`staleReason`). The prompt adds a short advisory section pointing at it. If the
map is missing or stale at lease time, it is rebuilt from the merged base first;
failure to build one never blocks the run.

`.autopilot/` is platform scratch: it is excluded from the platform commit and
from the harness's own `git add`.

## Mismatch reporting

A worker that finds the map wrong reports it instead of editing around it:

```sh
autopilot repo mismatch --detail "expected src/server.ts; the tree has src/api.ts" --path src/server.ts
```

This calls `POST /api/agent/tools/repo-mismatch` with the run-scoped token. The
command:

1. resolves the run's repository from its lease;
2. records the report on the workstream as a `repo.model_mismatch` event (detail,
   relative paths, kind, model commit, whether the refresh succeeded);
3. refreshes the map from the merged base branch;
4. tells the worker the code remains authoritative.

The report is provenance, not model input. It can never write a path into the
map; only a rebuild from the merged tree can change it.

## Deliberate limits

- One map per repository, scoped by `repo_id`; no cross-repository assumptions.
- Admissible source is the base branch only — merged changes, never an in-flight
  branch.
- The map is bounded (modules, entry points, key files, root directories) and
  says when it truncated a list.
- Worker autonomy, board statuses and columns are untouched.
