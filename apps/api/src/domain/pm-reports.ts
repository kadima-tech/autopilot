import {
  PM_REPORT_EVENT,
  PM_REPORTABLE_EVENT_TYPES,
  builtinNodeContainers,
  pmReportForEvent,
  routeWorkflowEvent,
  projectWorkflow,
  type ChatStoredEvent,
  type PmReport,
  type StoredEvent,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { newId } from "./ids";
import { planningChatRef } from "./planning";
import type { EventStore, StreamMessage } from "./store";

type Row = Record<string, any>;

const CURSOR_ID = "workstream-events";
const REPORTABLE_TYPES = [...PM_REPORTABLE_EVENT_TYPES];
const CATCH_UP_PAGE = 500;

export interface PmReportOutcome {
  report: PmReport | null;
  /** False when the event was not reportable or was already reported. */
  reported: boolean;
  conversationId: string | null;
}

/**
 * Turns worker lifecycle events into PM conversation reports.
 *
 * Reporting only: it writes a `pm.report` row to the project's PM thread and
 * nothing else. It never retries, merges, approves or starts work. Each event
 * is reported once, enforced by `pm_reports.dedupe_key`, and a cursor lets a
 * restart pick up events it missed without replaying older history.
 */
export class PmReporter {
  private queue: Promise<unknown> = Promise.resolve();
  private listener: ((message: StreamMessage) => void) | null = null;

  constructor(private db: Db, private store: EventStore) {}

  /** Report live events from the store's bus. */
  start() {
    if (this.listener) return;
    this.listener = (message) => {
      if (message.kind !== "event" || !PM_REPORTABLE_EVENT_TYPES.has(message.event.type)) return;
      void this.enqueue(() => this.report(message.event)).catch((error) => {
        console.error("[pm-reports] could not report event", message.event.seq, error);
      });
    };
    this.store.bus.on("message", this.listener);
  }

  stop() {
    if (this.listener) this.store.bus.off("message", this.listener);
    this.listener = null;
  }

  /** Wait for every queued report; used by tests and shutdown. */
  idle(): Promise<void> {
    return this.enqueue(async () => undefined);
  }

  /**
   * Report events written since the cursor. A fresh install starts at the
   * current end of the log, so enabling reports never floods a thread with
   * history.
   */
  catchUp(): Promise<number> {
    return this.enqueue(async () => {
      const cursor = await this.db.one<Row>(`select seq from pm_report_cursor where id=$1`, [CURSOR_ID]);
      if (!cursor) {
        await this.db.rows(
          `insert into pm_report_cursor(id,seq) values($1,(select coalesce(max(seq),0) from events))
           on conflict (id) do nothing`,
          [CURSOR_ID],
        );
        return 0;
      }
      let after = Number(cursor.seq);
      let reported = 0;
      for (;;) {
        const rows = await this.db.rows<Row>(
          `select seq, workstream_id, run_id, type, payload, actor_id, created_at
             from events
            where seq > $1 and workstream_id is not null and type = any($2::text[])
            order by seq asc limit $3`,
          [after, REPORTABLE_TYPES, CATCH_UP_PAGE],
        );
        for (const row of rows) {
          const outcome = await this.report({
            seq: Number(row.seq),
            workstreamId: String(row.workstream_id),
            runId: row.run_id ?? null,
            type: String(row.type),
            payload: row.payload ?? {},
            actorId: String(row.actor_id ?? ""),
            createdAt: toIso(row.created_at)!,
          });
          if (outcome.reported) reported += 1;
          after = Number(row.seq);
        }
        if (rows.length < CATCH_UP_PAGE) break;
      }
      return reported;
    });
  }

  private enqueue<T>(fn: () => Promise<T>): Promise<T> {
    const next = this.queue.then(fn, fn);
    this.queue = next.catch(() => undefined);
    return next;
  }

  private async advanceCursor(seq: number) {
    await this.db.rows(
      `insert into pm_report_cursor(id,seq) values($1,$2)
       on conflict (id) do update set seq = greatest(pm_report_cursor.seq, excluded.seq)`,
      [CURSOR_ID, seq],
    );
  }

  private async changedFiles(workstreamId: string, runId: string | null): Promise<number> {
    if (!runId) return 0;
    const row = await this.db.one<Row>(
      `select count(distinct payload->>'path')::int as files from events
        where workstream_id=$1 and run_id=$2 and type='file.changed'`,
      [workstreamId, runId],
    );
    return Number(row?.files ?? 0);
  }

  /** Report one stored workstream event. Safe to call more than once per event. */
  async report(event: StoredEvent): Promise<PmReportOutcome> {
    const none: PmReportOutcome = { report: null, reported: false, conversationId: null };
    if (!event.workstreamId || !PM_REPORTABLE_EVENT_TYPES.has(event.type)) return none;
    const workstream = await this.db.one<Row>(
      `select id, project_id, project_task_id, title from workstreams where id=$1`,
      [event.workstreamId],
    );
    if (!workstream) {
      await this.advanceCursor(event.seq);
      return none;
    }
    const report = pmReportForEvent(event, {
      workstreamId: String(workstream.id),
      workstreamTitle: String(workstream.title || "Untitled workstream"),
      projectTaskId: workstream.project_task_id ? String(workstream.project_task_id) : null,
      changedFiles: event.type === "run.completed" ? await this.changedFiles(event.workstreamId, event.runId) : 0,
    });
    if (!report) {
      await this.advanceCursor(event.seq);
      return none;
    }
    const projectId = String(workstream.project_id);
    const project = await this.db.one<Row>(`select configuration from projects where id = $1`, [projectId]);
    const workflow = projectWorkflow(project?.configuration);
    if (workflow.source === "saved") {
      const deliveries = routeWorkflowEvent(workflow.workflow, { type: "work.reported" });
      const planning = builtinNodeContainers().find((container) => container.surface === "planning");
      const toPlanning = deliveries.some((delivery) => delivery.agent === planning?.id);
      if (!toPlanning) {
        await this.advanceCursor(event.seq);
        return { report, reported: false, conversationId: null };
      }
    }
    const written = await this.db.tx(async (db): Promise<{ conversationId: string; stored: ChatStoredEvent | null }> => {
      const existing = await db.one<Row>(
        `select conversation_id from pm_reports where dedupe_key=$1`,
        [report.dedupeKey],
      );
      if (existing) return { conversationId: String(existing.conversation_id), stored: null };
      const conversationId = String((await ensurePmConversation(db, projectId)).id);
      const claimed = await db.one<Row>(
        `insert into pm_reports(dedupe_key,project_id,conversation_id,workstream_id,source_seq,kind,disposition)
         values($1,$2,$3,$4,$5,$6,$7)
         on conflict (dedupe_key) do nothing returning dedupe_key`,
        [report.dedupeKey, projectId, conversationId, report.workstreamId, event.seq, report.kind, report.disposition],
      );
      if (!claimed) return { conversationId, stored: null };
      const stored = await this.store.appendChat(
        planningChatRef(conversationId, "pm"),
        null,
        PM_REPORT_EVENT,
        report as unknown as Record<string, unknown>,
        { db, actorId: "project-manager" },
      );
      await db.rows(`update planning_conversations set updated_at=now() where id=$1`, [conversationId]);
      return { conversationId, stored };
    });
    await this.advanceCursor(event.seq);
    const { conversationId, stored } = written;
    if (!stored) return { report, reported: false, conversationId };
    this.store.publishChat([stored]);
    this.store.bus.emit("message", { kind: "planning", projectId, conversationId } satisfies StreamMessage);
    return { report, reported: true, conversationId };
  }
}

/** Reused by reporting and explicit supervisor delegation. */
export async function ensurePmConversation(db: Db, projectId: string): Promise<Row> {
    const existing = await db.one<Row>(
      `select * from planning_conversations where project_id=$1 and kind='pm'
        order by updated_at desc, id limit 1`,
      [projectId],
    );
    if (existing) return existing;
    return (await db.one<Row>(
      `insert into planning_conversations(id,project_id,title,kind) values($1,$2,'Project manager','pm') returning *`,
      [newId("pconv"), projectId],
    ))!;
  }

