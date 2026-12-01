import { z } from "zod";
import { Id } from "./attachments";

/**
 * A project's own MCP servers: the external tools its agents may call.
 *
 * This is not Autopilot's MCP endpoint (`mcp.ts`, the clients that call
 * Autopilot). A project lists servers here, each with the credentials it
 * needs and the agents that may use it, and a run receives exactly the servers
 * granted to its agent. Credential values never appear in these types: they
 * are configuration requests (`configuration.ts`) stored in the project's
 * credential store, and a view only says whether each one is stored.
 */

export const PROJECT_MCP_TRANSPORTS = ["stdio", "http"] as const;
export const ProjectMcpTransport = z.enum(PROJECT_MCP_TRANSPORTS);
export type ProjectMcpTransport = z.infer<typeof ProjectMcpTransport>;

/**
 * How a server proves who is calling. `credentials` are values the user
 * enters (a stdio server's variables, an HTTP server's bearer token);
 * `oauth` is standard MCP authorization: the user signs in through the
 * browser and the platform keeps and renews the tokens (`mcp-oauth.ts`).
 */
export const PROJECT_MCP_AUTHS = ["credentials", "oauth"] as const;
export const ProjectMcpAuth = z.enum(PROJECT_MCP_AUTHS);
export type ProjectMcpAuth = z.infer<typeof ProjectMcpAuth>;

export const PROJECT_MCP_STATUSES = ["configured", "missing_credentials", "needs_sign_in", "unavailable"] as const;
export type ProjectMcpStatus = (typeof PROJECT_MCP_STATUSES)[number];

/** The agent key for the project manager and its breakouts; every other agent is a harness id. */
export const PROJECT_MCP_PM_AGENT = "pm";

export const PROJECT_MCP_NAME_MAX = 80;
export const PROJECT_MCP_DESCRIPTION_MAX = 200;
export const PROJECT_MCP_COMMAND_MAX = 500;
export const PROJECT_MCP_URL_MAX = 1000;
export const PROJECT_MCP_ARGS_MAX = 40;
export const PROJECT_MCP_CREDENTIALS_MAX = 8;
export const PROJECT_MCP_ACCESS_MAX = 20;
export const PROJECT_MCP_CLIENT_ID_MAX = 200;

/** One credential a server needs, by the variable it reads. Never its value. */
export const ProjectMcpCredentialSchema = z.object({
  envVar: z
    .string()
    .trim()
    .min(1)
    .max(64)
    .regex(/^[A-Za-z_][A-Za-z0-9_]*$/, "Use a variable name: letters, digits and underscores"),
  label: z.string().trim().min(1).max(80),
});
export type ProjectMcpCredential = z.infer<typeof ProjectMcpCredentialSchema>;

/**
 * What a server is: one shape for the tab's form and the PM's proposal, so
 * both routes end in the same configuration. A `stdio` server needs
 * `command`; an `http` one needs `url` (checked by `projectMcpProblem`).
 */
export const ProjectMcpFieldsSchema = z.object({
  name: z.string().trim().min(1).max(PROJECT_MCP_NAME_MAX),
  description: z.string().trim().max(PROJECT_MCP_DESCRIPTION_MAX).default(""),
  transport: ProjectMcpTransport,
  command: z.string().trim().max(PROJECT_MCP_COMMAND_MAX).optional(),
  args: z.array(z.string().max(PROJECT_MCP_COMMAND_MAX)).max(PROJECT_MCP_ARGS_MAX).default([]),
  url: z.string().trim().max(PROJECT_MCP_URL_MAX).optional(),
  credentials: z.array(ProjectMcpCredentialSchema).max(PROJECT_MCP_CREDENTIALS_MAX).default([]),
  /** `oauth` signs in through the browser instead of listing credentials; HTTP servers only. */
  auth: ProjectMcpAuth.default("credentials"),
  /**
   * The OAuth client id the server's authorization server issued, for one
   * that does not offer dynamic client registration. Usually omitted.
   */
  oauthClientId: z.string().trim().max(PROJECT_MCP_CLIENT_ID_MAX).optional(),
  /** The agents that may use it: harness ids, and `pm` for the project manager. */
  access: z.array(z.string().trim().min(1).max(80)).max(PROJECT_MCP_ACCESS_MAX).default([]),
});
export type ProjectMcpFields = z.infer<typeof ProjectMcpFieldsSchema>;

/** Why these fields cannot be saved, or null. */
export function projectMcpProblem(
  fields: Pick<ProjectMcpFields, "transport" | "command" | "url" | "credentials"> & { auth?: ProjectMcpAuth },
): string | null {
  if (fields.transport === "stdio" && !fields.command?.trim()) return "A stdio MCP server needs the command that starts it.";
  if (fields.auth === "oauth" && fields.transport !== "http") return "Only an HTTP MCP server can sign in with OAuth.";
  if (fields.auth === "oauth" && fields.credentials.length > 0) {
    return "An OAuth MCP server signs in through the browser; it lists no credentials.";
  }
  if (fields.transport === "http") {
    const url = fields.url?.trim() ?? "";
    if (!/^https?:\/\/\S+$/i.test(url)) return "An HTTP MCP server needs its http:// or https:// URL.";
  }
  const seen = new Set<string>();
  for (const credential of fields.credentials) {
    if (seen.has(credential.envVar)) return `${credential.envVar} is listed twice.`;
    seen.add(credential.envVar);
  }
  return null;
}

