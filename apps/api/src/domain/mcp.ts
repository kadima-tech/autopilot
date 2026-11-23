import { createHash } from "node:crypto";
import { z } from "zod";
import {
  parseCommand,
  MAX_PROJECT_NOTE_BODY,
  MAX_PROJECT_NOTE_TITLE,
  type McpScope,
  type ProjectNoteSummary,
  type ProjectTaskSummary,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { newId } from "./ids";
import { McpRefusal, recordMcpCall, requireMcpScope, authenticateMcpToken, scopesOf, setMcpGrant } from "./mcp-access";
import { isLocalPath } from "./project-vault";
import { getProjectNoteView, listProjectNoteViews, projectNoteTitle } from "./project-notes";
import { getProjectTaskView, listProjectTaskViews } from "./project-tasks";
import { loadProjectView } from "./views";
import type { EventStore } from "./store";
import type { PlanningService } from "./planning";
import type { CommandService } from "./commands";

type Row = Record<string, any>;

const ACTIVE_WORKSTREAM_STATUSES = [
  "queued",
  "running",
  "in_progress",
  "needs_action",
  "ready_for_review",
  "ready_to_merge",
] as const;

/**
 * Secrets can only reach a message by accident (a lower layer including a
 * value it should not). Redact at the boundary so neither a tool error nor an
 * audit row can become a token store.
 */
export function redactMcpText(value: string): string {
  return String(value ?? "")
    .replace(/apmcp_[A-Za-z0-9_-]+/g, "[redacted MCP token]")
    .replace(/Bearer\s+\S+/gi, "Bearer [redacted]")
    .replace(/(token|secret|api[_-]?key)\s*[:=]\s*\S+/gi, "$1=[redacted]");
}

const listProjectsInput = z.object({}).default({});
const readProjectInput = z.object({ projectId: z.string().trim().min(1).max(120) });
const listTicketsInput = z.object({
  projectId: z.string().trim().min(1).max(120),
  status: z.string().trim().max(40).optional(),
  limit: z.number().int().min(1).max(200).default(100),
});
const readTicketInput = z.object({ taskId: z.string().trim().min(1).max(120) });
const noteStateFlags = {
  /** Explicit every call: promoted notes (including those archived after promotion). */
  includePromoted: z.boolean().default(false),
  /** Explicit every call: dismissed notes. */
  includeDismissed: z.boolean().default(false),
};
const listNotesInput = z.object({
  projectId: z.string().trim().min(1).max(120),
  limit: z.number().int().min(1).max(200).default(100),
  ...noteStateFlags,
});
const readNoteInput = z.object({
  projectId: z.string().trim().min(1).max(120),
  noteId: z.string().trim().min(1).max(120),
  ...noteStateFlags,
});
const createNoteInput = z.object({
  projectId: z.string().trim().min(1).max(120),
  title: z.string().max(MAX_PROJECT_NOTE_TITLE).default(""),
  body: z.string().max(MAX_PROJECT_NOTE_BODY),
  /** Stable caller key so a retried MCP call returns the note it already filed. */
  requestKey: z.string().trim().min(1).max(200),
});
const proposeWorkInput = z.object({
  taskId: z.string().trim().min(1).max(120),
  objective: z.string().trim().max(30000).optional(),
  risk: z.enum(["low", "medium", "high", "critical"]).default("low"),
  reason: z.string().trim().min(1).max(2000).default("External MCP client requested this work."),
  requestKey: z.string().trim().min(1).max(200),
});

const createProjectInput = z.object({
  name: z.string().trim().min(1, "A project name is required").max(120),
  description: z.string().trim().max(2000).default(""),
  repository: z
    .object({
      remoteUrl: z.string().trim().min(1, "A repository remote URL is required").max(500),
      defaultBranch: z.string().trim().min(1).max(200).optional(),
      name: z.string().trim().min(1).max(120).optional(),
    })
    .optional(),
});

export interface McpToolDefinition {
  name: string;
  title: string;
  description: string;
  inputSchema: Record<string, unknown>;
  annotations: { readOnlyHint: boolean; destructiveHint: boolean; idempotentHint: boolean; openWorldHint: boolean };
  requiredScopes: McpScope[];
}

const OBJECT = "object" as const;

/**
 * The complete v1 MCP surface.
 *
 * No tool exposes SQL, shell, a GitHub credential, a sync trigger or a second
 * write path. The descriptions state the permission and the autonomy rule up
 * front, before a caller sends any data.
 */
export const MCP_TOOLS: McpToolDefinition[] = [
  {
    name: "list_projects",
    title: "List projects",
    description:
      "List the projects this client may read. Requires the project:read scope. Returns only project identity and stage; no tickets, secrets or database handles.",
    inputSchema: { type: OBJECT, properties: {}, additionalProperties: false },
    annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false },
    requiredScopes: ["project:read"],
  },
  {
    name: "read_project",
    title: "Read project state",
    description:
      "Read one project's identity, ticket summaries, active workstreams and pending approvals. Requires the project:read scope for that project. This is the same project state the PM reads; it is not raw database access.",
    inputSchema: {
      type: OBJECT,
      properties: {
        projectId: { type: "string", description: "Project id from list_projects." },
      },
      required: ["projectId"],
      additionalProperties: false,
    },
    annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false },
    requiredScopes: ["project:read"],
  },
  {
    name: "list_tickets",
    title: "List tickets",
    description:
      "List a project's tickets with status, progress and delivery links. Requires the ticket:read scope for that project.",
    inputSchema: {
      type: OBJECT,
      properties: {
        projectId: { type: "string", description: "Project id." },
        status: { type: "string", description: "Optional board status filter." },
        limit: { type: "number", description: "Maximum tickets to return (1-200, default 100)." },
      },
      required: ["projectId"],
      additionalProperties: false,
    },
    annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false },
    requiredScopes: ["ticket:read"],
  },
  {
    name: "read_ticket",
    title: "Read ticket state",
    description:
      "Read one ticket, including its objective, acceptance criteria, workstreams and latest result. Requires the ticket:read scope for the ticket's project.",
    inputSchema: {
      type: OBJECT,
      properties: {
        taskId: { type: "string", description: "Ticket id within a project this client may read." },
      },
      required: ["taskId"],
      additionalProperties: false,
    },
    annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false },
    requiredScopes: ["ticket:read"],
  },
  {
    name: "list_notes",
    title: "List project notes",
    description:
      "List a project's rough notes with id, title, status, a short excerpt and updated time. Requires the note:read scope for that project. By default only notes still awaiting refinement (raw or shaping) are returned; set includePromoted and/or includeDismissed to also see those notes, which then carry their produced tickets or dismissal reason. Read-only.",
    inputSchema: {
      type: OBJECT,
      properties: {
        projectId: { type: "string", description: "Project id." },
        limit: { type: "number", description: "Maximum notes to return (1-200, default 100)." },
        includePromoted: { type: "boolean", description: "Also return promoted notes (default false)." },
        includeDismissed: { type: "boolean", description: "Also return dismissed notes (default false)." },
      },
      required: ["projectId"],
      additionalProperties: false,
    },
    annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false },
    requiredScopes: ["note:read"],
  },
  {
    name: "read_note",
    title: "Read one project note",
    description:
      "Read one note's full body and state. Requires the note:read scope for that project. A promoted or dismissed note is only returned when includePromoted or includeDismissed is set on this call. Read-only.",
    inputSchema: {
      type: OBJECT,
      properties: {
        projectId: { type: "string", description: "Project id." },
        noteId: { type: "string", description: "Note id from list_notes." },
        includePromoted: { type: "boolean", description: "Allow a promoted note (default false)." },
        includeDismissed: { type: "boolean", description: "Allow a dismissed note (default false)." },
      },
      required: ["projectId", "noteId"],
      additionalProperties: false,
    },
    annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false },
    requiredScopes: ["note:read"],
  },
  {
    name: "create_note",
    title: "Create a project note",
    description:
      "File one raw note in a project. Requires the note:create scope. This writes the existing project-note store with this client recorded as the author; it never creates a ticket, starts a worker or changes autonomy. A repeated requestKey returns the note already filed.",
    inputSchema: {
      type: OBJECT,
      properties: {
        projectId: { type: "string", description: "Project that will own the note." },
        title: { type: "string", description: "Optional short title." },
        body: { type: "string", description: "Note text." },
        requestKey: {
          type: "string",
          description: "Stable caller key for idempotent retries of this note.",
        },
      },
      required: ["projectId", "body", "requestKey"],
      additionalProperties: false,
    },
    annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false },
    requiredScopes: ["note:create"],
  },
  {
    name: "propose_work",
    title: "Propose or start eligible work",
    description:
      "Ask Autopilot to start work on an eligible ticket. Requires the work:propose scope. The proposal follows the project's existing autonomy: Delegate may start it through the same gate as the PM, while Review and Board leave it pending for a human approval. It cannot bypass the agent capacity limit, an active worker, a cancelled ticket or a stale proposal.",
    inputSchema: {
      type: OBJECT,
      properties: {
        taskId: { type: "string", description: "Eligible ticket id." },
        objective: {
          type: "string",
          description: "Narrower objective for this run; defaults to the ticket objective.",
        },
        risk: {
          type: "string",
          enum: ["low", "medium", "high", "critical"],
          description: "Existing risk gate value; defaults to low.",
        },
        reason: { type: "string", description: "Why this work should start now." },
        requestKey: {
          type: "string",
          description: "Stable caller key for idempotent retries of this proposal.",
        },
      },
      required: ["taskId", "requestKey"],
      additionalProperties: false,
    },
    annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false },
    requiredScopes: ["work:propose"],
  },
  {
    name: "create_project",
    title: "Create a project",
    description:
      "Create a new project with a name and optional description, optionally attaching one repository by its remote URL. Requires the project:create scope on any project this client is granted (\"Create new projects\" in a project's Agents tab). The project is created exactly as one made in the app, with no approval step, and this client is granted the same scopes on it as on the grant that allowed the call. It never starts a worker, changes settings or harnesses, or edits other projects. A project name already in use is refused. Returns the new project's id and name.",
    inputSchema: {
      type: OBJECT,
      properties: {
        name: { type: "string", description: "Project name (1-120 characters); must not already be in use." },
        description: { type: "string", description: "Optional description." },
        repository: {
          type: OBJECT,
          description: "Optional repository to attach. Omit it to create a project without one.",
          properties: {
            remoteUrl: { type: "string", description: "Git remote URL, for example https://github.com/acme/web.git." },
            defaultBranch: { type: "string", description: "Default branch; defaults to main." },
            name: { type: "string", description: "Repository name; defaults to the name in the remote URL." },
          },
          required: ["remoteUrl"],
          additionalProperties: false,
        },
      },
      required: ["name"],
      additionalProperties: false,
    },
    annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false },
    requiredScopes: ["project:create"],
  },
];

