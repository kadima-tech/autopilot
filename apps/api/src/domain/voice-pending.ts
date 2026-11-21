import { VoiceTargetSchema, voiceScreenProblem, voiceScreens, voiceSentence, type VoiceScreen, type VoiceTarget } from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { ChatError } from "./chat/engine";
import { loadWorkspace } from "./workspace";

type Row = Record<string, any>;

export type VoicePendingKind = "approval" | "decision" | "refinement" | "configuration" | "attention";

/** One thing waiting on the user, with where it lives and a sentence that names it. */
export interface VoicePendingItem {
  kind: VoicePendingKind;
  target: VoiceTarget;
  description: string;
  projectId: string;
  projectName: string;
  createdAt: string;
}

/** Text on one line, cut to what is comfortable to hear. */
export const clip = (text: unknown, max = 160) => {
  const flat = String(text ?? "").replace(/\s+/g, " ").trim();
  return flat.length > max ? `${flat.slice(0, max - 1)}…` : flat;
};

/** A ticket as it is said aloud: its tracker identifier when it has one, then its title. */
export function spokenTicket(task: { external_identifier?: unknown; title?: unknown }): string {
  const identifier = String(task.external_identifier ?? "").trim();
  return `${identifier ? `${identifier}, ` : ""}"${clip(task.title, 100)}"`;
}

function approvalDescription(row: Row): string {
  const scope = row.scope && typeof row.scope === "object" ? row.scope : {};
  const where = `workstream "${clip(row.workstream_title, 100)}" in ${row.project_name}`;
  if (row.action === "tool") return `The agent on ${where} asks to run ${clip(scope.rule ?? scope.tool ?? "a tool", 80)}.`;
  if (row.action === "execute") return `Starting ${where} is waiting for approval.`;
  return `A ${row.action} approval is waiting on ${where}.`;
}

function actionDescription(row: Row): string {
  const action = row.action && typeof row.action === "object" ? row.action : {};
  const ticket = row.task_title ? spokenTicket({ external_identifier: row.task_identifier, title: row.task_title }) : "a ticket";
  const what =
    action.kind === "create_task" ? `create the ticket "${clip(action.title, 100)}"`
    : action.kind === "update_task" ? `update ${ticket}`
    : action.kind === "delegate" ? `start a worker on ${ticket}`
    : action.kind === "decide_discovery" ? `resolve the open discovery on ${ticket}`
    : action.kind === "refine_note" ? `turn a note into the ticket "${clip(action.title, 100)}"`
    : String(action.kind ?? "make a change").replaceAll("_", " ");
  const reason = clip(row.reason, 120);
  return `The project manager of ${row.project_name} proposes to ${what}${reason ? `: ${reason}` : "."}`;
}

const approvalRows = (where: string) => `select a.id,a.action,a.scope,a.requested_at,w.id as workstream_id,w.title as workstream_title,w.project_id,p.name as project_name
  from approvals a join workstreams w on w.id=a.workstream_id join projects p on p.id=w.project_id
  where ${where}`;
const actionRows = (where: string) => `select a.id,a.conversation_id,a.action,a.reason,a.created_at,c.project_id,p.name as project_name,
    t.title as task_title,t.external_identifier as task_identifier
  from planning_actions a join planning_conversations c on c.id=a.conversation_id join projects p on p.id=c.project_id
  left join project_tasks t on t.id=a.action->>'taskId' and t.project_id=c.project_id
  where ${where}`;

const approvalItem = (row: Row): VoicePendingItem => ({
  kind: "approval", description: approvalDescription(row),
  target: { kind: "approval", projectId: String(row.project_id), workstreamId: String(row.workstream_id), approvalId: String(row.id) },
  projectId: String(row.project_id), projectName: String(row.project_name), createdAt: toIso(row.requested_at)!,
});
const actionItem = (row: Row): VoicePendingItem => ({
  kind: row.action?.kind === "refine_note" ? "refinement" : "decision", description: actionDescription(row),
  target: { kind: "decision", projectId: String(row.project_id), conversationId: String(row.conversation_id), actionId: String(row.id) },
  projectId: String(row.project_id), projectName: String(row.project_name), createdAt: toIso(row.created_at)!,
});

