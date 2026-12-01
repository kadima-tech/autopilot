/**
 * Initiatives: the PM's living account of one outcome above its tickets.
 *
 * One project-owned record per outcome composes what already exists: linked
 * tickets and follow-ups, checks, watched metrics, feature flags and cleanup
 * items. It walks four phases (implementation, verification, observation,
 * cleanup) and reads as done only when every required phase was completed
 * with evidence this module verified against the control plane's own records:
 *
 * - `run`: a run of this project that completed;
 * - `pr`: a workstream of this project whose pull request merged;
 * - `check`: a workstream of this project whose CI passed;
 * - `brief`: a workstream of this project with a completed worker report;
 * - `ticket`: a ticket of this project that is Done;
 * - `user`: a person's own attributed confirmation (never the PM).
 *
 * Anything else is refused with what is missing, so an unsupported "done"
 * claim never reaches the record. Ticket status stays the delivery truth: a
 * ticket item's state is read from its ticket on every read and never
 * written, and nothing here touches `project_tasks`. Every accepted change
 * is a row in `project_initiative_events` naming who made it and why.
 *
 * The PM's `autopilot planning initiative` tool and the user's
 * `initiative.edit` command both come through `applyInitiativeOperation`.
 */

import {
  INITIATIVE_ITEM_KIND_LABELS,
  INITIATIVE_LIMITS,
  INITIATIVE_PHASES,
  INITIATIVE_PHASE_LABELS,
  INITIATIVE_STATUS_LABELS,
  INITIATIVE_STATUS_TONES,
  initiativeItemPhase,
  initiativePhaseRequired,
  initiativeStatus,
  type InitiativeEvidenceInput,
  type InitiativeEvidenceKind,
  type InitiativeItemInput,
  type InitiativeItemKind,
  type InitiativeItemState,
  type InitiativeOperation,
  type InitiativePhase,
  type InitiativeStatus,
  type InitiativeTone,
} from "@autopilot/contracts";
import { toIso, type Db } from "../db";
import { newId } from "./ids";
import { parseStoredChange } from "./views";

type Row = Record<string, any>;

/** Who changed an initiative. The PM is attributed to its conversation. */
export interface InitiativeActor {
  kind: "pm" | "user";
  id: string | null;
  name: string;
  conversationId?: string | null;
}

/** A change the rules refuse; the message says what is missing. */
export class InitiativeRefusal extends Error {}

/** Evidence as it was verified and stored. */
export interface InitiativeEvidence {
  kind: InitiativeEvidenceKind;
  ref: string;
  /** What a reader sees: the source and, after a dot, what it shows. */
  label: string;
  note: string;
  url: string | null;
  verifiedAt: string;
  verifiedBy: string;
}

interface StoredItem {
  id: string;
  kind: InitiativeItemKind;
  title: string;
  owner: string;
  taskId: string | null;
  /** The manual state; a linked ticket's item reads its ticket instead. */
  state: InitiativeItemState;
  evidence: InitiativeEvidence[];
}

interface StoredPhase {
  evidence: InitiativeEvidence[];
  at: string;
  by: string;
}

export interface InitiativeItemView {
  id: string;
  kind: InitiativeItemKind;
  kindLabel: string;
  phase: InitiativePhase;
  title: string;
  owner: string;
  taskId: string | null;
  state: InitiativeItemState;
  /** For a linked ticket, its board status ("In review"); else the state. */
  stateLabel: string;
  tone: InitiativeTone;
  evidence: InitiativeEvidence[];
}

export interface InitiativePhaseView {
  phase: InitiativePhase;
  label: string;
  required: boolean;
  /** Completed with evidence, and none of its items has opened since. */
  done: boolean;
  evidence: InitiativeEvidence[];
  completedAt: string | null;
  completedBy: string | null;
  /** The items still keeping this phase open. */
  openItems: string[];
}

