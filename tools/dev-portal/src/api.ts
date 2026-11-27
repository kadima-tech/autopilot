/**
 * The HTTP route reference: facts from the code (`routes.ts`), words from
 * `docs/portal/api-routes.json`. Every route needs a summary there, and a
 * summary for a route that no longer exists is an error.
 */
import path from "node:path";
import { code, generatedBanner, table } from "./markdown";
import type { Problem } from "./problem";
import { readJson } from "./repo";
import { readRoutes, routeKey, type RouteFact } from "./routes";

export const ROUTE_CATALOG = "docs/portal/api-routes.json";
export const ROUTES_PAGE = "docs/portal/reference/api-routes.md";

export interface RouteGroup {
  id: string;
  title: string;
  description: string;
  /** Path prefixes, segment by segment; `:name` matches any one segment. */
  match: string[];
}

export interface RouteCatalog {
  groups: RouteGroup[];
  routes: Record<string, string>;
}

export function readRouteCatalog(): RouteCatalog {
  return readJson<RouteCatalog>(ROUTE_CATALOG);
}

function segments(value: string): string[] {
  return value.split("/").filter(Boolean);
}

/** How many segments of `prefix` match the start of `routePath`, or -1. */
function prefixLength(prefix: string, routePath: string): number {
  const want = segments(prefix);
  const have = segments(routePath);
  if (want.length > have.length) return -1;
  for (let i = 0; i < want.length; i++) {
    if (!want[i]!.startsWith(":") && want[i] !== have[i]) return -1;
  }
  return want.length;
}

/** The group with the longest matching prefix. */
export function groupOf(route: RouteFact, groups: RouteGroup[]): RouteGroup | null {
  let best: RouteGroup | null = null;
  let bestLength = -1;
  for (const group of groups) {
    for (const prefix of group.match) {
      const length = prefixLength(prefix, route.path);
      if (length > bestLength) {
        best = group;
        bestLength = length;
      }
    }
  }
  return best;
}

export function authLabel(route: RouteFact): string {
  if (route.kind === "websocket") return "Worker token";
  return route.operator ? "Operator" : "Own credential";
}

/** `file` relative to the folder of `fromPage`. */
export function relativePath(fromPage: string, file: string): string {
  return path.posix.relative(path.posix.dirname(fromPage), file);
}

/** A link from a generated page to a source file, relative so it works on GitHub too. */
export function sourceLink(fromPage: string, file: string, label: string): string {
  return `[${label}](${relativePath(fromPage, file)})`;
}

function servedBy(route: RouteFact, page: string): string {
  if (route.rust) return sourceLink(page, route.rust, "Rust");
  return sourceLink(page, route.typescript!, "TypeScript");
}

export interface ApiReference {
  routes: RouteFact[];
  catalog: RouteCatalog;
  problems: Problem[];
}

export function readApiReference(): ApiReference {
  const { routes, problems: readProblems } = readRoutes();
  const catalog = readRouteCatalog();
  const problems: Problem[] = readProblems.map((problem) => ({ ...problem }));
  const keys = new Set(routes.map((route) => routeKey(route.method, route.path)));
  for (const route of routes) {
    const key = routeKey(route.method, route.path);
    const summary = catalog.routes[key];
    if (summary === undefined) {
      problems.push({
        file: ROUTE_CATALOG,
        message: `${key} (${route.typescript ?? route.rust}) has no summary. Add "${key}": "<what it does>" to "routes".`,
      });
    } else if (!summary.trim()) {
      problems.push({ file: ROUTE_CATALOG, message: `${key} has an empty summary.` });
    }
    if (!groupOf(route, catalog.groups)) {
      problems.push({ file: ROUTE_CATALOG, message: `${key} matches no group. Add its prefix to a group's "match".` });
    }
  }
  for (const key of Object.keys(catalog.routes)) {
    if (!keys.has(key)) {
      problems.push({ file: ROUTE_CATALOG, message: `"${key}" is described but no such route is registered. Remove it or fix the method and path.` });
    }
  }
  for (const group of catalog.groups) {
    if (!routes.some((route) => groupOf(route, catalog.groups) === group)) {
      problems.push({ file: ROUTE_CATALOG, message: `Group "${group.id}" has no routes. Remove it or fix its "match".` });
    }
  }
  return { routes, catalog, problems };
}

function routeRows(reference: ApiReference, routes: RouteFact[], page: string): string {
  return table(
    ["Route", "What it does", "Auth", "Served by"],
    routes.map((route) => [
      code(`${route.kind === "websocket" ? "WS" : route.method} ${route.path}`),
      reference.catalog.routes[routeKey(route.method, route.path)] ?? "",
      authLabel(route),
      servedBy(route, page),
    ]),
  );
}

export function renderRoutesPage(reference: ApiReference): string {
  const { routes, catalog } = reference;
  const rust = routes.filter((route) => route.rust).length;
  const sections = catalog.groups.map((group) => {
    const members = routes.filter((route) => groupOf(route, catalog.groups) === group);
    return [`## ${group.title}`, group.description, routeRows(reference, members, ROUTES_PAGE)].join("\n\n");
  });
  return [
    generatedBanner(`the route registrations and ${ROUTE_CATALOG}`),
    "",
    "# HTTP routes",
    "",
    `Every route the control plane answers: ${routes.length} in all, ${rust} of them served by the Rust server (\`apps/server\`) and the rest by the TypeScript API behind it. ` +
      "The list is read from the code that registers each route, so it cannot fall behind it; the summaries are kept in " +
      `[\`${ROUTE_CATALOG}\`](../api-routes.json), and \`pnpm docs:check\` fails when a route has none.`,
    "",
    "- **Auth.** *Operator*: the operator token as `Authorization: Bearer …`, or the session cookie from `POST /api/auth/login`; only enforced when `AUTOPILOT_API_TOKEN` is set. " +
      "*Own credential*: not behind the operator token, because the caller proves itself another way (a run's lease token, an MCP client token, a signed webhook, git's lease token) or the route is public. " +
      "*Worker token*: the worker's enrollment secret, checked in its hello.",
    "- **Served by.** Which process answers, linked to the file that registers the handler. A route the Rust server owns keeps its TypeScript handler as the reference the parity test holds it to; see [The Rust control plane](../../server.md).",
    "",
    ...sections.flatMap((section) => [section, ""]),
  ].join("\n");
}

/** `<!-- generated:routes /api/mcp -->`: the routes under a prefix, for a hand-written page. */
export function renderRoutesRegion(reference: ApiReference, prefix: string, page: string): string {
  const members = reference.routes.filter((route) => route.path === prefix || route.path.startsWith(`${prefix}/`));
  if (members.length === 0) throw new Error(`No routes under ${prefix}`);
  return table(
    ["Route", "What it does"],
    members.map((route) => [code(`${route.method} ${route.path}`), reference.catalog.routes[routeKey(route.method, route.path)] ?? ""]),
  ) + `\n\nAuth, the serving process and the source of each: [HTTP routes](${relativePath(page, ROUTES_PAGE)}).`;
}
