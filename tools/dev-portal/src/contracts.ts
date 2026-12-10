/**
 * The wire contract as `crates/contracts` exports it (`pnpm contracts:docs`
 * writes `tools/dev-portal/contracts.json`).
 */
import { readFileSync } from "node:fs";
import type { JsonSchema } from "./schema";

export const CONTRACTS_FILE = "tools/dev-portal/contracts.json";
export const CONTRACTS_SOURCE = "crates/contracts/src";

export interface CommandContract {
  type: string;
  description: string;
  payload: JsonSchema;
}

export interface McpToolDefinition {
  name: string;
  title?: string;
  description: string;
  inputSchema: JsonSchema;
  annotations: { readOnlyHint?: boolean; destructiveHint?: boolean; idempotentHint?: boolean; openWorldHint?: boolean };
  requiredScopes: string[];
}

export interface Contracts {
  commands: CommandContract[];
  mcp: { tools: McpToolDefinition[]; scopes: Array<{ scope: string; label: string; default: boolean }> };
  stream: Array<{ kind: string; fields: string[]; description: string }>;
  plugins: {
    manifestFile: string;
    manifestVersion: number;
    serverApiVersion: number;
    workerApiVersion: number;
    contributionKinds: string[];
    approvedPermissions: string[];
    permissions: { workerExecute: string; agentsExtend: string; tasksWrite: string };
  };
  schemas: Record<string, JsonSchema>;
}

let loaded: Contracts | null = null;

export function contracts(): Contracts {
  loaded ??= JSON.parse(readFileSync(new URL("../contracts.json", import.meta.url), "utf8")) as Contracts;
  return loaded;
}

const REF = "#/components/schemas/";

/** A schema with its `$ref`s replaced by the components they name, `depth` levels down. */
export function inline(schema: JsonSchema, depth = 4): JsonSchema {
  if (!schema || typeof schema !== "object") return schema;
  if (Array.isArray(schema)) return schema.map((item) => inline(item, depth));
  if (typeof schema.$ref === "string" && schema.$ref.startsWith(REF)) {
    if (depth <= 0) return {};
    const { $ref, ...rest } = schema;
    const target = contracts().schemas[$ref.slice(REF.length)];
    return { ...inline(target ?? {}, depth - 1), ...rest };
  }
  if (Array.isArray(schema.allOf) && schema.allOf.length === 1) {
    const { allOf, ...rest } = schema;
    return { ...inline(allOf[0], depth), ...rest };
  }
  const out: JsonSchema = {};
  for (const [key, value] of Object.entries(schema)) out[key] = value && typeof value === "object" ? inline(value, depth) : value;
  return out;
}

/** A named component, inlined for a field table. */
export function component(name: string): JsonSchema {
  const schema = contracts().schemas[name];
  if (!schema) throw new Error(`${CONTRACTS_FILE}: no component ${name}`);
  return inline(schema);
}