/**
 * Everything waiting on the user, newest first: approvals, PM proposals,
 * requested configuration and unresolved workstream attention. A configuration
 * request is named and never carries a value.
 */
export async function listVoicePending(db: Db, projectId?: string): Promise<VoicePendingItem[]> {
  const scope = projectId ? [projectId] : [];
  const only = (column: string) => (projectId ? ` and ${column}=$1` : "");
  const approvals = await db.rows<Row>(approvalRows(`a.status='pending' and not w.archived${only("w.project_id")}`), scope);
  const actions = await db.rows<Row>(actionRows(`a.status='pending'${only("c.project_id")}`), scope);
  const configuration = await db.rows<Row>(
    `select r.name,r.purpose,r.required,r.created_at,r.project_id,p.name as project_name
       from configuration_requests r join projects p on p.id=r.project_id where r.status='pending'${only("r.project_id")}`, scope);
  // An approval's attention item is the approval above; the rest are blocked, failed or undecided work.
  const attention = await db.rows<Row>(
    `select a.kind,a.title,a.detail,a.created_at,w.id as workstream_id,w.title as workstream_title,w.project_id,p.name as project_name,
        (select e.payload from pm_reports r join events e on e.chat_surface='planning' and e.chat_id=r.conversation_id
            and e.type='pm.report' and e.payload->>'dedupeKey'=r.dedupe_key
          where r.workstream_id=w.id and e.payload->>'attentionKey'=a.dedupe_key order by e.seq desc limit 1) as report
       from attention_items a join workstreams w on w.id=a.workstream_id join projects p on p.id=w.project_id
      where a.approval_id is null and not w.archived${only("w.project_id")}`, scope);
  const items: VoicePendingItem[] = [
    ...approvals.map(approvalItem),
    ...actions.map(actionItem),
    ...configuration.map((row): VoicePendingItem => ({
      kind: "configuration",
      description: `${row.project_name} needs the ${row.required ? "required " : ""}setting ${row.name}${row.purpose ? ` for ${clip(row.purpose, 100)}` : ""}. It has to be entered in the app, not spoken.`,
      target: { kind: "settings", projectId: String(row.project_id) },
      projectId: String(row.project_id), projectName: String(row.project_name), createdAt: toIso(row.created_at)!,
    })),
    ...attention.map((row): VoicePendingItem => ({
      kind: "attention",
      description: row.report?.kind
        ? `Workstream "${clip(row.workstream_title, 100)}" in ${row.project_name} is ${String(row.report.kind).replaceAll("_", " ")}: ${clip(row.report.text ?? (row.detail || row.title))}`
        : voiceSentence("attention", { workstream: clip(row.workstream_title, 100), project: String(row.project_name), kind: String(row.kind), detail: clip(row.detail || row.title) }),
      target: { kind: "workstream", projectId: String(row.project_id), workstreamId: String(row.workstream_id) },
      projectId: String(row.project_id), projectName: String(row.project_name), createdAt: toIso(row.created_at)!,
    })),
  ];
  return items.sort((a, b) => b.createdAt.localeCompare(a.createdAt));
}

/** The views voice can open: those of the layout `GET /api/workspace` serves. */
export async function loadVoiceScreens(db: Db): Promise<VoiceScreen[]> {
  return voiceScreens(await loadWorkspace(db));
}

/**
 * Check that a target's ids exist and belong together, and fill in the parent
 * project a client may leave out. Throws ChatError (400 or 404) otherwise.
 */