export interface InitiativeEventView {
  id: string;
  actorKind: "pm" | "user";
  actorName: string;
  operation: string;
  summary: string;
  evidence: InitiativeEvidence[];
  at: string;
}

export interface InitiativeView {
  id: string;
  title: string;
  summary: string;
  owner: string;
  status: InitiativeStatus;
  statusLabel: string;
  tone: InitiativeTone;
  /** One line on what is still open, for the row under the title. */
  headline: string;
  openItems: number;
  phases: InitiativePhaseView[];
  items: InitiativeItemView[];
  signedOff: { by: string; at: string; note: string } | null;
  /** Every piece of evidence the completed phases and items rest on. */
  proof: InitiativeEvidence[];
  /** The newest change, preferring one that linked evidence. */
  latest: InitiativeEventView | null;
  events: InitiativeEventView[];
  revision: number;
  updatedAt: string;
}

/** Board column names, for a ticket item's state. */
const TICKET_STATUS_LABELS: Record<string, string> = {
  backlog: "Backlog",
  planned: "Planned",
  in_progress: "In progress",
  in_review: "In review",
  done: "Done",
  cancelled: "Cancelled",
};

const ITEM_STATE_LABELS: Record<InitiativeItemState, string> = { open: "Open", watching: "Watching", active: "Active", done: "Done", cancelled: "Cancelled" };
const ITEM_STATE_TONES: Record<InitiativeItemState, InitiativeTone> = { open: "attention", watching: "info", active: "info", done: "good", cancelled: "info" };

/** Closed: done, or a linked ticket that was cancelled. Only done items prove anything. */
const closed = (item: { state: InitiativeItemState }) => item.state === "done" || item.state === "cancelled";

/** A linked ticket's board status as the item's state: Done is done, Cancelled is closed without delivery. */
function ticketItemState(status: unknown): InitiativeItemState {
  return status === "done" ? "done" : status === "cancelled" ? "cancelled" : "open";
}
const EVENTS_SHOWN = 30;

const linksTicket = (item: { kind: InitiativeItemKind; taskId: string | null }) => item.taskId !== null && (item.kind === "ticket" || item.kind === "follow_up");
const json = <T>(value: unknown, fallback: T): T => {
  if (value === null || value === undefined) return fallback;
  if (typeof value === "string") {
    try {
      return JSON.parse(value) as T;
    } catch {
      return fallback;
    }
  }
  return value as T;
};

/* ------------------------------------------------------------------ */
/* Evidence                                                             */
/* ------------------------------------------------------------------ */

async function workstreamInProject(db: Db, projectId: string, id: string): Promise<Row> {
  const row = await db.one<Row>(`select id, title, pr_status, ci_status from workstreams where id = $1 and project_id = $2`, [id, projectId]);
  if (!row) throw new InitiativeRefusal(`Workstream ${id} is not in this project, so it cannot be evidence.`);
  return row;
}

/**
 * Check one piece of claimed evidence against the control plane's records.
 * Returns what is stored, or refuses with what the record actually says.
 */
