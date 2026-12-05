/**
 * The HTTP surface, read from the code that registers it.
 *
 * TypeScript routes are the built-in plugins' Fastify registrations
 * (`plugins/*`), which the server's plugin host serves; Rust routes are the
 * axum `.route(...)` calls in `apps/server/src`. A registration this reader cannot understand is an
 * error, never a silent omission, so the reference can not miss a route.
 */
import ts from "typescript";
import { isPublicRoute } from "../../../apps/api/src/domain/auth";
import { isTestFile, read, walk } from "./repo";

export const HTTP_METHODS = ["get", "post", "put", "patch", "delete"] as const;

/** The names Fastify instances go by where routes are registered. */
const ROUTER_NAMES = new Set(["app", "scope", "fastify", "instance", "server"]);

export interface RouteFact {
  method: string;
  /** As the TypeScript API writes it (`/api/projects/:id`), else converted from axum's `{id}`. */
  path: string;
  /** The transport: a plain request, or the worker's WebSocket. */
  kind: "http" | "websocket";
  /** Where a built-in plugin's TypeScript handler is registered, if there is one. */
  typescript: string | null;
  /** Where the Rust handler is registered, if there is one. */
  rust: string | null;
  /** True when the operator token (or its session cookie) is required. */
  operator: boolean;
}

export interface RouteProblem {
  file: string;
  line: number;
  message: string;
}

/** Path shape for matching TypeScript and Rust registrations: parameters become `{}`. */
export function routeShape(path: string): string {
  return path
    .split("/")
    .map((segment) => (segment.startsWith(":") || segment === "*" || /^\{[^}]+\}$/.test(segment) ? "{}" : segment))
    .join("/");
}

export function routeKey(method: string, path: string): string {
  return `${method.toUpperCase()} ${path}`;
}

function typescriptSources(): string[] {
  const isSource = (file: string) => /\.(ts|mts)$/.test(file) && !file.endsWith(".d.ts") && !isTestFile(file);
  return walk("plugins", isSource);
}

/** `const NAME = "literal"` across the sources, for paths built from constants. */
function stringConstants(files: Map<string, ts.SourceFile>): Map<string, string> {
  const constants = new Map<string, string>();
  for (const source of files.values()) {
    const visit = (node: ts.Node) => {
      if (ts.isVariableDeclaration(node) && ts.isIdentifier(node.name) && node.initializer) {
        if (ts.isStringLiteral(node.initializer) || ts.isNoSubstitutionTemplateLiteral(node.initializer)) {
          constants.set(node.name.text, node.initializer.text);
        }
      }
      ts.forEachChild(node, visit);
    };
    visit(source);
  }
  return constants;
}

function resolvePath(node: ts.Expression, constants: Map<string, string>): string | null {
  if (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) return node.text;
  if (ts.isIdentifier(node)) return constants.get(node.text) ?? null;
  if (ts.isTemplateExpression(node)) {
    let text = node.head.text;
    for (const span of node.templateSpans) {
      const value = resolvePath(span.expression, constants);
      if (value === null) return null;
      text += value + span.literal.text;
    }
    return text;
  }
  if (ts.isBinaryExpression(node) && node.operatorToken.kind === ts.SyntaxKind.PlusToken) {
    const left = resolvePath(node.left, constants);
    const right = resolvePath(node.right, constants);
    return left === null || right === null ? null : left + right;
  }
  return null;
}

interface Registration {
  method: string;
  path: string;
  kind: "http" | "websocket";
  file: string;
}

