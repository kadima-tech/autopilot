import { CONTRACTS_SOURCE, contracts, type McpToolDefinition } from "./contracts";
import { code, firstSentence, generatedBanner, table, relativePath } from "./markdown";
import { fieldRows } from "./schema";

export const MCP_TOOLS_SOURCE = "crates/contracts/data/fixtures/constants.json";
export const MCP_SCOPES_SOURCE = `${CONTRACTS_SOURCE}/mcp.rs`;
export const MCP_TOOLS_PAGE = "docs/portal/reference/mcp-tools.md";

export function mcpTools(): McpToolDefinition[] {
  return contracts().mcp.tools;
}

function writes(tool: McpToolDefinition): string {
  return tool.annotations.readOnlyHint ? "no" : "yes";
}

const HOLDERS = ["client", "run", "device"];

function holders(tool: McpToolDefinition): string {
  return (tool.holders ?? HOLDERS).map(code).join(", ");
}

export function renderMcpToolsRegion(page: string): string {
  return (
    table(
      ["Tool", "Scope", "Tokens", "Writes", "What it does"],
      mcpTools().map((tool) => [
        `[${code(tool.name)}](${relativePath(page, MCP_TOOLS_PAGE)}#${tool.name})`,
        tool.requiredScopes.map(code).join(", "),
        holders(tool),
        writes(tool),
        firstSentence(tool.description),
      ]),
    ) + `\n\nThe full descriptions and input schemas are in the [MCP tool reference](${relativePath(page, MCP_TOOLS_PAGE)}).`
  );
}

export function renderMcpScopesRegion(): string {
  return table(
    ["Scope", "Shown as", "In a new grant"],
    contracts().mcp.scopes.map((scope) => [code(scope.scope), scope.label, scope.default ? "yes" : "no: turned on per client"]),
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
      "(`isError: true`), not a protocol error. **Tokens** says who may call it: `client` is an MCP client token, " +
      "`run` a run's own token, `device` a connected worker's device token, `turn` the token of a review or discovery " +
      "turn and `breakout` that of a breakout's own agent. How they work is in [External MCP clients](../../mcp.md).",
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
        ["Scope", "Tokens", "Read-only", "Idempotent", "Destructive"],
        [[
          tool.requiredScopes.map(code).join(", "),
          holders(tool),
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