export async function verifyEvidence(db: Db, projectId: string, input: InitiativeEvidenceInput, actor: InitiativeActor): Promise<InitiativeEvidence> {
  const at = new Date().toISOString();
  const stored = (label: string, url: string | null = null): InitiativeEvidence => ({
    kind: input.kind,
    ref: input.ref,
    label: input.note ? `${label} · ${input.note}` : label,
    note: input.note,
    url,
    verifiedAt: at,
    verifiedBy: actor.name,
  });
  switch (input.kind) {
    case "run": {
      const run = await db.one<Row>(
        `select r.id, r.status, w.title from runs r join workstreams w on w.id = r.workstream_id where r.id = $1 and w.project_id = $2`,
        [input.ref, projectId],
      );
      if (!run) throw new InitiativeRefusal(`Run ${input.ref} is not in this project, so it cannot be evidence.`);
      if (run.status !== "completed") throw new InitiativeRefusal(`Run ${input.ref} has not completed (it is ${run.status}), so it does not show this yet.`);
      return stored(`Run ${run.id} · ${run.title}`);
    }
    case "pr": {
      const ws = await workstreamInProject(db, projectId, input.ref);
      const change = parseStoredChange(ws.pr_status);
      if (!change) throw new InitiativeRefusal(`"${ws.title}" has no pull request, so there is no merge to show.`);
      if (!change.merged) throw new InitiativeRefusal(`PR #${change.number} for "${ws.title}" has not merged (it is ${change.state}).`);
      return stored(`PR #${change.number}`, change.url ?? null);
    }
    case "check": {
      const ws = await workstreamInProject(db, projectId, input.ref);
      const ci = json<Row>(ws.ci_status, {});
      if (ci.state !== "ok" || ci.status !== "passed") {
        throw new InitiativeRefusal(`CI on "${ws.title}" has not passed (${ci.status ?? (ci.state ? `could not be read: ${ci.state}` : "nothing has run")}).`);
      }
      return stored(`Checks passed · ${ws.title}`);
    }
    case "brief": {
      const ws = await workstreamInProject(db, projectId, input.ref);
      const report = await db.one<Row>(`select 1 from pm_reports where project_id = $1 and workstream_id = $2 and kind = 'completed' limit 1`, [projectId, ws.id]);
      if (!report) throw new InitiativeRefusal(`"${ws.title}" has no completed worker report to point at.`);
      return stored(`Worker report · ${ws.title}`);
    }
    case "ticket": {
      const task = await db.one<Row>(`select title, status from project_tasks where id = $1 and project_id = $2`, [input.ref, projectId]);
      if (!task) throw new InitiativeRefusal(`Ticket ${input.ref} is not in this project.`);
      if (task.status !== "done") {
        throw new InitiativeRefusal(`"${task.title}" is ${TICKET_STATUS_LABELS[task.status] ?? task.status}, not Done; its status is the delivery truth.`);
      }
      return stored(`Ticket · ${task.title}`);
    }
    case "user": {
      if (actor.kind !== "user") {
        throw new InitiativeRefusal("Only a person can confirm something themselves. Link a run, PR, check, brief or Done ticket instead.");
      }
      // The confirmation is the claim itself, so the label is not suffixed again.
      return { ...stored(""), label: `${actor.name} confirmed · ${input.note || input.ref}` };
    }
  }
}

/* ------------------------------------------------------------------ */
/* Read model                                                           */
/* ------------------------------------------------------------------ */

async function ticketsFor(db: Db, projectId: string, rows: Row[]): Promise<Map<string, Row>> {
  const ids = [...new Set(rows.flatMap((row) => json<StoredItem[]>(row.items, []).map((item) => item.taskId).filter((id): id is string => !!id)))];
  if (ids.length === 0) return new Map();
  const tasks = await db.rows<Row>(`select id, title, status from project_tasks where project_id = $1 and id = any($2::text[])`, [projectId, ids]);
  return new Map(tasks.map((task) => [String(task.id), task]));
}

function itemView(item: StoredItem, tickets: Map<string, Row>): InitiativeItemView {
  const ticket = linksTicket(item) ? tickets.get(item.taskId!) : undefined;
  // A linked ticket is done only when the board says so, whatever was claimed.
  const state: InitiativeItemState = linksTicket(item) ? ticketItemState(ticket?.status) : item.state;
  const stateLabel = linksTicket(item)
    ? ticket ? TICKET_STATUS_LABELS[ticket.status] ?? String(ticket.status) : "Ticket missing"
    : ITEM_STATE_LABELS[state];
  return {
    id: item.id,
    kind: item.kind,
    kindLabel: INITIATIVE_ITEM_KIND_LABELS[item.kind],
    phase: initiativeItemPhase(item.kind),
    title: ticket?.title ? String(ticket.title) : item.title,
    owner: item.owner,
    taskId: item.taskId,
    state,
    stateLabel,
    tone: ITEM_STATE_TONES[state],
    evidence: item.evidence ?? [],
  };
}

