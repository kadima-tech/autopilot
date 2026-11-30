/**
 * The HTTP API reference as OpenAPI 3.1.
 *
 * Written by hand, one file per area, in `docs/api/`: `openapi.yaml` holds what
 * every area shares (info, security schemes, common responses) and lists the
 * areas in order; `docs/api/<area>.yaml` documents that area's routes. The
 * code supplies everything else, so it is never restated:
 *
 * - which routes exist (`routes.ts`): every registered route must be
 *   documented, and nothing else;
 * - who may call each (`isPublicRoute`) and which process serves it;
 * - the schemas of named types: a `$ref` to `#/components/schemas/Foo` that
 *   no area defines is generated from the contracts' zod schema or TypeScript
 *   type of that name (`typeschema.ts`).
 *
 * The bundle is written to `docs/portal/reference/openapi.json`, which the
 * portal renders and publishes, and which the contract tests
 * (`src/contract/*.test.ts`) hold the running API to.
 */
import { readdirSync } from "node:fs";
import { code, relativePath, table } from "./markdown";
import { parse as parseYaml } from "yaml";
import { specValidator } from "./openapi-validate";
import type { Problem } from "./problem";
import { abs, read } from "./repo";
import { readRoutes, routeKey, routeShape, type RouteFact } from "./routes";
import type { JsonSchema } from "./schema";
import { typeComponents } from "./typeschema";

export const API_DIR = "docs/api";
export const API_BASE = `${API_DIR}/openapi.yaml`;
export const OPENAPI_JSON = "docs/portal/reference/openapi.json";
export const METHODS = ["get", "post", "put", "patch", "delete"] as const;

/** The credentials an operator route accepts; added to every route `isPublicRoute` does not exempt. */
const OPERATOR_SECURITY = [{ operatorToken: [] }, { operatorSession: [] }];

export interface OperationRef {
  method: string;
  /** The OpenAPI path, `/api/projects/{id}`. */
  path: string;
  /** The area file it is documented in. */
  file: string;
  area: string;
  operation: JsonSchema;
}

export interface Bundle {
  spec: JsonSchema;
  operations: OperationRef[];
  problems: Problem[];
}

interface AreaFile {
  tag: { name: string; description?: string };
  paths?: Record<string, Record<string, JsonSchema>>;
  components?: Record<string, Record<string, JsonSchema>>;
}

function loadYaml<T>(file: string, problems: Problem[]): T | null {
  try {
    return parseYaml(read(file)) as T;
  } catch (error) {
    problems.push({ file, message: `Not valid YAML: ${(error as Error).message}`, check: "openapi" });
    return null;
  }
}

/** Every `$ref` string anywhere in a value. */
function refsIn(value: unknown, found = new Set<string>()): Set<string> {
  if (Array.isArray(value)) value.forEach((item) => refsIn(item, found));
  else if (value && typeof value === "object") {
    for (const [key, child] of Object.entries(value)) {
      if (key === "$ref" && typeof child === "string") found.add(child);
      else refsIn(child, found);
    }
  }
  return found;
}

function pointer(spec: JsonSchema, ref: string): unknown {
  if (!ref.startsWith("#/")) return undefined;
  return ref
    .slice(2)
    .split("/")
    .map((part) => part.replace(/~1/g, "/").replace(/~0/g, "~"))
    .reduce<unknown>((node, key) => (node && typeof node === "object" ? (node as JsonSchema)[key] : undefined), spec);
}

/** Follows `$ref`s to the object they name. */
export function resolve<T = JsonSchema>(spec: JsonSchema, value: unknown): T {
  let current = value as JsonSchema;
  for (let i = 0; i < 10 && current && typeof current.$ref === "string"; i++) current = pointer(spec, current.$ref) as JsonSchema;
  return current as T;
}