function ticketSummary(task: ProjectTaskSummary) {
  return {
    id: task.id,
    projectId: task.projectId,
    title: task.title,
    status: task.status,
    kind: task.kind,
    needsDesign: task.needsDesign,
    externalIdentifier: task.externalIdentifier,
    externalUrl: task.externalUrl,
    progress: task.progress,
    updatedAt: task.updatedAt,
  };
}

type NoteGroup = "open" | "promoted" | "dismissed" | "hidden";

/** Promotion archives a note, so an archived note with a promotion time is still promoted. */
function noteGroup(note: ProjectNoteSummary): NoteGroup {
  if (note.status === "raw" || note.status === "shaping") return "open";
  if (note.status === "dismissed") return "dismissed";
  if (note.status === "promoted" || (note.status === "archived" && note.promotedAt)) return "promoted";
  return "hidden";
}

function noteVisible(
  note: ProjectNoteSummary,
  flags: { includePromoted: boolean; includeDismissed: boolean },
): boolean {
  const group = noteGroup(note);
  return (
    group === "open" ||
    (group === "promoted" && flags.includePromoted) ||
    (group === "dismissed" && flags.includeDismissed)
  );
}

function noteSummaryForMcp(note: ProjectNoteSummary) {
  const group = noteGroup(note);
  return {
    id: note.id,
    projectId: note.projectId,
    title: note.title,
    status: group === "promoted" ? "promoted" : note.status,
    excerpt: note.excerpt,
    updatedAt: note.updatedAt,
    ...(group === "promoted" ? { producedTickets: note.producedTickets } : {}),
    ...(group === "dismissed"
      ? { dismissedAt: note.dismissedAt, dismissedReason: note.dismissedReason }
      : {}),
  };
}