export async function resolveVoiceTarget(db: Db, input: unknown): Promise<VoiceTarget> {
  const parsed = VoiceTargetSchema.safeParse(input);
  if (!parsed.success) throw new ChatError(parsed.error.issues[0]?.message ?? "Invalid target");
  const target = parsed.data;
  const missing = (what: string) => new ChatError(`${what} not found`, 404);
  const project = async (id: string) => {
    if (!(await db.one(`select id from projects where id=$1`, [id]))) throw missing("Project");
  };
  switch (target.kind) {
    case "needs-you":
    case "head-of-product":
      return { kind: target.kind };
    case "settings-section":
      return { kind: target.kind, section: target.section };
    case "view": {
      const problem = voiceScreenProblem(await loadVoiceScreens(db), target);
      if (problem) throw new ChatError(problem, 404);
      if (target.projectId) await project(target.projectId);
      return { kind: target.kind, screen: target.screen, ...(target.tab ? { tab: target.tab } : {}), ...(target.projectId ? { projectId: target.projectId } : {}) };
    }
    case "settings":
    case "project":
    case "board":
    case "notes":
      if (target.projectId) await project(target.projectId);
      return { kind: target.kind, ...(target.projectId ? { projectId: target.projectId } : {}) };
    case "task":
    case "design": {
      const task = await db.one<Row>(`select id from project_tasks where id=$1 and project_id=$2`, [target.taskId, target.projectId]);
      if (!task) throw missing("Ticket");
      return { kind: target.kind, projectId: target.projectId, taskId: target.taskId };
    }
    case "workstream": {
      const workstream = await db.one<Row>(`select project_id from workstreams where id=$1`, [target.workstreamId]);
      if (!workstream || (target.projectId && target.projectId !== workstream.project_id)) throw missing("Workstream");
      return { kind: target.kind, projectId: String(workstream.project_id), workstreamId: target.workstreamId };
    }
    case "decision": {
      const action = await db.one<Row>(
        `select a.id from planning_actions a join planning_conversations c on c.id=a.conversation_id
          where a.id=$1 and c.id=$2 and c.project_id=$3`, [target.actionId, target.conversationId, target.projectId]);
      if (!action) throw missing("Decision");
      return { kind: target.kind, projectId: target.projectId, conversationId: target.conversationId, actionId: target.actionId };
    }
    case "approval": {
      const approval = await db.one<Row>(
        `select w.project_id from approvals a join workstreams w on w.id=a.workstream_id where a.id=$1 and w.id=$2`,
        [target.approvalId, target.workstreamId]);
      if (!approval || (target.projectId && target.projectId !== approval.project_id)) throw missing("Approval");
      return { kind: target.kind, projectId: String(approval.project_id), workstreamId: target.workstreamId, approvalId: target.approvalId };
    }
  }
}

/** One sentence naming a resolved target: for an approval or a decision, the sentence the pending list gives it. */
export async function describeVoiceTarget(db: Db, target: VoiceTarget): Promise<string> {
  const projectName = async () =>
    target.projectId ? String((await db.one<Row>(`select name from projects where id=$1`, [target.projectId]))?.name ?? "a project") : "";
  switch (target.kind) {
    case "approval": {
      const row = await db.one<Row>(approvalRows("a.id=$1"), [target.approvalId]);
      return row ? approvalDescription(row) : "An approval.";
    }
    case "decision": {
      const row = await db.one<Row>(actionRows("a.id=$1"), [target.actionId]);
      return row ? actionDescription(row) : "A proposed decision.";
    }
    case "task":
    case "design": {
      const task = await db.one<Row>(`select title,external_identifier,status from project_tasks where id=$1`, [target.taskId]);
      const said = voiceSentence("task", { ticket: spokenTicket(task ?? {}), project: await projectName(), status: String(task?.status ?? "unknown").replaceAll("_", " ") });
      return target.kind === "design" ? said.replace("The ticket", "The design for ticket") : said;
    }
    case "workstream": {
      const workstream = await db.one<Row>(`select title,status from workstreams where id=$1`, [target.workstreamId]);
      return `Workstream "${clip(workstream?.title, 100)}" in ${await projectName()}, status ${String(workstream?.status ?? "unknown").replaceAll("_", " ")}.`;
    }
    case "project":
    case "board":
    case "notes":
      return voiceSentence(target.kind, { project: await projectName() });
    case "head-of-product":
      return voiceSentence(target.kind);
    case "settings-section":
      return voiceSentence(target.kind, { section: clip(target.section, 40) });
    case "view":
      return target.tab ? `The ${clip(target.tab, 40)} tab of the ${clip(target.screen, 40)} view.` : `The ${clip(target.screen, 40)} view.`;
    case "settings":
      return target.projectId ? `The settings of ${await projectName()}.` : voiceSentence("settings");
    case "needs-you":
      return "The list of everything waiting on the user.";
  }
}
