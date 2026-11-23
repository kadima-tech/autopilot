/**
 * What a reference id in chat text names: the workstream, run, planning
 * action or note behind a `ws_…`, `run_…`, `paction_…` or `pnote_…` id, so
 * the native app shows a name instead of the id. Tasks are not here: the app
 * reads the whole board and names them from that.
 *
 * The Rust server serves `GET /api/references` (`apps/server/src/domain/
 * references.rs`); this is the reference its parity test holds it to, and
 * what answers when the TypeScript API runs alone (`AUTOPILOT_API=typescript`,
 * the Docker image). Without it every reference reads as unavailable there.
 */

import type { Db } from "../db";

/** The most ids one request may name. */
export const MAX_REFERENCE_IDS = 100;

export interface Reference {
  id: string;
  /** `workstream`, `run`, `action` or `note`. */
  kind: "workstream" | "run" | "action" | "note";
  projectId: string;
  /** The workstream's or note's title; for a run, its workstream's. */
  title: string;
  status: string;
  workstreamId?: string;
  conversationId?: string;
  /** A run's place in its workstream, from 1. */
  number?: number;
  /** A planning action's input, which names what it does. */
  action?: unknown;
}

/** The distinct, non-empty ids of a comma-separated list, in order. */
export function parseReferenceIds(list: string): string[] {
  const ids: string[] = [];
  for (const id of list.split(",").map((part) => part.trim())) {
    if (id && !ids.includes(id)) ids.push(id);
  }
  return ids;
}

const withPrefix = (ids: string[], prefix: string) => ids.filter((id) => id.startsWith(prefix));

/**
 * The references among `ids` that exist, in the order asked. Ids that name
 * nothing, or a kind this does not name, are left out.
 */
export async function resolveReferences(db: Db, ids: string[]): Promise<Reference[]> {
  const found: Reference[] = [];

  const workstreams = withPrefix(ids, "ws_");
  if (workstreams.length) {
    const rows = await db.rows<{ id: string; project_id: string; title: string; status: string }>(
      `select id, project_id, title, status from workstreams where id = any($1::text[])`,
      [workstreams],
    );
    for (const row of rows) {
      found.push({ id: row.id, kind: "workstream", projectId: row.project_id, title: row.title, status: row.status });
    }
  }

  const runs = withPrefix(ids, "run_");
  if (runs.length) {
    const rows = await db.rows<{
      id: string;
      project_id: string;
      title: string;
      status: string;
      workstream_id: string;
      number: number;
    }>(
      `select r.id, w.project_id, w.title, r.status, r.workstream_id,
              (select count(*)::int from runs o
                where o.workstream_id = r.workstream_id
                  and (o.created_at, o.id) <= (r.created_at, r.id)) as number
         from runs r join workstreams w on w.id = r.workstream_id
        where r.id = any($1::text[])`,
      [runs],
    );
    for (const row of rows) {
      found.push({
        id: row.id,
        kind: "run",
        projectId: row.project_id,
        title: row.title,
        status: row.status,
        workstreamId: row.workstream_id,
        number: Number(row.number),
      });
    }
  }

  const actions = withPrefix(ids, "paction_");
  if (actions.length) {
    const rows = await db.rows<{ id: string; project_id: string; status: string; conversation_id: string; action: unknown }>(
      `select a.id, c.project_id, a.status, a.conversation_id, a.action
         from planning_actions a join planning_conversations c on c.id = a.conversation_id
        where a.id = any($1::text[])`,
      [actions],
    );
    for (const row of rows) {
      found.push({
        id: row.id,
        kind: "action",
        projectId: row.project_id,
        title: "",
        status: row.status,
        conversationId: row.conversation_id,
        action: row.action,
      });
    }
  }

  const notes = withPrefix(ids, "pnote_");
  if (notes.length) {
    const rows = await db.rows<{ id: string; project_id: string; title: string; status: string }>(
      `select id, project_id, title, status from project_notes where id = any($1::text[])`,
      [notes],
    );
    for (const row of rows) {
      found.push({ id: row.id, kind: "note", projectId: row.project_id, title: row.title, status: row.status });
    }
  }

  return found.sort((a, b) => ids.indexOf(a.id) - ids.indexOf(b.id));
}