function sortObject<T>(value: Record<string, T>, order?: (a: string, b: string) => number): Record<string, T> {
  return Object.fromEntries(Object.entries(value).sort(([a], [b]) => (order ? order(a, b) : a.localeCompare(b))));
}

export function bundleOpenApi(): Bundle {
  const problems: Problem[] = [];
  const base = loadYaml<JsonSchema>(API_BASE, problems) ?? {};
  const areaIds: string[] = base["x-areas"] ?? [];
  const onDisk = readdirSync(abs(API_DIR))
    .filter((name) => name.endsWith(".yaml") && name !== "openapi.yaml")
    .map((name) => name.replace(/\.yaml$/, ""));
  for (const id of onDisk) if (!areaIds.includes(id)) problems.push({ file: API_BASE, message: `${API_DIR}/${id}.yaml is not listed in "x-areas".`, check: "openapi" });
  for (const id of areaIds) if (!onDisk.includes(id)) problems.push({ file: API_BASE, message: `"x-areas" lists ${id}, but ${API_DIR}/${id}.yaml does not exist.`, check: "openapi" });

  const spec: JsonSchema = { ...base, tags: [], paths: {}, components: structuredClone(base.components ?? {}) };
  delete spec["x-areas"];
  spec.components.schemas ??= {};
  const operations: OperationRef[] = [];

  for (const id of areaIds.filter((area) => onDisk.includes(area))) {
    const file = `${API_DIR}/${id}.yaml`;
    const area = loadYaml<AreaFile>(file, problems);
    if (!area) continue;
    if (!area.tag?.name) problems.push({ file, message: 'An area file needs `tag: { name, description }`.', check: "openapi" });
    spec.tags.push({ name: area.tag?.name ?? id, description: area.tag?.description ?? "", "x-area": id });
    for (const [kind, entries] of Object.entries(area.components ?? {})) {
      spec.components[kind] ??= {};
      for (const [name, value] of Object.entries(entries ?? {})) {
        if (spec.components[kind][name]) problems.push({ file, message: `components.${kind}.${name} is defined in more than one file.`, check: "openapi" });
        spec.components[kind][name] = value;
      }
    }
    for (const [path, item] of Object.entries(area.paths ?? {})) {
      for (const [method, operation] of Object.entries(item ?? {})) {
        if (!(METHODS as readonly string[]).includes(method)) {
          problems.push({ file, message: `${path}: "${method}" is not an HTTP method this reference documents.`, check: "openapi" });
          continue;
        }
        spec.paths[path] ??= {};
        if (spec.paths[path][method]) {
          problems.push({ file, message: `${method.toUpperCase()} ${path} is documented in more than one file.`, check: "openapi" });
          continue;
        }
        const op = { ...operation, tags: [area.tag?.name ?? id] };
        spec.paths[path][method] = op;
        operations.push({ method, path, file, area: id, operation: op });
      }
    }
  }

  // The routes the code registers: each documented exactly once, with who may call it and who serves it.
  const { routes, problems: routeProblems } = readRoutes();
  problems.push(...routeProblems.map((problem) => ({ ...problem, check: "openapi" })));
  const byShape = new Map<string, RouteFact>(routes.map((route) => [routeKey(route.method, routeShape(route.path)), route]));
  const documented = new Set<string>();
  for (const ref of operations) {
    const key = routeKey(ref.method, routeShape(ref.path));
    const route = byShape.get(key);
    const label = `${ref.method.toUpperCase()} ${ref.path}`;
    if (!route) {
      problems.push({ file: ref.file, message: `${label} is documented, but the API registers no such route. Remove it, or fix its method or path.`, check: "openapi" });
      continue;
    }
    documented.add(key);
    const op = ref.operation;
    op["x-served-by"] = route.rust ? "rust" : "typescript";
    op["x-source"] = route.rust ?? route.typescript;
    if (route.kind === "websocket") op["x-websocket"] = true;
    if (route.operator && route.kind !== "websocket") {
      if (op.security !== undefined) {
        problems.push({ file: ref.file, message: `${label} takes the operator token, which the reference adds itself: remove its \`security\`.`, check: "openapi" });
      }
      op.security = OPERATOR_SECURITY;
      op.responses ??= {};
      if (op.responses["401"]) {
        problems.push({ file: ref.file, message: `${label}: the 401 of an operator route is added by the reference itself; remove it.`, check: "openapi" });
      }
      op.responses["401"] = { $ref: "#/components/responses/Unauthorized", "x-from-code": true };
    } else if (op.security === undefined) {
      problems.push({ file: ref.file, message: `${label} is not behind the operator token: say what it takes instead with \`security\` (\`[]\` when it is public).`, check: "openapi" });
    }
  }
  for (const route of routes) {
    if (!documented.has(routeKey(route.method, routeShape(route.path)))) {
      const where = route.typescript ?? route.rust;
      problems.push({ file: API_DIR, message: `${route.method} ${route.path} (${where}) is not documented. Add it to the area file its path belongs to.`, check: "openapi" });
    }
  }

  // Schemas the areas name but do not define come from the code's types.
  const types = typeComponents();
  const pending = [...refsIn(spec)].filter((ref) => ref.startsWith("#/components/schemas/"));
  const missing = new Set<string>();
  for (const ref of pending) {
    const name = ref.slice("#/components/schemas/".length);
    if (spec.components.schemas[name]) continue;
    try {
      if (!types.request(name)) missing.add(name);
    } catch (error) {
      problems.push({ file: API_DIR, message: (error as Error).message, check: "openapi" });
    }
  }
  for (const [name, schema] of types.schemas) spec.components.schemas[name] ??= schema;
  for (const name of missing) {
    problems.push({ file: API_DIR, message: `#/components/schemas/${name} is neither defined in ${API_DIR} nor a zod schema or type exported by the contracts.`, check: "openapi" });
  }
  for (const ref of refsIn(spec)) {
    if (ref.startsWith("#/components/schemas/") && missing.has(ref.slice(21))) continue;
    if (pointer(spec, ref) === undefined) problems.push({ file: API_DIR, message: `${ref} does not resolve.`, check: "openapi" });
  }

  // Deterministic output: paths in path order, methods in the usual order, components by name.
  const methodOrder = (a: string, b: string) => METHODS.indexOf(a as never) - METHODS.indexOf(b as never);
  spec.paths = sortObject(
    Object.fromEntries(Object.entries(spec.paths as Record<string, Record<string, JsonSchema>>).map(([path, item]) => [path, sortObject(item, methodOrder)])),
  );
  for (const kind of Object.keys(spec.components)) spec.components[kind] = sortObject(spec.components[kind]);

  problems.push(...checkOperations(spec, operations));
  return { spec, operations, problems };
}

