import { z } from "zod";

/*
 * Shared tool management.
 *
 * A tool is defined once in the install-wide library, then granted to an agent
 * role or to a project. Every grant pins the version it was made against, so a
 * running worker keeps the definition it started with while the library moves
 * on. Revoking a grant is live: the next resolution (and the next tool call)
 * no longer sees it.
 *
 * Credentials are never part of a definition. A definition may only carry a
 * `secretRef` that names an entry in an existing secret store. The value is
 * resolved when a grant is used and is never returned by the API.
 */

/** Agent surfaces a tool can be granted to. */
export const TOOL_ROLES = ["pm", "breakout", "engineering", "design", "integration", "canvas"] as const;
export const ToolRole = z.enum(TOOL_ROLES);
export type ToolRole = z.infer<typeof ToolRole>;

export const TOOL_ROLE_LABELS: Record<ToolRole, string> = {
  pm: "PM",
  breakout: "Breakout",
  engineering: "Engineering worker",
  design: "Design agent",
  integration: "Integration",
  canvas: "Canvas agent",
};

/**
 * Runtime handlers the control plane itself provides. A definition whose key
 * is one of these (or a tool a plugin in effect registers) can be advertised
 * to a run; any other definition is a management-only library entry.
 */
export const CORE_TOOL_HANDLERS = [
  "pr.open",
  "image.add",
  "planning.context",
  "planning.focus",
  "planning.action",
  "planning.plan",
  "planning.refine",
  "planning.note",
  "planning.config",
  "planning.memory",
  "planning.initiative",
  "planning.ask",
  "memory.propose",
  "discovery.record",
  "playbook.record",
  "repo.switch",
  "investigate",
  "workstream.status",
  "desktop",
  "release.report",
  "credential.file",
] as const;

/** Environment variables a tool definition may reference as `env:NAME`. */
export const TOOL_ENV_SECRET_NAMES = ["GITHUB_TOKEN", "GH_TOKEN", "GL_TOKEN", "GITLAB_TOKEN", "LINEAR_API_KEY", "JEV_API_KEY"] as const;

/** Project integration config fields a definition may reference as `integration:provider:field`. */
export const TOOL_INTEGRATION_SECRET_FIELDS = ["apiKey", "api_key", "token", "accessToken", "webhookSecret", "oauthRefreshToken"] as const;

export const TOOL_SCOPE_KINDS = ["role", "project"] as const;
export const ToolScopeKind = z.enum(TOOL_SCOPE_KINDS);
export type ToolScopeKind = z.infer<typeof ToolScopeKind>;

export const TOOL_PARAMETER_TYPES = ["string", "number", "boolean", "object", "array"] as const;
export const ToolParameterType = z.enum(TOOL_PARAMETER_TYPES);
export type ToolParameterType = z.infer<typeof ToolParameterType>;

const TOOL_KEY_PATTERN = /^[a-z0-9][a-z0-9._-]{0,79}$/;
const PERMISSION_PATTERN = /^[a-z0-9][a-z0-9._:-]{0,119}$/;

/** One argument in a tool's call contract. `secret` values come from `secretRef`, never from the definition. */
export const ToolParameterSchema = z.object({
  name: z
    .string()
    .trim()
    .min(1)
    .max(64)
    .regex(/^[A-Za-z_][A-Za-z0-9_-]*$/, "Use a letter or underscore, then letters, digits, _ or -"),
  type: ToolParameterType.default("string"),
  description: z.string().trim().max(500).default(""),
  required: z.boolean().default(false),
  secret: z.boolean().optional(),
});
export type ToolParameter = z.infer<typeof ToolParameterSchema>;

/**
 * A reference into an existing secret store.
 *
 *   env:WEATHER_API_KEY                 — an install-level environment secret
 *   integration:linear:apiKey           — this project's Linear integration field
 */
export const ToolSecretRefSchema = z
  .string()
  .trim()
  .max(200)
  .regex(
    /^(env:[A-Za-z_][A-Za-z0-9_]*|integration:[a-z0-9][a-z0-9_-]*:[A-Za-z_][A-Za-z0-9_]*)$/,
    "Use env:NAME or integration:provider:field",
  );

export function isToolSecretRef(value: string): boolean {
  return ToolSecretRefSchema.safeParse(value).success;
}

