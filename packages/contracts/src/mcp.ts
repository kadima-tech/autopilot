import { z } from "zod";

/**
 * The narrow capability surface an external MCP client can be granted.
 *
 * These are not new platform privileges: each one maps to an action the PM
 * already performs inside the single-user boundary. They exist so one client
 * can be limited to reading a project while another may also file notes or
 * propose work.
 */
export const MCP_SCOPES = [
  "project:read",
  "ticket:read",
  "note:create",
  "note:read",
  "work:propose",
  "project:create",
] as const;

export const McpScopeSchema = z.enum(MCP_SCOPES);
export type McpScope = z.infer<typeof McpScopeSchema>;

export const MCP_SCOPE_LABELS: Record<McpScope, string> = {
  "project:read": "Read project state",
  "ticket:read": "Read ticket state",
  "note:create": "Create project notes",
  "note:read": "Read project notes",
  "work:propose": "Propose or start eligible work",
  "project:create": "Create new projects",
};

/**
 * Scopes that reach beyond the project they are granted on. `project:create`
 * lets a client add projects to the portfolio, so it is never granted by
 * default: a person turns it on for one client on purpose.
 */
const MCP_OPT_IN_SCOPES: readonly McpScope[] = ["project:create"];

export const MCP_DEFAULT_SCOPES: McpScope[] = MCP_SCOPES.filter((scope) => !MCP_OPT_IN_SCOPES.includes(scope));

export const McpClientCreateInputSchema = z.object({
  name: z.string().trim().min(1, "A client name is required").max(120),
  /** Convenience for creating and granting in one step from a project tab. */
  projectId: z.string().min(1).optional(),
  scopes: z.array(McpScopeSchema).max(MCP_SCOPES.length).optional(),
});
export type McpClientCreateInput = z.infer<typeof McpClientCreateInputSchema>;

export const McpGrantInputSchema = z.object({
  scopes: z.array(McpScopeSchema).max(MCP_SCOPES.length),
});
export type McpGrantInput = z.infer<typeof McpGrantInputSchema>;

/** The credential a client uses in `Authorization: Bearer …`. Never returned again. */
export interface McpClientCreated {
  client: McpClientView;
  token: string;
}

export interface McpGrantView {
  id: string;
  clientId: string;
  projectId: string;
  projectName: string;
  scopes: McpScope[];
  createdAt: string;
  updatedAt: string;
  revokedAt: string | null;
}

export interface McpClientView {
  id: string;
  name: string;
  /** A short, non-secret display hint; the full token is shown only on creation. */
  tokenPrefix: string;
  createdAt: string;
  lastUsedAt: string | null;
  revokedAt: string | null;
  grants: McpGrantView[];
}

/** One authenticated tool invocation, retained for attribution and review. */
export interface McpCallView {
  id: string;
  clientId: string;
  clientName: string;
  projectId: string | null;
  tool: string;
  requestKey: string | null;
  outcome: "ok" | "refused" | "failed";
  detail: Record<string, unknown>;
  createdAt: string;
}

export function isMcpScope(value: unknown): value is McpScope {
  return typeof value === "string" && (MCP_SCOPES as readonly string[]).includes(value);
}

/** Keep grant order stable so a UI and a test compare the same array. */
export function normalizeMcpScopes(values: readonly string[] | undefined | null): McpScope[] {
  const wanted = new Set(values ?? []);
  return MCP_SCOPES.filter((scope) => wanted.has(scope));
}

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