function eventView(row: Row): InitiativeEventView {
  return {
    id: String(row.id),
    actorKind: row.actor_kind === "user" ? "user" : "pm",
    actorName: String(row.actor_name),
    operation: String(row.operation),
    summary: String(row.summary),
    evidence: json<InitiativeEvidence[]>(row.evidence, []),
    at: toIso(row.created_at)!,
  };
}

function initiativeView(row: Row, tickets: Map<string, Row>, events: Row[]): InitiativeView {
  const items = json<StoredItem[]>(row.items, []).map((item) => itemView(item, tickets));
  const stored = json<Partial<Record<InitiativePhase, StoredPhase>>>(row.phases, {});
  const phases: InitiativePhaseView[] = INITIATIVE_PHASES.map((phase) => {
    const own = items.filter((item) => item.phase === phase);
    const open = own.filter((item) => !closed(item));
    const completed = stored[phase];
    return {
      phase,
      label: INITIATIVE_PHASE_LABELS[phase],
      required: initiativePhaseRequired(phase, own.length, !!completed),
      done: !!completed && open.length === 0,
      evidence: completed?.evidence ?? [],
      completedAt: completed?.at ?? null,
      completedBy: completed?.by ?? null,
      openItems: open.map((item) => item.title),
    };
  });
  const signedOff = json<InitiativeView["signedOff"]>(row.signed_off, null);
  const status = initiativeStatus(phases, !!signedOff);
  const openItems = items.filter((item) => !closed(item));
  const firstOpen = INITIATIVE_PHASES.flatMap((phase) => openItems.filter((item) => item.phase === phase))[0];
  const firstPhase = phases.find((phase) => phase.required && !phase.done);
  const headline =
    String(row.summary || "") ||
    (firstOpen ? firstOpen.title : firstPhase ? `${firstPhase.label} needs evidence` : INITIATIVE_STATUS_LABELS[status]);
  const seen = new Set<string>();
  const proof = [...phases.flatMap((phase) => (phase.done ? phase.evidence : [])), ...items.flatMap((item) => (item.state === "done" ? item.evidence : []))].filter(
    (evidence) => {
      const key = `${evidence.kind}:${evidence.ref}:${evidence.note}`;
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    },
  );
  const history = events.map(eventView);
  return {
    id: String(row.id),
    title: String(row.title),
    summary: String(row.summary ?? ""),
    owner: String(row.owner ?? ""),
    status,
    statusLabel: INITIATIVE_STATUS_LABELS[status],
    tone: INITIATIVE_STATUS_TONES[status],
    headline,
    openItems: openItems.length,
    phases,
    items,
    signedOff,
    proof,
    latest: history.find((event) => event.evidence.length > 0) ?? history[0] ?? null,
    events: history,
    revision: Number(row.revision),
    updatedAt: toIso(row.updated_at)!,
  };
}

/** Every initiative of a project: open ones first, then the recently signed off. */
export async function listInitiatives(db: Db, projectId: string): Promise<InitiativeView[]> {
  const rows = await db.rows<Row>(
    `select * from project_initiatives where project_id = $1 order by (signed_off is not null), updated_at desc limit 200`,
    [projectId],
  );
  if (rows.length === 0) return [];
  const tickets = await ticketsFor(db, projectId, rows);
  const events = await db.rows<Row>(
    `select * from (select e.*, row_number() over (partition by initiative_id order by created_at desc, id desc) as n
       from project_initiative_events e where project_id = $1) ranked where n <= $2 order by created_at desc, id desc`,
    [projectId, EVENTS_SHOWN],
  );
  return rows.map((row) => initiativeView(row, tickets, events.filter((event) => event.initiative_id === row.id)));
}

