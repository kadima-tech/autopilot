import { parseEvent, PushRefusalKind, WorkspaceMode } from "@autopilot/contracts";
import type { Db } from "../db";
import type { EventStore } from "./store";

type Row = Record<string, any>;

const DONE_KEY = "migration.workstream_state_baselined";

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