function parseArgs<T>(schema: z.ZodType<T>, input: unknown, tool: string): T {
  try {
    return schema.parse(input ?? {});
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    throw new McpRefusal(`${tool} input is invalid: ${message}`);
  }
}

export class McpService {
  constructor(
    private db: Db,
    private store: Pick<EventStore, "bus">,
    private planning: PlanningService,
    private commands: Pick<CommandService, "execute">,
  ) {}

  async authenticate(token: string) {
    return authenticateMcpToken(this.db, token);
  }

  /**
   * One authenticated call. Every outcome, including a refusal, is written to
   * the audit ledger before the response is produced.
   */
  async call(client: Row, name: string, input: unknown): Promise<{ ok: true; result: unknown }> {
    const tool = MCP_TOOLS.find((entry) => entry.name === name);
    if (!tool) {
      await recordMcpCall(this.db, {
        client,
        tool: "unknown",
        outcome: "refused",
        detail: { error: "Unknown tool." },
      });
      throw new McpRefusal("Unknown tool.");
    }
    const requestKey = this.readRequestKey(input);
    let projectId: string | null = null;
    try {
      projectId = await this.projectForCall(name, input);
      const result = await this.dispatch(client, name, input);
      if (name === "create_project") projectId = String((result as Row).projectId);
      await recordMcpCall(this.db, {
        client,
        projectId,
        tool: name,
        requestKey,
        outcome: "ok",
        detail: this.auditDetail(name, result),
      });
      return { ok: true, result };
    } catch (err) {
      const message = redactMcpText(err instanceof Error ? err.message : String(err));
      await recordMcpCall(this.db, {
        client,
        projectId,
        tool: name,
        requestKey,
        outcome: err instanceof McpRefusal ? "refused" : "failed",
        detail: { error: message },
      });
      throw new McpRefusal(message);
    }
  }