export async function getInitiative(db: Db, projectId: string, id: string): Promise<InitiativeView | null> {
  return (await listInitiatives(db, projectId)).find((initiative) => initiative.id === id) ?? null;
}

/**
 * What the PM's context and brief carry: each open initiative whole enough to
 * reason about, and the signed-off ones only counted. The panel and the PM
 * read the same record, so their accounts agree.
 */
export function initiativesForContext(initiatives: InitiativeView[]) {
  const open = initiatives.filter((initiative) => initiative.status !== "signed_off");
  return {
    open: open.map((initiative) => ({
      id: initiative.id,
      title: initiative.title,
      owner: initiative.owner || undefined,
      status: initiative.statusLabel,
      headline: initiative.headline,
      phases: initiative.phases
        .filter((phase) => phase.required)
        .map((phase) => ({ phase: phase.phase, done: phase.done, evidence: phase.evidence.map((evidence) => evidence.label), openItems: phase.openItems })),
      items: initiative.items.map((item) => ({ id: item.id, kind: item.kind, title: item.title, owner: item.owner || undefined, state: item.stateLabel, taskId: item.taskId ?? undefined })),
    })),
    signedOff: initiatives.length - open.length,
  };
}

/* ------------------------------------------------------------------ */
/* Changes                                                              */
/* ------------------------------------------------------------------ */

async function resolveItem(db: Db, projectId: string, input: InitiativeItemInput): Promise<StoredItem> {
  let title = input.title?.trim() ?? "";
  if (input.taskId) {
    if (input.kind !== "ticket" && input.kind !== "follow_up") throw new InitiativeRefusal(`A ${INITIATIVE_ITEM_KIND_LABELS[input.kind].toLowerCase()} item does not link a ticket.`);
    const task = await db.one<Row>(`select title from project_tasks where id = $1 and project_id = $2`, [input.taskId, projectId]);
    if (!task) throw new InitiativeRefusal(`Ticket ${input.taskId} is not in this project.`);
    title ||= String(task.title);
    if (input.state) throw new InitiativeRefusal("A linked ticket's state is its ticket status; change the ticket, not the initiative.");
  } else if (input.kind === "ticket") {
    throw new InitiativeRefusal("A ticket item needs the taskId of an existing ticket.");
  }
  if (!title) throw new InitiativeRefusal(`A ${INITIATIVE_ITEM_KIND_LABELS[input.kind].toLowerCase()} item needs a title.`);
  return {
    id: newId("item"),
    kind: input.kind,
    title: title.slice(0, INITIATIVE_LIMITS.title),
    owner: input.owner ?? "",
    taskId: input.taskId ?? null,
    state: input.state ?? (input.kind === "flag" ? "active" : input.kind === "watch" ? "watching" : "open"),
    evidence: [],
  };
}

function findItem(items: StoredItem[], itemId: string): StoredItem {
  const item = items.find((candidate) => candidate.id === itemId);
  if (!item) throw new InitiativeRefusal(`Item ${itemId} is not on this initiative.`);
  return item;
}

function oneTarget(change: { itemId?: string; phase?: InitiativePhase }): void {
  if (!!change.itemId === !!change.phase) throw new InitiativeRefusal("Name exactly one of itemId and phase.");
}

export interface InitiativeChangeResult {
  initiative: InitiativeView;
  message: string;
  /** True when a repeated create returned the initiative already made. */
  duplicate: boolean;
}

/**
 * Apply one change under the rules above, in one transaction, and record it.
 * Throws `InitiativeRefusal` for a change the rules do not allow.
 */
