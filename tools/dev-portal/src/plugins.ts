/**
 * The plugin references: the manifest format (the zod schemas in
 * `packages/contracts/src/workspace.ts`), the server host API
 * (`packages/plugin-api/src/index.ts`) and the plugins in this repository.
 */
import ts from "typescript";
import type { z } from "zod";
import {
  APPROVED_PERMISSIONS,
  CONTRIBUTION_KINDS,
  MANIFEST_VERSION,
  PERMISSION_AGENTS_EXTEND,
  PERMISSION_WORKER_EXECUTE,
  PLUGIN_MANIFEST_FILE,
  PluginClient,
  PluginContribution,
  PluginManifest,
  PluginServer,
  PluginSource,
  PluginWorker,
  SERVER_PLUGIN_API_VERSION,
  WORKER_PLUGIN_API_VERSION,
  manifestProblem,
} from "@autopilot/contracts";
import { PERMISSION_TASKS_WRITE } from "@autopilot/plugin-api";
import { relativePath } from "./api";
import { code, generatedBanner, table } from "./markdown";
import type { Problem } from "./problem";
import { folders, exists, read } from "./repo";
import { fieldRows, toJsonSchema } from "./schema";
import { flat, jsDoc, parse, propertyName, zodFieldDocs } from "./tsdoc";

export const MANIFEST_SOURCE = "packages/contracts/src/workspace.ts";
export const HOST_API_SOURCE = "packages/plugin-api/src/index.ts";
export const MANIFEST_PAGE = "docs/portal/reference/plugin-manifest.md";
export const HOST_API_PAGE = "docs/portal/reference/plugin-host-api.md";

export interface PluginFolder {
  /** The folder, such as `plugins/linear`. */
  folder: string;
  /** Its manifest file. */
  file: string;
  manifest: PluginManifest;
}

/** Every plugin manifest in the repository: the built-in plugins and the examples. Invalid ones are problems. */
export function readPluginFolders(problems: Problem[] = []): PluginFolder[] {
  const found: PluginFolder[] = [];
  const candidates = [
    ...folders("plugins").map((folder) => ({ folder, file: `${folder}/plugin.json` })),
    ...folders("examples/plugins").map((folder) => ({ folder, file: `${folder}/${PLUGIN_MANIFEST_FILE}` })),
  ];
  for (const { folder, file } of candidates) {
    if (!exists(file)) {
      problems.push({ file: folder, message: `A plugin folder without ${file.split("/").pop()}.` });
      continue;
    }
    const parsed = PluginManifest.safeParse(JSON.parse(read(file)));
    if (!parsed.success) {
      problems.push({ file, message: `Not a valid plugin manifest: ${parsed.error.issues.map((issue) => `${issue.path.join(".")}: ${issue.message}`).join("; ")}` });
      continue;
    }
    const problem = manifestProblem(parsed.data);
    if (problem) problems.push({ file, message: problem });
    found.push({ folder, file, manifest: parsed.data });
  }
  return found;
}

function fieldTable(schema: z.ZodType, docsFrom: string): string {
  const rows = fieldRows(toJsonSchema(schema), zodFieldDocs(MANIFEST_SOURCE, docsFrom), 1);
  return table(
    ["Field", "Type", "Required", "Default", "Description"],
    rows.map((row) => [code(row.name), row.type, row.required ? "yes" : "", row.default ? code(row.default) : "", row.description]),
  );
}

export function renderManifestPage(): string {
  const source = toJsonSchema(PluginSource);
  const sourceKinds = (source.anyOf ?? [])
    .map((member: any) => {
      const kind = member.properties?.kind;
      const fields = Object.keys(member.properties ?? {}).filter((key) => key !== "kind");
      return kind?.const ? [code(kind.const), fields.length ? fields.map(code).join(", ") : "—"] : null;
    })
    .filter(Boolean) as string[][];
  const toManifest = (file: string) => relativePath(MANIFEST_PAGE, file);
  return [
    generatedBanner(`the manifest schemas in ${MANIFEST_SOURCE}`),
    "",
    "# Plugin manifest",
    "",
    `The manifest is the one part of a plugin every side reads. An installed plugin keeps it in \`${PLUGIN_MANIFEST_FILE}\` at the root of its source; ` +
      `a built-in plugin in \`plugins/<name>/plugin.json\`. It is validated by \`PluginManifest\` in [\`${MANIFEST_SOURCE}\`](${toManifest(MANIFEST_SOURCE)}), ` +
      "and every object in it is parsed loosely: a field this build does not know is kept and served as written. " +
      "Why it is shaped this way is in [Plugin architecture](../../architecture/06-plugin-architecture.md).",
    "",
    "## Versions this build understands",
    "",
    table(
      ["What", "Value", "Refused when"],
      [
        [code("manifestVersion"), MANIFEST_VERSION, "a manifest's is higher"],
        [code("server.api"), SERVER_PLUGIN_API_VERSION, "a manifest's is higher"],
        [code("worker.api"), WORKER_PLUGIN_API_VERSION, "a manifest's is higher"],
      ],
    ),
    "",
    "## Top-level fields",
    "",
    fieldTable(PluginManifest, "PluginManifest"),
    "",
    "## `source`",
    "",
    "Where the code comes from. A kind this build does not know is kept and ignored.",
    "",
    table(["Kind", "Fields"], sourceKinds),
    "",
    "## `client`",
    "",
    fieldTable(PluginClient, "PluginClient"),
    "",
    "## `server`",
    "",
    fieldTable(PluginServer, "PluginServer"),
    "",
    "## `worker`",
    "",
    fieldTable(PluginWorker, "PluginWorker"),
    "",
    "## `contributes[]`",
    "",
    fieldTable(PluginContribution, "PluginContribution"),
    "",
    `Kinds this build places: ${CONTRIBUTION_KINDS.map(code).join(", ")}. Any other kind is stored and never placed.`,
    "",
    "## Permissions with rules attached",
    "",
    table(
      ["Permission", "Needed for", "Approval"],
      [
        [code(PERMISSION_WORKER_EXECUTE), "a `worker` half (code run on worker computers)", APPROVED_PERMISSIONS.includes(PERMISSION_WORKER_EXECUTE) ? "approved by name at install" : "asked for"],
        [code(PERMISSION_AGENTS_EXTEND), "`host.agents.extend` in an installed plugin", APPROVED_PERMISSIONS.includes(PERMISSION_AGENTS_EXTEND) ? "approved by name at install" : "shown at install"],
        [code(PERMISSION_TASKS_WRITE), "`host.trackers.register` in an installed plugin", APPROVED_PERMISSIONS.includes(PERMISSION_TASKS_WRITE) ? "approved by name at install" : "shown at install"],
      ],
    ),
    "",
    "Other permissions are free-form `<area>:<action>` names shown where the plugin is installed.",
    "",
    "## Plugins in this repository",
    "",
    table(
      ["Plugin", "Id", "Halves", "Contributes", "Description"],
      readPluginFolders().map(({ folder, file, manifest }) => [
        `[${manifest.name}](${toManifest(file)})`,
        code(manifest.id),
        [manifest.server && "server", manifest.client && "client", manifest.worker && "worker"].filter(Boolean).join(", ") || "—",
        manifest.contributes.map((c) => `${c.kind} ${code(c.id)}`).join(", ") || "—",
        manifest.description + (folder.startsWith("examples/") ? " (example)" : ""),
      ]),
    ),
    "",
  ].join("\n");
}