  private readRequestKey(input: unknown): string | null {
    if (!input || typeof input !== "object") return null;
    const value = (input as Record<string, unknown>).requestKey;
    return typeof value === "string" ? value.slice(0, 200) : null;
  }

  private async projectForCall(name: string, input: unknown): Promise<string | null> {
    if (name === "list_projects" || name === "create_project") return null;
    if (name === "read_ticket" || name === "propose_work") {
      const taskId = typeof (input as Row)?.taskId === "string" ? String((input as Row).taskId) : "";
      if (!taskId) return null;
      const row = await this.db.one<Row>(`select project_id from project_tasks where id = $1`, [taskId]);
      return row ? String(row.project_id) : null;
    }
    const projectId = (input as Row)?.projectId;
    return typeof projectId === "string" ? projectId : null;
  }

  private auditDetail(name: string, result: unknown): Record<string, unknown> {
    const value = (result ?? {}) as Row;
    if (name === "list_projects") return { count: Array.isArray(value.projects) ? value.projects.length : 0 };
    if (name === "read_project" || name === "list_tickets") {
      return {
        projectId: value.projectId ?? value.project?.id ?? null,
        count: Array.isArray(value.tickets) ? value.tickets.length : undefined,
      };
    }
    if (name === "read_ticket") return { taskId: value.task?.id ?? null, projectId: value.task?.projectId ?? null };
    if (name === "list_notes") {
      return { projectId: value.projectId ?? null, count: Array.isArray(value.notes) ? value.notes.length : 0 };
    }
    if (name === "read_note") return { projectId: value.note?.projectId ?? null, noteId: value.note?.id ?? null };
    if (name === "create_note") {
      return { projectId: value.projectId ?? null, noteId: value.note?.id ?? null, existed: value.existed === true };
    }
    if (name === "create_project") {
      return { projectId: value.projectId ?? null, name: value.name ?? null, repositories: value.repositoryCount ?? 0 };
    }
    if (name === "propose_work") {
      return {
        taskId: value.taskId ?? null,
        actionId: value.actionId ?? null,
        status: value.status ?? null,
      };
    }
    return {};
  }

