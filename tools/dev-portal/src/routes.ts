import { read, walk } from "./repo";

export interface RouteFact {
  method: string;
  path: string;
  kind: "http" | "websocket";
  rust: string;
  operator: boolean;
}

export function routeShape(path: string): string {
  return path
    .split("/")
    .map((segment) => (segment.startsWith(":") || segment === "*" || /^\{[^}]+\}$/.test(segment) ? "{}" : segment))
    .join("/");
}

export function routeKey(method: string, path: string): string {
  return `${method.toUpperCase()} ${path}`;
}

interface Registration {
  method: string;
  path: string;
  kind: "http" | "websocket";
  file: string;
}

const AUTH_SOURCE = "apps/server/src/auth.rs";

interface PublicRule {
  path: string;
  prefix: boolean;
  method: string | null;
}

function publicRules(): PublicRule[] {
  const text = read(AUTH_SOURCE);
  const body = /fn is_public_route\b[^]*?\n}/.exec(text)?.[0];
  if (!body) throw new Error(`${AUTH_SOURCE}: no is_public_route`);
  const rules: PublicRule[] = [];
  const clause = /(?<!!)pathname(?: == "([^"]+)"|\.starts_with\("([^"]+)"\))(?: && method == Method::([A-Z]+))?/g;
  for (const match of body.matchAll(clause)) {
    const exact = match[1];
    rules.push({ path: exact ?? match[2]!, prefix: exact === undefined, method: match[3] ?? null });
  }
  if (!rules.length) throw new Error(`${AUTH_SOURCE}: is_public_route has no clauses this reader knows`);
  return rules;
}

export function isPublicRoute(method: string, path: string, rules: PublicRule[] = publicRules()): boolean {
  const pathname = path.split("?")[0] ?? "";
  if (!pathname.startsWith("/api/") && pathname !== "/api") return true;
  return rules.some(
    (rule) => (rule.prefix ? pathname.startsWith(rule.path) : pathname === rule.path) && (rule.method === null || rule.method === method),
  );
}

function rustRegistrations(): Registration[] {
  const found: Registration[] = [];
  for (const file of walk("apps/server/src", (name) => name.endsWith(".rs"))) {
    const text = read(file);
    for (const match of text.matchAll(/\.route\(\s*"([^"]+)"\s*,/g)) {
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
      const handler = /\bget\(\s*(\w+)\s*\)/.exec(router)?.[1];
      const websocket = handler !== undefined && new RegExp(`fn ${handler}\\b[^]*?\\n}`).exec(text)?.[0].includes("ws::accept(") === true;
      for (const method of new Set(methods)) found.push({ method, path, kind: websocket && method === "GET" ? "websocket" : "http", file });
    }
  }
  return found;
}

export function readRoutes(): RouteFact[] {
  const byShape = new Map<string, RouteFact>();
  const order = (method: string) => ["GET", "POST", "PUT", "PATCH", "DELETE"].indexOf(method);
  const rules = publicRules();
  for (const registration of rustRegistrations()) {
    const shape = routeKey(registration.method, routeShape(registration.path));
    if (byShape.has(shape)) continue;
    byShape.set(shape, {
      method: registration.method,
      path: registration.path,
      kind: registration.kind,
      rust: registration.file,
      operator: !isPublicRoute(registration.method, registration.path, rules),
    });
  }
  return [...byShape.values()].sort((a, b) => a.path.localeCompare(b.path) || order(a.method) - order(b.method));
}