export async function applyInitiativeOperation(db: Db, projectId: string, change: InitiativeOperation, actor: InitiativeActor): Promise<InitiativeChangeResult> {
  let duplicate = false;
  const { id, summary, evidence } = await db.tx(async (tx) => {
    const record = async (initiativeId: string, text: string, linked: InitiativeEvidence[] = []) => {
      await tx.rows(
        `insert into project_initiative_events(id, initiative_id, project_id, actor_kind, actor_id, actor_name, conversation_id, operation, summary, evidence)
         values ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10::jsonb)`,
        [newId("ievt"), initiativeId, projectId, actor.kind, actor.id, actor.name, actor.conversationId ?? null, change.operation, text, JSON.stringify(linked)],
      );
      return { id: initiativeId, summary: text, evidence: linked };
    };

    if (change.operation === "create") {
      if (change.requestKey) {
        const existing = await tx.one<Row>(`select id from project_initiatives where project_id = $1 and request_key = $2`, [projectId, change.requestKey]);
        if (existing) {
          duplicate = true;
          return { id: String(existing.id), summary: "Already created", evidence: [] };
        }
      }
      const items: StoredItem[] = [];
      for (const input of change.items) items.push(await resolveItem(tx, projectId, input));
      const initiativeId = newId("init");
      await tx.rows(
        `insert into project_initiatives(id, project_id, title, summary, owner, items, request_key) values ($1,$2,$3,$4,$5,$6::jsonb,$7)`,
        [initiativeId, projectId, change.title, change.summary, change.owner, JSON.stringify(items), change.requestKey ?? null],
      );
      return record(initiativeId, `Started tracking "${change.title}" with ${items.length} item${items.length === 1 ? "" : "s"}`);
    }

    const row = await tx.one<Row>(`select * from project_initiatives where id = $1 and project_id = $2 for update`, [change.initiativeId, projectId]);
    if (!row) throw new InitiativeRefusal(`Initiative ${change.initiativeId} is not in this project.`);
    const items = json<StoredItem[]>(row.items, []);
    const phases = json<Partial<Record<InitiativePhase, StoredPhase>>>(row.phases, {});
    const signedOff = json<Row | null>(row.signed_off, null);
    if (signedOff && change.operation !== "reopen") {
      throw new InitiativeRefusal(`"${row.title}" was signed off by ${signedOff.by}. Reopen it before changing it.`);
    }
    const save = async (fields: { title?: string; summary?: string; owner?: string; clearSignOff?: boolean; signOff?: Row }) => {
      await tx.rows(
        `update project_initiatives set title = $2, summary = $3, owner = $4, items = $5::jsonb, phases = $6::jsonb,
           signed_off = $7::jsonb, revision = revision + 1, updated_at = now() where id = $1`,
        [
          row.id,
          fields.title ?? row.title,
          fields.summary ?? row.summary,
          fields.owner ?? row.owner,
          JSON.stringify(items),
          JSON.stringify(phases),
          fields.signOff ? JSON.stringify(fields.signOff) : fields.clearSignOff ? null : row.signed_off ? JSON.stringify(signedOff) : null,
        ],
      );
    };

    switch (change.operation) {
      case "update": {
        await save({ title: change.title, summary: change.summary, owner: change.owner });
        const what = [change.title !== undefined && "title", change.summary !== undefined && "summary", change.owner !== undefined && "owner"].filter(Boolean);
        return record(String(row.id), `Changed the ${what.join(", ") || "nothing"}`);
      }
      case "add_item": {
        if (items.length >= INITIATIVE_LIMITS.items) throw new InitiativeRefusal(`An initiative holds at most ${INITIATIVE_LIMITS.items} items.`);
        const item = await resolveItem(tx, projectId, change.item);
        items.push(item);
        await save({});
        return record(String(row.id), `Added ${item.kind.replace("_", "-")} "${item.title}"`);
      }
      case "update_item": {
        const item = findItem(items, change.itemId);
        if (change.state !== undefined) {
          if (linksTicket(item)) throw new InitiativeRefusal("A linked ticket's state is its ticket status; change the ticket, not the initiative.");
          item.state = change.state;
          item.evidence = [];
        }
        if (change.title !== undefined) item.title = change.title;
        if (change.owner !== undefined) item.owner = change.owner;
        await save({});
        return record(String(row.id), `Updated "${item.title}"${change.state ? ` to ${ITEM_STATE_LABELS[change.state]}` : ""}`);
      }
      case "remove_item": {
        const item = findItem(items, change.itemId);
        items.splice(items.indexOf(item), 1);
        await save({});
        return record(String(row.id), `Removed "${item.title}": ${change.reason}`);
      }
      case "complete": {
        oneTarget(change);
        const verified: InitiativeEvidence[] = [];
        if (change.itemId) {
          const item = findItem(items, change.itemId);
          if (linksTicket(item)) {
            throw new InitiativeRefusal(`"${item.title}" is done when its ticket is Done; ticket status is the delivery truth and the initiative never sets it.`);
          }
          for (const input of change.evidence) verified.push(await verifyEvidence(tx, projectId, input, actor));
          item.state = "done";
          item.evidence = verified;
          await save({});
          return record(String(row.id), `Checked off "${item.title}"`, verified);
        }
        const phase = change.phase!;
        const tickets = await ticketsFor(tx, projectId, [{ items }]);
        const open = items.map((item) => itemView(item, tickets)).filter((item) => item.phase === phase && !closed(item));
        if (open.length > 0) {
          throw new InitiativeRefusal(
            `${INITIATIVE_PHASE_LABELS[phase]} is not complete: ${open.map((item) => `"${item.title}" is ${item.stateLabel}`).join(", ")}. It stays open until each is done.`,
          );
        }
        for (const input of change.evidence) verified.push(await verifyEvidence(tx, projectId, input, actor));
        phases[phase] = { evidence: verified, at: new Date().toISOString(), by: actor.name };
        await save({});
        return record(String(row.id), `Completed ${INITIATIVE_PHASE_LABELS[phase].toLowerCase()}`, verified);
      }
      case "reopen": {
        oneTarget(change);
        if (change.itemId) {
          const item = findItem(items, change.itemId);
          if (linksTicket(item)) throw new InitiativeRefusal("A linked ticket reopens on the board, not here.");
          item.state = item.kind === "flag" ? "active" : item.kind === "watch" ? "watching" : "open";
          item.evidence = [];
          await save({ clearSignOff: true });
          return record(String(row.id), `Reopened "${item.title}": ${change.reason}`);
        }
        delete phases[change.phase!];
        await save({ clearSignOff: true });
        return record(String(row.id), `Reopened ${INITIATIVE_PHASE_LABELS[change.phase!].toLowerCase()}: ${change.reason}`);
      }
      case "sign_off": {
        if (actor.kind !== "user") throw new InitiativeRefusal("Only a person signs off an initiative. Tell the user it is ready for sign-off instead.");
        const tickets = await ticketsFor(tx, projectId, [{ items }]);
        const view = initiativeView({ ...row, items, phases, signed_off: null }, tickets, []);
        if (view.status !== "ready") {
          const open = view.phases.filter((phase) => phase.required && !phase.done).map((phase) => phase.label.toLowerCase());
          throw new InitiativeRefusal(`"${row.title}" is not ready for sign-off: ${open.join(", ")} ${open.length === 1 ? "is" : "are"} still open.`);
        }
        await save({ signOff: { by: actor.name, at: new Date().toISOString(), note: change.note } });
        return record(String(row.id), `${actor.name} signed off${change.note ? `: ${change.note}` : ""}`, view.proof);
      }
    }
  });
  const initiative = await getInitiative(db, projectId, id);
  return {
    initiative: initiative!,
    duplicate,
    message: duplicate
      ? `"${initiative!.title}" already exists for this request; nothing new was created.`
      : `${summary}. "${initiative!.title}" is now ${initiative!.statusLabel.toLowerCase()}${evidence.length ? `, with ${evidence.map((entry) => entry.label).join("; ")}` : ""}.`,
  };
}