  private async dispatch(client: Row, name: string, input: unknown): Promise<unknown> {
    if (name === "list_projects") return this.listProjects(client);
    if (name === "read_project") return this.readProject(client, parseArgs(readProjectInput, input, name));
    if (name === "list_tickets") return this.listTickets(client, parseArgs(listTicketsInput, input, name));
    if (name === "read_ticket") return this.readTicket(client, parseArgs(readTicketInput, input, name));
    if (name === "list_notes") return this.listNotes(client, parseArgs(listNotesInput, input, name));
    if (name === "read_note") return this.readNote(client, parseArgs(readNoteInput, input, name));
    if (name === "create_note") return this.createNote(client, parseArgs(createNoteInput, input, name));
    if (name === "propose_work") return this.proposeWork(client, parseArgs(proposeWorkInput, input, name));
    if (name === "create_project") return this.createProject(client, parseArgs(createProjectInput, input, name));
    parseArgs(listProjectsInput, input, name);
    throw new McpRefusal("Unknown tool.");
  }

  private async listProjects(client: Row) {
    const rows = await this.db.rows<Row>(
      `select p.id, p.name, p.slug, p.description, p.stage
         from mcp_grants g join projects p on p.id = g.project_id
        where g.client_id = $1 and g.revoked_at is null
          and g.scopes ? 'project:read'
        order by p.sort_order asc, p.created_at asc, p.id asc`,
      [String(client.id)],
    );
    return {
      projects: rows.map((row) => ({
        id: String(row.id),
        name: String(row.name),
        slug: String(row.slug),
        description: String(row.description ?? ""),
        stage: String(row.stage ?? "active"),
      })),
    };
  }

  private async readProject(client: Row, input: z.infer<typeof readProjectInput>) {
    await requireMcpScope(this.db, String(client.id), input.projectId, "project:read");
    const project = await loadProjectView(this.db, input.projectId);
    if (!project) throw new McpRefusal("Unknown project.");
    const tasks = await listProjectTaskViews(this.db, [input.projectId]);
    const workstreams = await this.db.rows<Row>(
      `select id, title, status, project_task_id, updated_at
         from workstreams
        where project_id = $1 and archived = false
          and status in (${ACTIVE_WORKSTREAM_STATUSES.map((_, index) => `$${index + 2}`).join(",")})
        order by updated_at desc, id desc
        limit 50`,
      [input.projectId, ...ACTIVE_WORKSTREAM_STATUSES],
    );
    const pending = await this.db.rows<Row>(
      `select a.id, a.action, a.reason, a.created_at, a.actor_name
         from planning_actions a join planning_conversations c on c.id = a.conversation_id
        where c.project_id = $1 and a.status = 'pending'
        order by a.created_at desc, a.id desc limit 20`,
      [input.projectId],
    );
    return {
      projectId: project.id,
      project: {
        id: project.id,
        name: project.name,
        slug: project.slug,
        description: project.description,
        stage: project.stage,
        organization: project.organization,
        repositories: (project.repositories ?? []).map((repo) => ({
          id: repo.id,
          name: repo.name,
          defaultBranch: repo.defaultBranch,
          provider: repo.provider,
        })),
      },
      ticketCount: tasks.length,
      tickets: tasks.slice(0, 100).map(ticketSummary),
      activeWorkstreams: workstreams.map((row) => ({
        id: String(row.id),
        title: String(row.title),
        status: String(row.status),
        projectTaskId: row.project_task_id == null ? null : String(row.project_task_id),
        updatedAt: row.updated_at,
      })),
      pendingProposals: pending.map((row) => ({
        id: String(row.id),
        action: row.action,
        reason: String(row.reason),
        requestedBy: row.actor_name == null ? null : String(row.actor_name),
        createdAt: row.created_at,
      })),
    };
  }