/** Each operation is complete and each example fits its schema. */
function checkOperations(spec: JsonSchema, operations: OperationRef[]): Problem[] {
  const problems: Problem[] = [];
  const validator = specValidator(spec);
  const report = (ref: OperationRef, message: string) =>
    problems.push({ file: ref.file, message: `${ref.method.toUpperCase()} ${ref.path}: ${message}`, check: "openapi" });

  for (const ref of operations) {
    const op = ref.operation;
    if (!op.summary) report(ref, "needs a `summary`.");
    const parameters = ((op.parameters ?? []) as JsonSchema[]).map((parameter) => resolve(spec, parameter));
    const pathNames = [...ref.path.matchAll(/\{([^}]+)\}/g)].map((match) => match[1]!);
    for (const name of pathNames) {
      if (!parameters.some((parameter) => parameter.in === "path" && parameter.name === name)) report(ref, `declare the path parameter \`${name}\` in \`parameters\`.`);
    }
    for (const parameter of parameters) {
      if (!parameter?.name || !parameter.in) report(ref, "a parameter needs `name` and `in`.");
      else if (parameter.in === "path" && !pathNames.includes(parameter.name)) report(ref, `\`${parameter.name}\` is declared in the path but the path has no \`{${parameter.name}}\`.`);
      if (parameter?.example !== undefined && parameter.schema) {
        for (const error of validator.check(parameter.schema, parameter.example)) report(ref, `the example of parameter \`${parameter.name}\` does not fit its schema: ${error}`);
      }
    }
    const responses = Object.entries((op.responses ?? {}) as Record<string, JsonSchema>);
    if (responses.length === 0) report(ref, "document at least one response.");
    for (const [status, raw] of responses) {
      const response = resolve(spec, raw);
      if (!/^[1-5]\d\d$/.test(status)) report(ref, `"${status}" is not a status code.`);
      if (!response?.description) report(ref, `response ${status} needs a \`description\`.`);
      const unverified = (raw as JsonSchema)?.["x-unverified"] ?? response?.["x-unverified"];
      const reason = (raw as JsonSchema)?.["x-unverified-reason"] ?? response?.["x-unverified-reason"];
      if (unverified && !reason) report(ref, `response ${status} is \`x-unverified\`: say why no test can exercise it yet in \`x-unverified-reason\`.`);
      for (const [media, content] of Object.entries((response?.content ?? {}) as Record<string, JsonSchema>)) {
        problems.push(...examplesOf(ref, `response ${status} (${media})`, content, validator));
      }
    }
    for (const [media, content] of Object.entries((resolve(spec, op.requestBody)?.content ?? {}) as Record<string, JsonSchema>)) {
      problems.push(...examplesOf(ref, `request body (${media})`, content, validator));
    }
  }
  return problems;
}

