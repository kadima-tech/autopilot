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