  private async listTickets(client: Row, input: z.infer<typeof listTicketsInput>) {
    await requireMcpScope(this.db, String(client.id), input.projectId, "ticket:read");
    const tickets = await listProjectTaskViews(this.db, [input.projectId]);
    const filtered = input.status ? tickets.filter((task) => task.status === input.status) : tickets;
    return {
      projectId: input.projectId,
      tickets: filtered.slice(0, input.limit).map(ticketSummary),
    };
  }

  private async readTicket(client: Row, input: z.infer<typeof readTicketInput>) {
    const task = await getProjectTaskView(this.db, input.taskId);
    if (!task) throw new McpRefusal("Unknown ticket.");
    await requireMcpScope(this.db, String(client.id), task.projectId, "ticket:read");
    return { task };
  }

  private async listNotes(client: Row, input: z.infer<typeof listNotesInput>) {
    await requireMcpScope(this.db, String(client.id), input.projectId, "note:read");
    const project = await this.db.one<Row>(`select id from projects where id = $1`, [input.projectId]);
    if (!project) throw new McpRefusal("Unknown project.");
    const all = await listProjectNoteViews(this.db, input.projectId, {
      includeArchived: true,
      includeDismissed: true,
    });
    const notes = all
      .filter((note) => noteVisible(note, input))
      .slice(0, input.limit)
      .map(noteSummaryForMcp);
    return { projectId: input.projectId, notes };
  }

  private async readNote(client: Row, input: z.infer<typeof readNoteInput>) {
    await requireMcpScope(this.db, String(client.id), input.projectId, "note:read");
    const note = await getProjectNoteView(this.db, input.projectId, input.noteId);
    if (!note) throw new McpRefusal("Unknown note.");
    if (!noteVisible(note, input)) {
      const state = noteGroup(note);
      if (state === "promoted") {
        throw new McpRefusal("That note was promoted. Set includePromoted to read it.");
      }
      if (state === "dismissed") {
        throw new McpRefusal("That note was dismissed. Set includeDismissed to read it.");
      }
      throw new McpRefusal("Unknown note.");
    }
    return {
      note: {
        ...noteSummaryForMcp(note),
        body: note.body,
        createdAt: note.createdAt,
        createdBy: note.createdBy,
      },
    };
  }

  private async createNote(client: Row, input: z.infer<typeof createNoteInput>) {
    await requireMcpScope(this.db, String(client.id), input.projectId, "note:create");
    if (!input.title.trim() && !input.body.trim()) {
      throw new McpRefusal("Add a title or some text before saving a note.");
    }
    const project = await this.db.one<Row>(`select id, name from projects where id = $1`, [input.projectId]);
    if (!project) throw new McpRefusal("Unknown project.");
    const originKey = `mcpnote:${createHash("sha256")
      .update(`${client.id}\u0000${input.requestKey}\u0000${input.projectId}`)
      .digest("hex")}`;
    const noteId = newId("pnote");
    const inserted = await this.db.rows<Row>(
      `insert into project_notes
         (id, project_id, title, body, status, captured_via, created_by, updated_by, origin_key)
       values ($1,$2,$3,$4,'raw','mcp',$5,$5,$6)
       on conflict (origin_key) where origin_key is not null do nothing
       returning id`,
      [noteId, input.projectId, projectNoteTitle(input.title, input.body), input.body, `mcp:${String(client.id)}`, originKey],
    );
    const stored = await this.db.one<Row>(
      `select id from project_notes where origin_key = $1`,
      [originKey],
    );
    if (!stored) throw new Error("The note was written but could not be read back.");
    const note = await getProjectNoteView(this.db, input.projectId, String(stored.id));
    if (!note) throw new Error("The note was written but could not be read back.");
    const existed = inserted.length === 0;
    if (!existed) this.store.bus.emit("message", { kind: "notes", projectId: input.projectId });
    return {
      ok: true,
      projectId: input.projectId,
      projectName: String(project.name),
      existed,
      note,
      message: existed
        ? `That request already filed note ${note.id}; nothing new was created.`
        : `Filed one note in ${String(project.name)} (${note.id}).`,
    };
  }

