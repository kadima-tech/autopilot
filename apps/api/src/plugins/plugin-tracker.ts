import { ProjectTaskStatus } from "@autopilot/contracts";
import type { Db } from "../db";
import { newId } from "../domain/ids";
import { markIntegrationStatus, parseJson, redactConfig } from "../domain/project-integrations";
import type { TrackerDriver, TrackerSyncOptions, TrackerSyncSummary } from "../domain/trackers";

type Row = Record<string, any>;

const MAX_TICKETS = 500;

interface Ticket {
  id: string;
  identifier: string;
  title: string;
  description: string;
  status: ProjectTaskStatus;
  url: string | null;
}

/** What a plugin returned, checked: a plugin's output is data from outside the control plane. */
function tickets(value: unknown): Ticket[] {
  if (!Array.isArray(value)) throw new Error("The tracker did not return a list of tickets");
  return value.slice(0, MAX_TICKETS).flatMap((entry) => {
    const raw = (entry ?? {}) as Record<string, unknown>;
    const id = String(raw.id ?? "").trim().slice(0, 200);
    const title = String(raw.title ?? "").trim().slice(0, 500);
    if (!id || !title) return [];
    const status = ProjectTaskStatus.safeParse(raw.status);
    return [
      {
        id,
        identifier: String(raw.identifier ?? id).trim().slice(0, 200),
        title,
        description: String(raw.description ?? "").slice(0, 20_000),
        status: status.success ? status.data : "backlog",
        url: typeof raw.url === "string" && /^https?:\/\//.test(raw.url) ? raw.url.slice(0, 2000) : null,
      },
    ];
  });
}

/**
 * Bring a tracker's tickets onto a project's board: a card per ticket,
 * matched by the tracker's own id. A ticket seen before has its title,
 * description and link refreshed; a card is never deleted here, so a ticket
 * the tracker stops listing keeps its card and its history.
 *
 * The tracker's status is recorded as the card's external state, and the
 * card's column follows it only when it changes there. A card the user moved
 * on the board stays where it was put until the tracker itself moves on,
 * instead of being snapped back on every sync pass.
 */
async function importTickets(db: Db, projectId: string, provider: string, list: Ticket[]) {
  let imported = 0;
  let updated = 0;
  for (const ticket of list) {
    const existing = await db.one<Row>(
      `select id, title, objective, status, external_url, external_identifier, external_state_id
         from project_tasks
        where project_id = $1 and external_source = $2 and external_id = $3`,
      [projectId, provider, ticket.id],
    );
    if (!existing) {
      const order = await db.one<Row>(
        `select coalesce(max(sort_order), -1) + 1 as next from project_tasks where status = $1`,
        [ticket.status],
      );
      await db.rows(
        `insert into project_tasks
           (id, project_id, title, objective, status, sort_order,
            external_source, external_id, external_identifier, external_url, external_state_id, last_synced_at)
         values ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$5,now())`,
        [newId("ptask"), projectId, ticket.title, ticket.description, ticket.status, Number(order?.next ?? 0), provider, ticket.id, ticket.identifier, ticket.url],
      );
      imported += 1;
      continue;
    }
    // A card imported before the tracker's state was recorded adopts the
    // current one without moving: its column may be the user's choice.
    const remoteMoved = existing.external_state_id != null && existing.external_state_id !== ticket.status;
    const status = remoteMoved ? ticket.status : String(existing.status);
    const changed =
      existing.title !== ticket.title ||
      existing.objective !== ticket.description ||
      existing.status !== status ||
      existing.external_state_id !== ticket.status ||
      (existing.external_url ?? null) !== ticket.url ||
      existing.external_identifier !== ticket.identifier;
    if (!changed) continue;
    await db.rows(
      `update project_tasks
          set title = $2, objective = $3, status = $4, external_url = $5, external_identifier = $6,
              external_state_id = $7, last_synced_at = now(), updated_at = now()
        where id = $1 and status = $8`,
      [existing.id, ticket.title, ticket.description, status, ticket.url, ticket.identifier, ticket.status, existing.status],
    );
    updated += 1;
  }
  return { imported, updated };
}

/**
 * The tracker driver for a tracker an installed plugin provides.
 *
 * The plugin only lists tickets; everything that touches the board happens
 * here, in the control plane, with the plugin's answer treated as data. Such
 * a tracker imports: it does not claim tickets or push board changes back.
 */
export function pluginTrackerDriver(
  provider: string,
  label: string,
  list: (projectId: string, config: Record<string, unknown>) => Promise<unknown>,
): TrackerDriver<Record<string, unknown>> {
  const syncOne = async (db: Db, row: Row, notify?: () => void): Promise<TrackerSyncSummary & { imported: number; updated: number }> => {
    const projectId = String(row.project_id);
    const summary = { integrationId: String(row.id), projectId, provider, imported: 0, updated: 0, errors: [] as string[] };
    try {
      const config = parseJson(row.config) as Record<string, unknown>;
      const counts = await importTickets(db, projectId, provider, tickets(await list(projectId, config)));
      Object.assign(summary, counts);
      await markIntegrationStatus(db, summary.integrationId, { state: "ok", stats: counts }, { lastSyncedAt: true });
      if (counts.imported + counts.updated > 0) notify?.();
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      summary.errors.push(message);
      await markIntegrationStatus(db, summary.integrationId, { state: "error", message });
    }
    return summary;
  };

  return {
    provider,
    label,
    ticketNoun: `The ${label} ticket`,
    parseConfig: (value) => (value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : {}),
    configured: () => true,
    publicConfig: (config) => redactConfig(config),
    autoStart: () => true,
    claim: async () => ({ ok: true, claimed: false, required: false, error: null }),
    async syncProject(db, projectId, options: TrackerSyncOptions) {
      const rows = options.integrationId
        ? await db.rows<Row>(`select * from project_integrations where id = $1 and project_id = $2 and provider = $3`, [
            options.integrationId,
            projectId,
            provider,
          ])
        : await db.rows<Row>(
            `select * from project_integrations where project_id = $1 and provider = $2 and enabled = true order by created_at asc`,
            [projectId, provider],
          );
      const integrations = [];
      for (const row of rows) integrations.push(await syncOne(db, row, options.notify));
      return { integrations, errors: integrations.flatMap((entry) => entry.errors) };
    },
    async syncAll(db) {
      const rows = await db.rows<Row>(
        `select * from project_integrations where provider = $1 and enabled = true order by created_at asc`,
        [provider],
      );
      const errors: string[] = [];
      for (const row of rows) errors.push(...(await syncOne(db, row)).errors);
      return { integrations: rows.length, errors };
    },
  };
}
