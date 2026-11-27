/**
 * The MCP reference: the tools, their input schemas and the scopes, read from
 * `MCP_TOOLS` in the API and `MCP_SCOPES` in the contracts.
 */
import { MCP_DEFAULT_SCOPES, MCP_SCOPE_LABELS, MCP_SCOPES } from "@autopilot/contracts";
import { MCP_TOOLS, type McpToolDefinition } from "../../../apps/api/src/domain/mcp";
import { relativePath } from "./api";
import { code, firstSentence, generatedBanner, table } from "./markdown";
import { fieldRows } from "./schema";

export const MCP_TOOLS_SOURCE = "apps/api/src/domain/mcp.ts";
export const MCP_SCOPES_SOURCE = "packages/contracts/src/mcp.ts";
export const MCP_TOOLS_PAGE = "docs/portal/reference/mcp-tools.md";

export function mcpTools(): McpToolDefinition[] {
  return MCP_TOOLS;
}

function writes(tool: McpToolDefinition): string {
  return tool.annotations.readOnlyHint ? "no" : "yes";
}

/** `<!-- generated:mcp-tools -->`: one line per tool. */
export function renderMcpToolsRegion(page: string): string {
  return (
    table(
      ["Tool", "Scope", "Writes", "What it does"],
      mcpTools().map((tool) => [
        `[${code(tool.name)}](${relativePath(page, MCP_TOOLS_PAGE)}#${tool.name})`,
        tool.requiredScopes.map(code).join(", "),
        writes(tool),
        firstSentence(tool.description),
      ]),
    ) + `\n\nThe full descriptions and input schemas are in the [MCP tool reference](${relativePath(page, MCP_TOOLS_PAGE)}).`
  );
}

/** `<!-- generated:mcp-scopes -->`: every scope, its label, and whether a new grant includes it. */
export function renderMcpScopesRegion(): string {
  return table(
    ["Scope", "Shown as", "In a new grant"],
    MCP_SCOPES.map((scope) => [
      code(scope),
      MCP_SCOPE_LABELS[scope],
      MCP_DEFAULT_SCOPES.includes(scope) ? "yes" : "no: turned on per client",
    ]),
  );
}

export function renderMcpToolsPage(): string {
  const lines = [
    generatedBanner(`MCP_TOOLS in ${MCP_TOOLS_SOURCE} and MCP_SCOPES in ${MCP_SCOPES_SOURCE}`),
    "",
    "# MCP tool reference",
    "",
    "What `tools/list` returns from `POST /api/mcp`, tool by tool. Each tool states the scope it needs in " +
      "`_meta.autopilot.requiredScopes`; a call without that scope on the project is refused with a readable reason " +
      "(`isError: true`), not a protocol error. How clients, tokens and grants work is in [External MCP clients](../../mcp.md).",
    "",
    "## Scopes",
    "",
    renderMcpScopesRegion(),
    "",
  ];
  for (const tool of mcpTools()) {
    const annotations = tool.annotations;
    lines.push(
      `## ${tool.name}`,
      "",
      `**${tool.title}.** ${tool.description}`,
      "",
      table(
        ["Scope", "Read-only", "Idempotent", "Destructive"],
        [[
          tool.requiredScopes.map(code).join(", "),
          annotations.readOnlyHint ? "yes" : "no",
          annotations.idempotentHint ? "yes" : "no",
          annotations.destructiveHint ? "yes" : "no",
        ]],
      ),
      "",
    );
    const rows = fieldRows(tool.inputSchema);
    if (rows.length === 0) lines.push("Takes no arguments.", "");
    else
      lines.push(
        table(
          ["Argument", "Type", "Required", "Description"],
          rows.map((row) => [code(row.name), row.type, row.required ? "yes" : "", row.description]),
        ),
        "",
      );
    lines.push(
      "```json",
      JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: tool.name, arguments: exampleArguments(tool) } }, null, 2),
      "```",
      "",
    );
  }
  return lines.join("\n");
}

/** A `tools/call` body with the required arguments filled in with placeholders. */
function exampleArguments(tool: McpToolDefinition): Record<string, unknown> {
  const schema = tool.inputSchema as { properties?: Record<string, any>; required?: string[] };
  const example: Record<string, unknown> = {};
  for (const name of schema.required ?? []) {
    const property = schema.properties?.[name] ?? {};
    example[name] =
      property.type === "object"
        ? Object.fromEntries((property.required ?? []).map((key: string) => [key, `<${key}>`]))
        : property.type === "number"
          ? 1
          : `<${name}>`;
  }
  return example;
}