  private async proposeWork(client: Row, input: z.infer<typeof proposeWorkInput>) {
    const task = await getProjectTaskView(this.db, input.taskId);
    if (!task) throw new McpRefusal("Unknown ticket.");
    await requireMcpScope(this.db, String(client.id), task.projectId, "work:propose");
    const objective = (input.objective ?? task.objective ?? "").trim();
    if (!objective) {
      throw new McpRefusal("This ticket has no objective. Provide an objective for this run.");
    }
    const result = await this.planning.proposeExternalWork({
      projectId: task.projectId,
      clientId: String(client.id),
      clientName: String(client.name),
      taskId: task.id,
      objective,
      risk: input.risk,
      reason: input.reason,
      requestKey: input.requestKey,
    });
    if (result.status === "failed") {
      throw new McpRefusal(redactMcpText(result.message));
    }
    return {
      ok: true,
      taskId: task.id,
      actionId: result.actionId,
      status: result.status,
      outcome: result.outcome ?? null,
      message: result.message,
    };
  }

  /**
   * Create a project through the same command the app uses, so it appears
   * like one made by hand. `project:create` reaches beyond the project it is
   * granted on: any live grant carrying it allows the call, and its scopes
   * become the client's grant on the new project.
   */
  private async createProject(client: Row, input: z.infer<typeof createProjectInput>) {
    const clientId = String(client.id);
    const allowing = await this.db.one<Row>(
      `select g.scopes
         from mcp_grants g join projects p on p.id = g.project_id
        where g.client_id = $1 and g.revoked_at is null and g.scopes ? 'project:create'
        order by g.created_at asc, g.id asc
        limit 1`,
      [clientId],
    );
    if (!allowing) {
      throw new McpRefusal(
        "This MCP client does not have the project:create permission. Turn on \"Create new projects\" for it in a project's Agents tab.",
      );
    }
    const remoteUrl = input.repository?.remoteUrl;
    if (remoteUrl && isLocalPath(remoteUrl)) {
      throw new McpRefusal(
        "Attach a repository by its remote URL; a path on a computer cannot be attached through MCP.",
      );
    }
    const command = parseCommand({
      type: "project.create",
      payload: {
        name: input.name,
        description: input.description,
        ...(input.repository ? { repository: input.repository } : {}),
      },
    });
    const created = await this.commands.execute(command, `mcp:${clientId}`);
    if (!created.ok) throw new McpRefusal(redactMcpText(created.error ?? "The project could not be created."));
    const projectId = String(created.result?.projectId ?? "");
    const project = await this.db.one<Row>(`select id, name from projects where id = $1`, [projectId]);
    if (!project) throw new Error("The project was created but could not be read back.");
    const grant = await setMcpGrant(this.db, clientId, projectId, scopesOf(allowing.scopes), `mcp:${clientId}`);
    const repositoryCount = Array.isArray(created.result?.repositories) ? created.result.repositories.length : 0;
    return {
      ok: true,
      projectId,
      name: String(project.name),
      repositoryCount,
      scopes: grant.scopes,
      message: `Created project ${String(project.name)} (${projectId}).`,
    };
  }
}