function examplesOf(ref: OperationRef, where: string, content: JsonSchema, validator: ReturnType<typeof specValidator>): Problem[] {
  const problems: Problem[] = [];
  if (!content.schema) return problems;
  const examples: Array<[string, unknown]> = [];
  if (content.example !== undefined) examples.push(["example", content.example]);
  for (const [name, example] of Object.entries((content.examples ?? {}) as Record<string, JsonSchema>)) examples.push([`examples.${name}`, example?.value]);
  for (const [name, value] of examples) {
    try {
      for (const error of validator.check(content.schema, value)) {
        problems.push({ file: ref.file, message: `${ref.method.toUpperCase()} ${ref.path}: the ${where} ${name} does not fit its schema: ${error}`, check: "openapi" });
      }
    } catch (error) {
      problems.push({ file: ref.file, message: `${ref.method.toUpperCase()} ${ref.path}: the ${where} schema is not valid JSON Schema: ${(error as Error).message}`, check: "openapi" });
    }
  }
  return problems;
}

export function renderOpenApi(bundle: Bundle): string {
  return `${JSON.stringify(bundle.spec, null, 2)}\n`;
}

/**
 * `<!-- generated:routes /api/mcp -->`: the routes under a prefix with their
 * summaries, for a hand-written page. The link goes to the area file, which
 * the portal turns into a link to that area's reference page.
 */
export function renderRoutesRegion(bundle: Bundle, prefix: string, page: string): string {
  const members = bundle.operations.filter((ref) => ref.path === prefix || ref.path.startsWith(`${prefix}/`));
  if (members.length === 0) throw new Error(`No documented routes under ${prefix}`);
  members.sort((a, b) => a.path.localeCompare(b.path) || METHODS.indexOf(a.method as never) - METHODS.indexOf(b.method as never));
  const areas = [...new Set(members.map((ref) => ref.file))];
  return [
    table(
      ["Route", "What it does"],
      members.map((ref) => [code(`${ref.method.toUpperCase()} ${ref.path}`), ref.operation.summary ?? ""]),
    ),
    "",
    `Parameters, request bodies and every response: ${areas.map((file) => `[${file.split("/").pop()}](${relativePath(page, file)})`).join(", ")} in the API reference.`,
  ].join("\n");
}
