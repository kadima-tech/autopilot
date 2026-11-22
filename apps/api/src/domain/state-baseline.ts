import { parseEvent, PushRefusalKind, WorkspaceMode } from "@autopilot/contracts";
import type { StoredEvent } from "@autopilot/contracts";
import type { Db } from "../db";
import { PROJECTION_EVENT_FILTER, project } from "./projector";
import type { EventStore } from "./store";

type Row = Record<string, any>;

const DONE_KEY = "migration.workstream_state_baselined";
const RUNS_DONE_KEY = "migration.run_status_baselined";

/**
 * Once per database: record each workstream's directly written state as an
 * event, so the rebuild that follows at boot reproduces it from the log. Runs
 * before that rebuild; afterwards the projector is the only writer.
 */
export async function baselineWorkstreamState(db: Db, store: EventStore): Promise<number> {
  if (await db.one(`select 1 from app_settings where key = $1`, [DONE_KEY])) return 0;
  const rows = await db.rows<Row>(
    `select w.id, w.head_sha, w.pr_status, w.unpushed_runtime_id, w.unpushed_sha, w.unpushed_refused,
            w.branch_base_sha, w.repo_ready, w.workspace_mode, r.name as unpushed_runtime_name
       from workstreams w left join runtimes r on r.id = w.unpushed_runtime_id`,
  );
  for (const row of rows) {
    const prStatus = typeof row.pr_status === "string" ? JSON.parse(row.pr_status) : row.pr_status;
    const event = parseEvent({
      type: "workstream.state.baselined",
      payload: {
        headSha: row.head_sha ? String(row.head_sha) : null,
        prStatus: prStatus && typeof prStatus === "object" ? prStatus : null,
        unpushed:
          row.unpushed_runtime_id && row.unpushed_sha
            ? {
                runtimeId: String(row.unpushed_runtime_id),
                runtimeName: String(row.unpushed_runtime_name ?? row.unpushed_runtime_id),
                sha: String(row.unpushed_sha),
                refused: PushRefusalKind.safeParse(row.unpushed_refused).data ?? null,
              }
            : null,
        branchBaseSha: row.branch_base_sha ? String(row.branch_base_sha) : null,
        repoReady: row.repo_ready === true,
        workspaceMode: WorkspaceMode.safeParse(row.workspace_mode).data ?? null,
      },
    });
    await store.appendRaw(String(row.id), [event], "system");
  }
  await db.rows(`insert into app_settings (key, value) values ($1, $2::jsonb) on conflict (key) do nothing`, [
    DONE_KEY,
    JSON.stringify({ at: new Date().toISOString(), workstreams: rows.length }),
  ]);
  return rows.length;
}

/** The table never stored `running`: a started run stayed `leased` until it ended. */
const sameRunStatus = (stored: string, projected: string) =>
  stored === projected || (stored === "leased" && projected === "running");

/**
 * Once per database, after the missing run endings are recorded: give every
 * run whose stored status its events do not reproduce an event that states
 * it, so the projector, now the only writer of `runs.status`, keeps it.
 */
export async function baselineRunStatuses(db: Db, store: EventStore): Promise<number> {
  if (await db.one(`select 1 from app_settings where key = $1`, [RUNS_DONE_KEY])) return 0;
  const workstreams = await db.rows<Row>(`select distinct workstream_id from runs`);
  let baselined = 0;
  for (const { workstream_id: workstreamId } of workstreams) {
    const events = await db.rows<StoredEvent>(
      `select seq, workstream_id as "workstreamId", run_id as "runId", type, payload, actor_id as "actorId", created_at as "createdAt"
         from events where workstream_id = $1 and ${PROJECTION_EVENT_FILTER} order by seq asc`,
      [workstreamId],
    );
    const projected = project(events).runStatuses;
    const stored = await db.rows<Row>(`select id, status from runs where workstream_id = $1`, [workstreamId]);
    const differing = stored.filter((run) => projected.has(String(run.id)) && !sameRunStatus(String(run.status), projected.get(String(run.id))!));
    if (differing.length === 0) continue;
    await store.appendRaw(
      String(workstreamId),
      differing.map((run) => parseEvent({ type: "run.status.baselined", payload: { runId: String(run.id), status: String(run.status) } })),
      "system",
    );
    baselined += differing.length;
  }
  await db.rows(`insert into app_settings (key, value) values ($1, $2::jsonb) on conflict (key) do nothing`, [
    RUNS_DONE_KEY,
    JSON.stringify({ at: new Date().toISOString(), runs: baselined }),
  ]);
  return baselined;
}
