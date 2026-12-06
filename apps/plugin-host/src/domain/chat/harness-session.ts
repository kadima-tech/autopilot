import type { Db } from "../../db";

/**
 * The harness session to continue for this workstream.
 *
 * A session is resumed when it belongs to the same workstream and the same
 * adapter, and this runtime is the computer that recorded it. An engineering
 * run and a node turn on that workstream share the session.
 */
export async function resumeSessionId(
  db: Db,
  workstreamId: string,
  adapter: string,
  runtimeId: string,
): Promise<string | null> {
  const row = await db.one<{ session_id: string | null }>(
    `select s.harness_session_id as session_id
       from sessions s
       left join runs r on r.id = s.run_id
       left join node_turns n on n.id = s.node_turn_id
      where s.resumable = true
        and coalesce(s.workstream_id, r.workstream_id, n.workstream_id) = $1
        and coalesce(r.adapter, n.adapter) = $2
        and (
          exists (select 1 from leases l where l.run_id = s.run_id and l.runtime_id = $3)
          or n.runtime_id = $3
        )
      order by s.created_at desc
      limit 1`,
    [workstreamId, adapter, runtimeId],
  );
  const session = row?.session_id?.trim();
  return session ? session : null;
}