/** The credential store key for one of a server's credentials. */
export function projectMcpCredentialKey(mcpId: string, envVar: string): string {
  return `mcp:${mcpId}:${envVar}`;
}

/** The credential store key for a server's OAuth tokens and client registration. */
export function projectMcpOAuthKey(mcpId: string): string {
  return `mcp:${mcpId}:oauth`;
}

/** Which agent a run is for this list: the PM for its conversations, else the run's harness. */
export function projectMcpAgent(purpose: string | null | undefined, adapter: string): string {
  return purpose === "planning" || purpose === "breakout" ? PROJECT_MCP_PM_AGENT : adapter;
}

/**
 * A server's state. Missing credentials or a sign-in come first, since
 * nothing can use it until they are given; a server the last run could not
 * reach is unavailable.
 */
export function projectMcpStatus(input: { missingCredentials: number; needsSignIn?: boolean; lastError: string | null }): ProjectMcpStatus {
  if (input.missingCredentials > 0) return "missing_credentials";
  if (input.needsSignIn) return "needs_sign_in";
  if (input.lastError) return "unavailable";
  return "configured";
}

export const ProjectMcpSaveCommand = z.object({
  projectId: Id,
  /** Omitted adds a new server. */
  mcpId: Id.optional(),
  ...ProjectMcpFieldsSchema.shape,
});

export const ProjectMcpRemoveCommand = z.object({ projectId: Id, mcpId: Id });

/** Ask for one credential through the protected reply; answers the request, never a value. */
export const ProjectMcpCredentialCommand = z.object({
  projectId: Id,
  mcpId: Id,
  envVar: ProjectMcpCredentialSchema.shape.envVar,
});

/**
 * `project.mcp.oauth.start`: begin a browser sign-in. `apiUrl` is the address
 * the client reaches this API on. `redirectUri` is where the client listens
 * for the browser to return, on the client's own loopback
 * (`http://localhost:<port>/…`, RFC 8252), which it relays to this API's
 * callback; providers accept it whichever way the API is reached. Without
 * it the browser returns to the API's own callback, which providers accept
 * only on https or localhost, so the sign-in is refused otherwise. The answer
 * is the authorization URL to open (`ProjectMcpOAuthStartView`).
 */
export const ProjectMcpOAuthStartCommand = z.object({
  projectId: Id,
  mcpId: Id,
  apiUrl: z.string().trim().min(1).max(PROJECT_MCP_URL_MAX),
  redirectUri: z.string().trim().min(1).max(PROJECT_MCP_URL_MAX).optional(),
});

/** `project.mcp.oauth.disconnect`: forget the server's tokens; it then needs a sign-in. */
export const ProjectMcpOAuthDisconnectCommand = z.object({ projectId: Id, mcpId: Id });

export interface ProjectMcpOAuthStartView {
  authorizationUrl: string;
}

/** An OAuth server's sign-in, never a token. */
export interface ProjectMcpOAuthView {
  connected: boolean;
  /** When the current access token expires; it is renewed before a run uses it. */
  expiresAt: string | null;
  /** Why the last sign-in or renewal failed. */
  error: string | null;
}

export interface ProjectMcpCredentialView extends ProjectMcpCredential {
  stored: boolean;
}

export interface ProjectMcpView {
  id: string;
  projectId: string;
  name: string;
  description: string;
  transport: ProjectMcpTransport;
  command: string | null;
  args: string[];
  url: string | null;
  credentials: ProjectMcpCredentialView[];
  auth: ProjectMcpAuth;
  oauthClientId: string | null;
  /** Present for an `oauth` server. */
  oauth: ProjectMcpOAuthView | null;
  access: string[];
  status: ProjectMcpStatus;
  /** Why it is unavailable, as the last run that loaded it reported. */
  lastError: string | null;
  lastCheckedAt: string | null;
  createdAt: string;
  updatedAt: string;
}

/** One agent a server can be granted to. */
export interface ProjectMcpAgentView {
  key: string;
  label: string;
}

export interface ProjectMcpsView {
  projectId: string;
  /** The agents the access switches offer, in order. */
  agents: ProjectMcpAgentView[];
  servers: ProjectMcpView[];
}

/**
 * One server a run may start. `env` names the variables the server reads and,
 * for each, the variable in the sealed `LeaseMcp.secrets` that holds its value.
 */
export interface LeaseMcpServer {
  id: string;
  name: string;
  transport: ProjectMcpTransport;
  command?: string;
  args: string[];
  url?: string;
  env: { name: string; secret: string }[];
}

/**
 * The project's MCP servers for this run, present only when the project
 * manages MCP servers: the harness then sees these and no others.
 */
export interface LeaseMcp {
  servers: LeaseMcpServer[];
  /** `{ [secret]: value }` as JSON, sealed to the claiming runtime's key. */
  secrets?: import("./harness-credentials").SealedBoxEnvelope;
}
