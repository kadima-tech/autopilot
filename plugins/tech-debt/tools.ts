import type { PluginTool } from "@autopilot/plugin-api";
import type { Db } from "../../apps/plugin-host/src/db";
import { DebtPriority, PRIORITY_RANK, type DebtItem } from "./model";
import { POST_MERGE_AGENT, SCANNER_AGENT } from "./ids";
import { getItem, listChecks, listItems, putItem } from "./store";
import { projectNode, type DebtTurnDeps } from "./turns";
import { startScan } from "./scan";

/** The planning conversations whose user messages are the user's answers. */
const PLANNING_SURFACES = ["planning", "breakout"];

const param = (name: string, type: "string" | "number" | "boolean" | "object" | "array", description: string, required = false) => ({ name, type, description, required });

/** The conversation's newest event, so a later user message is known to be an answer to what was asked. */
async function newestSeq(db: Db, conversationId: string): Promise<number> {
  const row = await db.one<{ seq: string | number | null }>(
    `select max(seq) as seq from events where chat_surface = any($1::text[]) and chat_id = $2`,
    [PLANNING_SURFACES, conversationId],
  );
  return Number(row?.seq ?? 0);
}

async function answeredSince(db: Db, conversationId: string, seq: number): Promise<boolean> {
  const row = await db.one<{ seq: string | number }>(
    `select seq from events where chat_surface = any($1::text[]) and chat_id = $2 and type = 'user.message' and seq > $3 limit 1`,
    [PLANNING_SURFACES, conversationId, seq],
  );
  return !!row;
}

function describe(item: DebtItem) {
  return {
    id: item.id,
    title: item.title,
    description: item.description,
    location: item.location,
    whyItMatters: item.whyItMatters,
    priority: item.priority,
    status: item.status,
    origin: item.origin,
    source: item.source,
    ...(item.ticketId ? { ticketId: item.ticketId } : {}),
    ...(item.workstreamId ? { workstreamId: item.workstreamId } : {}),
    ...(item.proposal ? { awaitingYourQuestionAnswer: !item.proposal.answeredAt, proposal: item.proposal } : {}),
  };
}

/** The ticket brief that solving an item starts from. */
export function debtTicketBrief(item: DebtItem): { title: string; objective: string } {
  const from = item.source.kind === "merge" ? `Found after merging ${item.source.title ?? "a change"}${item.source.url ? ` (${item.source.url})` : ""}.` : "Found by a codebase scan.";
  return {
    title: `Resolve technical debt: ${item.title}`.slice(0, 300),
    objective: [item.description, "", `Where: ${item.location}`, `Why it matters: ${item.whyItMatters}`, `Priority: ${item.priority}`, from].join("\n"),
  };
}

/**
 * What the Project Lead can do with the debt record. Reading and scanning are
 * free. Solving or prioritising an item is two steps: `ask` records the
 * question for the user, and `act` refuses until the user has sent a message
 * in that conversation after it was asked. Even then `act` starts nothing: a
 * solve hands back the ticket brief for `planning.action`, whose approval and
 * the project's autonomy and worker-start rules apply as usual.
 */