function typescriptRegistrations(problems: RouteProblem[]): Registration[] {
  const files = new Map<string, ts.SourceFile>();
  for (const file of typescriptSources()) {
    files.set(file, ts.createSourceFile(file, read(file), ts.ScriptTarget.Latest, true));
  }
  const constants = stringConstants(files);
  const found: Registration[] = [];
  for (const [file, source] of files) {
    const line = (node: ts.Node) => source.getLineAndCharacterOfPosition(node.getStart()).line + 1;
    const visit = (node: ts.Node) => {
      if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression)) {
        const receiver = node.expression.expression;
        const method = node.expression.name.text;
        const onRouter = ts.isIdentifier(receiver) && ROUTER_NAMES.has(receiver.text);
        if (onRouter && method === "route") {
          problems.push({
            file,
            line: line(node),
            message: `\`${receiver.getText()}.route({...})\` is not read by tools/dev-portal/src/routes.ts; register with ${receiver.getText()}.get/post/... or teach the reader this form.`,
          });
        }
        if (onRouter && (HTTP_METHODS as readonly string[]).includes(method) && node.arguments.length >= 2) {
          const first = node.arguments[0]!;
          const resolved = resolvePath(first, constants);
          if (resolved === null) {
            problems.push({
              file,
              line: line(node),
              message: `Cannot work out the path of this route (${first.getText()}). Use a string literal or a string constant.`,
            });
          } else if (resolved.startsWith("/")) {
            found.push({ method: method.toUpperCase(), path: resolved, kind: "http", file });
          }
        }
      }
      // The worker's WebSocket: `new WebSocketServer({ server, path: "/api/worker" })`.
      if (ts.isNewExpression(node) && node.expression.getText() === "WebSocketServer") {
        const options = node.arguments?.[0];
        if (options && ts.isObjectLiteralExpression(options)) {
          for (const property of options.properties) {
            if (ts.isPropertyAssignment(property) && property.name.getText() === "path") {
              const resolved = resolvePath(property.initializer, constants);
              if (resolved) found.push({ method: "GET", path: resolved, kind: "websocket", file });
            }
          }
        }
      }
      ts.forEachChild(node, visit);
    };
    visit(source);
  }
  return found;
}

function rustRegistrations(): Registration[] {
  const found: Registration[] = [];
  for (const file of walk("apps/server/src", (name) => name.endsWith(".rs"))) {
    const text = read(file);
    for (const match of text.matchAll(/\.route\(\s*"([^"]+)"\s*,/g)) {
      // The method router runs to the call's closing parenthesis.
      let depth = 1;
      let end = match.index! + match[0].length;
      while (end < text.length && depth > 0) {
        if (text[end] === "(") depth++;
        else if (text[end] === ")") depth--;
        end++;
      }
      const router = text.slice(match.index! + match[0].length, end - 1);
      const methods = [...router.matchAll(/\b(get|post|put|patch|delete)\s*\(/g)].map((m) => m[1]!.toUpperCase());
      const path = match[1]!.replace(/\{([^}]+)\}/g, ":$1");
      // A GET whose handler takes the socket (`ws::accept`) is a WebSocket, as the worker's is.
      const handler = /\bget\(\s*(\w+)\s*\)/.exec(router)?.[1];
      const websocket = handler !== undefined && new RegExp(`fn ${handler}\\b[^]*?\\n}`).exec(text)?.[0].includes("ws::accept(") === true;
      for (const method of new Set(methods)) found.push({ method, path, kind: websocket && method === "GET" ? "websocket" : "http", file });
    }
  }
  return found;
}

export interface RouteTable {
  routes: RouteFact[];
  problems: RouteProblem[];
}

/** Every route the control plane answers, TypeScript and Rust merged, sorted by path then method. */
export function readRoutes(): RouteTable {
  const problems: RouteProblem[] = [];
  const byShape = new Map<string, RouteFact>();
  const order = (method: string) => ["GET", "POST", "PUT", "PATCH", "DELETE"].indexOf(method);
  const add = (registration: Registration, side: "typescript" | "rust") => {
    const shape = routeKey(registration.method, routeShape(registration.path));
    const existing = byShape.get(shape);
    if (existing) {
      // TypeScript registrations are read first, so the TypeScript spelling of the path is kept.
      existing[side] ??= registration.file;
      return;
    }
    byShape.set(shape, {
      method: registration.method,
      path: registration.path,
      kind: registration.kind,
      typescript: side === "typescript" ? registration.file : null,
      rust: side === "rust" ? registration.file : null,
      operator: !isPublicRoute(registration.method, registration.path),
    });
  };
  for (const registration of typescriptRegistrations(problems)) add(registration, "typescript");
  for (const registration of rustRegistrations()) add(registration, "rust");
  const routes = [...byShape.values()].sort(
    (a, b) => a.path.localeCompare(b.path) || order(a.method) - order(b.method),
  );
  return { routes, problems };
}
