import { MCP_TOOLS } from "@autopilot/contracts";
import { redactMcpText, type McpService } from "./domain/mcp";
import { McpRefusal } from "./domain/mcp-access";

type Row = Record<string, any>;
type JsonRpcId = string | number | null;

export interface McpHttpResult {
  status: number;
  body: unknown;
  headers?: Record<string, string>;
}

const SUPPORTED_PROTOCOL_VERSIONS = ["2025-03-26", "2024-11-05"] as const;
const DEFAULT_PROTOCOL_VERSION = "2025-03-26";

function rpcError(id: JsonRpcId, code: number, message: string) {
  return { jsonrpc: "2.0", id, error: { code, message } };
}

function safeText(value: unknown, token: string): string {
  let text = redactMcpText(typeof value === "string" ? value : JSON.stringify(value));
  if (token) text = text.split(token).join("[redacted MCP token]");
  return text;
}

function bearerToken(header: string | undefined): { present: boolean; token: string } {
  const raw = String(header ?? "").trim();
  const match = /^Bearer\s+(.+)$/i.exec(raw);
  if (!match) return { present: false, token: "" };
  return { present: true, token: match[1]!.trim() };
}

function parseBody(value: unknown): unknown {
  if (typeof value === "string") {
    if (!value.trim()) throw new SyntaxError("empty body");
    return JSON.parse(value);
  }
  return value;
}

function isRequest(value: unknown): value is { jsonrpc?: string; id?: JsonRpcId; method?: string; params?: any } {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

/**
 * The stateless Streamable-HTTP-shaped MCP transport.
 *
 * JSON-RPC over one POST is the portable subset every MCP client understands;
 * no session is stored, so revocation can only affect the next request. The
 * bearer token is resolved before any method runs, including `initialize`.
 */
export async function handleMcpRequest(
  service: McpService,
  authorization: string | undefined,
  rawBody: unknown,
): Promise<McpHttpResult> {
  const bearer = bearerToken(authorization);
  if (!bearer.present) {
    return {
      status: 401,
      headers: { "www-authenticate": "Bearer" },
      body: rpcError(null, -32001, "Authentication required: send an MCP client token as Authorization: Bearer <token>."),
    };
  }
  const client = await service.authenticate(bearer.token);
  if (!client) {
    return {
      status: 401,
      headers: { "www-authenticate": "Bearer" },
      body: rpcError(null, -32001, "This MCP client token is invalid or has been revoked."),
    };
  }

  let body: unknown;
  try {
    body = parseBody(rawBody);
  } catch {
    return { status: 400, body: rpcError(null, -32700, "Parse error.") };
  }

  const batch = Array.isArray(body);
  const requests: unknown[] = Array.isArray(body) ? body : [body];
  if (requests.length === 0) {
    return { status: 400, body: rpcError(null, -32600, "Invalid Request: empty batch.") };
  }

  const responses: unknown[] = [];
  for (const request of requests) {
    if (!isRequest(request)) {
      responses.push(rpcError(null, -32600, "Invalid Request."));
      continue;
    }
    const id = request.id ?? null;
    const isNotification = request.id === undefined;
    const method = typeof request.method === "string" ? request.method : "";
    if (!method) {
      responses.push(rpcError(id, -32600, "Invalid Request: method is required."));
      continue;
    }

    try {
      const result = await runMethod(service, client, method, request.params, bearer.token);
      if (isNotification) continue;
      responses.push({ jsonrpc: "2.0", id, result });
    } catch (err) {
      if (isNotification) continue;
      if (err instanceof McpRefusal) {
        // A tool refusal is a successful JSON-RPC exchange with an error result;
        // it is not a protocol failure and never includes the bearer token.
        responses.push({
          jsonrpc: "2.0",
          id,
          result: {
            content: [{ type: "text", text: safeText(err.message, bearer.token) }],
            structuredContent: { ok: false, error: safeText(err.message, bearer.token) },
            isError: true,
          },
        });
        continue;
      }
      if (err instanceof MethodNotFound) {
        responses.push(rpcError(id, -32601, safeText(err.message, bearer.token)));
        continue;
      }
      const message = safeText(err instanceof Error ? err.message : String(err), bearer.token);
      responses.push({
        jsonrpc: "2.0",
        id,
        result: {
          content: [{ type: "text", text: message }],
          structuredContent: { ok: false, error: message },
          isError: true,
        },
      });
    }
  }

  if (responses.length === 0) return { status: 202, body: null };
  return { status: 200, body: batch ? responses : responses[0] };
}

class MethodNotFound extends Error {}

async function runMethod(
  service: McpService,
  client: Row,
  method: string,
  params: any,
  token: string,
): Promise<unknown> {
  if (method === "initialize") {
    const requested = typeof params?.protocolVersion === "string" ? params.protocolVersion : "";
    const protocolVersion = (SUPPORTED_PROTOCOL_VERSIONS as readonly string[]).includes(requested)
      ? requested
      : DEFAULT_PROTOCOL_VERSION;
    return {
      protocolVersion,
      capabilities: { tools: { listChanged: false } },
      serverInfo: { name: "autopilot", version: "0.1.0" },
      instructions:
        "Autopilot exposes project-scoped tools to authenticated clients. " +
        "Reading projects and tickets, creating notes, proposing eligible work and creating projects are separate permissions. " +
        "Work proposals obey the project's existing autonomy: Delegate may start through the normal gate; " +
        "Review and Board leave a human approval. This server is not a database and not the GitHub integration.",
    };
  }
  if (method === "ping") return {};
  if (method === "notifications/initialized" || method === "notifications/cancelled") return null;
  if (method === "tools/list") {
    return {
      tools: MCP_TOOLS.map((tool) => ({
        name: tool.name,
        title: tool.title,
        description: tool.description,
        inputSchema: tool.inputSchema,
        annotations: tool.annotations,
        _meta: { autopilot: { requiredScopes: tool.requiredScopes } },
      })),
    };
  }
  if (method === "tools/call") {
    const name = typeof params?.name === "string" ? params.name : "";
    if (!name) throw new McpRefusal("tools/call requires a tool name.");
    const input = params?.arguments && typeof params.arguments === "object" ? params.arguments : {};
    try {
      const result = await service.call(client, name, input);
      const payload = result.result;
      const text = safeText(payload, token);
      return {
        content: [{ type: "text", text }],
        structuredContent: payload,
        isError: false,
      };
    } catch (err) {
      if (err instanceof McpRefusal) throw err;
      throw new McpRefusal(safeText(err instanceof Error ? err.message : String(err), token));
    }
  }
  throw new MethodNotFound(`Method not found: ${method}`);
}
