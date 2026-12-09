/**
 * The plugin references: the manifest format (the zod schemas in
 * `packages/contracts/src/workspace.ts`) and the plugins in this repository.
 */
import ts from "typescript";
import type { z } from "zod";
import {
  APPROVED_PERMISSIONS,
  CONTRIBUTION_KINDS,
  MANIFEST_VERSION,
  PERMISSION_AGENTS_EXTEND,
  PERMISSION_TASKS_WRITE,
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
import { code, generatedBanner, table, relativePath } from "./markdown";
import type { Problem } from "./problem";
import { folders, exists, read } from "./repo";
import { fieldRows, toJsonSchema } from "./schema";
import { flat, jsDoc, parse, propertyName, zodFieldDocs } from "./tsdoc";

export const MANIFEST_SOURCE = "packages/contracts/src/workspace.ts";
export const MANIFEST_PAGE = "docs/portal/reference/plugin-manifest.md";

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