export function parseToolSecretRef(
  value: string,
): { kind: "env"; name: string } | { kind: "integration"; provider: string; field: string } | null {
  if (!isToolSecretRef(value)) return null;
  const [kind, second, third] = value.split(":");
  if (kind === "env" && second) return { kind: "env", name: second };
  if (kind === "integration" && second && third) {
    return { kind: "integration", provider: second, field: third };
  }
  return null;
}

export const ToolDefinitionInputSchema = z.object({
  key: z.string().trim().min(1).max(80).regex(TOOL_KEY_PATTERN, "Use lowercase letters, digits, dots, _ or -"),
  name: z.string().trim().min(1).max(120),
  description: z.string().trim().max(2000).default(""),
  permission: z
    .string()
    .trim()
    .min(1)
    .max(120)
    .regex(PERMISSION_PATTERN, "Use lowercase scope names such as change_request:write"),
  parameters: z.array(ToolParameterSchema).max(32).default([]),
  secretRef: ToolSecretRefSchema.nullable().optional(),
});
export type ToolDefinitionInput = z.infer<typeof ToolDefinitionInputSchema>;

/**
 * Editing a definition appends a version. The key is immutable once granted.
 *
 * Deliberately not `.partial()` on the input schema: defaults there would turn
 * an omitted `description` into "" and wipe the stored value. An omitted field
 * must mean "keep what is stored".
 */
export const ToolDefinitionUpdateSchema = z.object({
  key: z.string().trim().min(1).max(80).regex(TOOL_KEY_PATTERN, "Use lowercase letters, digits, dots, _ or -").optional(),
  name: z.string().trim().min(1).max(120).optional(),
  description: z.string().trim().max(2000).optional(),
  permission: z
    .string()
    .trim()
    .min(1)
    .max(120)
    .regex(PERMISSION_PATTERN, "Use lowercase scope names such as change_request:write")
    .optional(),
  parameters: z.array(ToolParameterSchema).max(32).optional(),
  secretRef: ToolSecretRefSchema.nullable().optional(),
});
export type ToolDefinitionUpdate = z.infer<typeof ToolDefinitionUpdateSchema>;

export const ToolGrantInputSchema = z.object({
  scopeKind: ToolScopeKind,
  scopeId: z.string().trim().min(1).max(120),
  /** Pinned version. Omitted means the definition's current version. */
  version: z.number().int().positive().optional(),
});
export type ToolGrantInput = z.infer<typeof ToolGrantInputSchema>;

export interface ToolVersionView {
  version: number;
  name: string;
  description: string;
  permission: string;
  parameters: ToolParameter[];
  secretRef: string | null;
  createdAt: string;
}

export interface ToolGrantView {
  id: string;
  toolId: string;
  toolKey: string;
  version: number;
  scopeKind: ToolScopeKind;
  scopeId: string;
  scopeLabel: string;
  grantedAt: string;
  /** Null while the grant is live. Revoked grants stay for the audit trail. */
  revokedAt: string | null;
}

export interface ToolDefinitionView {
  id: string;
  key: string;
  name: string;
  description: string;
  permission: string;
  parameters: ToolParameter[];
  secretRef: string | null;
  currentVersion: number;
  /** A runtime handler exists for this key; a definition without one is management-only. */
  executable: boolean;
  createdAt: string;
  updatedAt: string;
  versions: ToolVersionView[];
  grants: ToolGrantView[];
  /** Whether the referenced secret can be resolved for the requested project. Never its value. */
  secretAvailable: boolean;
}

/** One effective grant, resolved for a project and role. A project grant wins over a role grant. */
export interface EffectiveToolGrant {
  toolId: string;
  key: string;
  name: string;
  description: string;
  permission: string;
  secretRef: string | null;
  handler: string | null;
  version: number;
  scopeKind: ToolScopeKind;
  scopeId: string;
  grantId: string;
}

export interface ToolSecretRefView {
  ref: string;
  label: string;
  source: "environment" | "integration";
  available: boolean;
}

/** Runtime-facing grant. `version` is the version pinned when the lease was issued. */
export interface LeaseToolGrant {
  id: string;
  url: string;
  version?: number;
  /** What the agent is told about a tool a plugin provides; built-in tools have their own prompt parts. */
  usage?: string;
}

/** A definition conflict or an invalid scope, surfaced as a 400 by the API. */
export class ToolInputError extends Error {}