interface ApiMember {
  name: string;
  signature: string;
  optional: boolean;
  doc: string;
}

interface ApiDeclaration {
  kind: "interface" | "function" | "const";
  name: string;
  doc: string;
  members: ApiMember[];
  signature: string;
}

function memberSignature(member: ts.TypeElement): string {
  if (ts.isMethodSignature(member)) {
    const params = member.parameters.map((p) => flat(p.getText())).join(", ");
    return `${propertyName(member.name)}(${params}): ${member.type ? flat(member.type.getText()) : "void"}`;
  }
  if (ts.isPropertySignature(member)) {
    const readonly = member.modifiers?.some((m) => m.kind === ts.SyntaxKind.ReadonlyKeyword) ? "readonly " : "";
    return `${readonly}${propertyName(member.name)}${member.questionToken ? "?" : ""}: ${member.type ? flat(member.type.getText()) : "unknown"}`;
  }
  return flat(member.getText());
}

/** The exported interfaces, functions and constants of the plugin API, in source order. */
export function readHostApi(): ApiDeclaration[] {
  const source = parse(HOST_API_SOURCE);
  const declarations: ApiDeclaration[] = [];
  const exported = (node: ts.Node) =>
    ts.canHaveModifiers(node) && (ts.getModifiers(node) ?? []).some((m) => m.kind === ts.SyntaxKind.ExportKeyword);
  for (const statement of source.statements) {
    if (!exported(statement)) continue;
    if (ts.isInterfaceDeclaration(statement)) {
      declarations.push({
        kind: "interface",
        name: statement.name.text,
        doc: jsDoc(statement),
        signature: "",
        members: statement.members.map((member) => ({
          name: member.name ? propertyName(member.name) : "",
          signature: memberSignature(member),
          optional: Boolean((member as ts.PropertySignature).questionToken),
          doc: jsDoc(member),
        })),
      });
    } else if (ts.isFunctionDeclaration(statement) && statement.name) {
      const params = statement.parameters.map((p) => flat(p.getText())).join(", ");
      declarations.push({
        kind: "function",
        name: statement.name.text,
        doc: jsDoc(statement),
        signature: `${statement.name.text}(${params}): ${statement.type ? flat(statement.type.getText()) : "void"}`,
        members: [],
      });
    } else if (ts.isVariableStatement(statement)) {
      for (const declaration of statement.declarationList.declarations) {
        if (!ts.isIdentifier(declaration.name)) continue;
        declarations.push({
          kind: "const",
          name: declaration.name.text,
          doc: jsDoc(statement),
          signature: `${declaration.name.text} = ${flat(declaration.initializer?.getText() ?? "")}`,
          members: [],
        });
      }
    }
  }
  return declarations;
}

export function renderHostApiPage(): string {
  const declarations = readHostApi();
  const lines = [
    generatedBanner(HOST_API_SOURCE),
    "",
    "# Server plugin API",
    "",
    `What a plugin's server half is written against: \`@autopilot/plugin-api\` ([\`${HOST_API_SOURCE}\`](${relativePath(HOST_API_PAGE, HOST_API_SOURCE)})). ` +
      "An installed plugin's entry must be plain JavaScript with no dependencies outside its folder, so the package is types only for it: " +
      "import `definePlugin` and the types for your editor and compile to a file like `examples/plugins/hello/server.mjs`.",
    "",
  ];
  const interfaces = declarations.filter((d) => d.kind === "interface");
  const values = declarations.filter((d) => d.kind !== "interface");
  for (const declaration of interfaces) {
    lines.push(`## ${declaration.name}`, "");
    if (declaration.doc) lines.push(declaration.doc, "");
    lines.push(
      table(
        ["Member", "Description"],
        declaration.members.map((member) => [code(member.signature), member.doc]),
      ),
      "",
    );
  }
  lines.push("## Functions and constants", "");
  lines.push(table(["Export", "Description"], values.map((value) => [code(value.signature), value.doc])), "");
  return lines.join("\n");
}