export function debtTools(deps: DebtTurnDeps & { db: Db }, now: () => string = () => new Date().toISOString()): PluginTool[] {
  const optedIn = async (projectId: string) =>
    !!(await projectNode(deps.db, projectId, POST_MERGE_AGENT)) || !!(await projectNode(deps.db, projectId, SCANNER_AGENT));
  const notAsked = { ok: false, error: "Only the planning conversation can ask the user; a worker run cannot." };
  return [
    {
      id: "list",
      name: "Read technical debt",
      description: "Read the project's technical debt record: each item's description, location, why it matters, priority and source, and the latest checks (a check that found nothing is recorded too).",
      usage: "Call it to see what debt is on record before proposing anything. Pass id for one item, or status (open, solving, done, dismissed) to filter.",
      permission: "debt:read",
      parameters: [param("id", "string", "One item's id."), param("status", "string", "open, solving, done or dismissed.")],
      roles: ["pm", "breakout"],
      available: ({ projectId }) => optedIn(projectId),
      async handler(input, context) {
        const args = (input ?? {}) as { id?: string; status?: string };
        const items = await listItems(context.storage, context.projectId);
        const picked = items.filter((item) => (args.id ? item.id === args.id : args.status ? item.status === args.status : true));
        const checks = (await listChecks(context.storage, context.projectId)).slice(0, 10);
        return { items: picked.map(describe), checks };
      },
    },
    {
      id: "scan",
      name: "Scan the codebase for technical debt",
      description: "Start a scanner agent that reads the project's repositories on its own, outside any ticket run, and records the debt it finds. Needs the project's Technical debt scan node. It reads and reports; it changes nothing.",
      usage: "Call it when the user wants the codebase checked for debt. Optional scope narrows it to an area. The findings appear in the debt record when the scan ends.",
      permission: "debt:scan",
      parameters: [param("scope", "string", "An area or path to focus on.")],
      roles: ["pm"],
      available: ({ projectId }) => projectNode(deps.db, projectId, SCANNER_AGENT).then(Boolean),
      async handler(input, context) {
        const node = await projectNode(deps.db, context.projectId, SCANNER_AGENT);
        if (!node) return { ok: false, error: "This project has not added the Technical debt scan node to its workflow." };
        const started = await startScan(deps, { projectId: context.projectId, scope: ((input ?? {}) as { scope?: string }).scope, node });
        return started.queued ? { ok: true, turnId: started.turnId, message: "The scan is queued; its findings will appear in the debt record." } : { ok: false, error: started.reason };
      },
    },
    {
      id: "ask",
      name: "Ask the user about a debt item",
      description: "Record that you are asking the user whether to solve a debt item (start a workstream for it) or to prioritise it. Nothing is started or changed by this call.",
      usage: "Call it, then put the question to the user in your reply and stop. Only after they answer, call autopilot.tech-debt.act. kind is solve or prioritise; for prioritise give the priority you propose.",
      permission: "debt:ask",
      parameters: [
        param("id", "string", "The debt item's id.", true),
        param("kind", "string", "solve or prioritise.", true),
        param("question", "string", "The question as you put it to the user.", true),
        param("priority", "string", "For prioritise: critical, high, medium or low."),
      ],
      roles: ["pm"],
      available: ({ projectId }) => optedIn(projectId),
      async handler(input, context) {
        const conversationId = context.conversationId;
        if (!conversationId) return notAsked;
        const args = (input ?? {}) as { id?: string; kind?: string; question?: string; priority?: string };
        const item = args.id ? await getItem(context.storage, context.projectId, args.id) : null;
        if (!item) return { ok: false, error: "That debt item does not exist." };
        if (args.kind !== "solve" && args.kind !== "prioritise") return { ok: false, error: "kind is solve or prioritise." };
        const priority = args.kind === "prioritise" ? DebtPriority.safeParse(args.priority) : null;
        if (priority && !priority.success) return { ok: false, error: "A prioritise question needs the priority you propose." };
        const at = now();
        await putItem(context.storage, {
          ...item,
          updatedAt: at,
          proposal: {
            kind: args.kind,
            question: (args.question ?? "").trim().slice(0, 1000),
            conversationId,
            askedAfterSeq: await newestSeq(deps.db, conversationId),
            askedAt: at,
            ...(priority?.success ? { priority: priority.data } : {}),
          },
        });
        return { ok: true, message: "Recorded. Ask the user now and wait for their answer; do not call act until they have replied." };
      },
    },
    {
      id: "act",
      name: "Act on a debt item the user answered",
      description: "Carry out what the user agreed to for a debt item: record the new priority, or mark the item as being solved and get the ticket brief to propose with planning.action. Refused until the user has answered in the conversation after the question. It starts no worker itself.",
      usage: "Call it after the user answered. answer is yes or no as they said it. For a yes to solving, take the returned brief to planning.action (create_task, then delegate), which asks for approval and follows the project's autonomy rules; pass ticketId or workstreamId here once they exist.",
      permission: "debt:act",
      parameters: [
        param("id", "string", "The debt item's id.", true),
        param("answer", "string", "yes or no, as the user answered.", true),
        param("ticketId", "string", "The ticket created for solving it."),
        param("workstreamId", "string", "The workstream started for solving it."),
      ],
      roles: ["pm"],
      available: ({ projectId }) => optedIn(projectId),
      async handler(input, context) {
        const conversationId = context.conversationId;
        if (!conversationId) return notAsked;
        const args = (input ?? {}) as { id?: string; answer?: string; ticketId?: string; workstreamId?: string };
        const item = args.id ? await getItem(context.storage, context.projectId, args.id) : null;
        if (!item) return { ok: false, error: "That debt item does not exist." };
        const proposal = item.proposal;
        if (!proposal || proposal.answeredAt) return { ok: false, error: "The user has not been asked about this item. Call ask first." };
        if (proposal.conversationId !== conversationId || !(await answeredSince(deps.db, conversationId, proposal.askedAfterSeq))) {
          return { ok: false, error: "The user has not answered yet. Put the question to them and wait; nothing was changed." };
        }
        const at = now();
        const done = { ...proposal, answeredAt: at };
        if (args.answer?.trim().toLowerCase() !== "yes") {
          await putItem(context.storage, { ...item, proposal: done, updatedAt: at });
          return { ok: true, message: "The user declined. The item is unchanged." };
        }
        if (proposal.kind === "prioritise") {
          const priority = proposal.priority ?? item.priority;
          await putItem(context.storage, { ...item, priority, proposal: done, updatedAt: at });
          return { ok: true, message: `Priority set to ${priority} (rank ${PRIORITY_RANK[priority] + 1} of 4).` };
        }
        await putItem(context.storage, {
          ...item,
          status: "solving",
          proposal: done,
          updatedAt: at,
          ...(args.ticketId ? { ticketId: args.ticketId } : {}),
          ...(args.workstreamId ? { workstreamId: args.workstreamId } : {}),
        });
        return {
          ok: true,
          message: "The user agreed. Propose the ticket with planning.action (create_task, then delegate); the project's autonomy and worker-start rules still apply, and nothing has been started.",
          brief: debtTicketBrief(item),
        };
      },
    },
  ];
}
