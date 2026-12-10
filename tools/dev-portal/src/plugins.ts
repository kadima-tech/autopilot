/**
 * The plugin references: the manifest format (the contracts in
 * `crates/contracts/src/workspace.rs`) and the plugins in this repository.
 */
import { CONTRACTS_SOURCE, component, contracts } from "./contracts";
import { code, generatedBanner, table, relativePath } from "./markdown";
import type { Problem } from "./problem";
import { folders, exists, read } from "./repo";
import { fieldRows } from "./schema";

export const MANIFEST_SOURCE = `${CONTRACTS_SOURCE}/workspace.rs`;
export const MANIFEST_PAGE = "docs/portal/reference/plugin-manifest.md";

export interface PluginManifest {
  id: string;
  name: string;
  description: string;
  server?: unknown;
  client?: unknown;
  worker?: unknown;
  contributes: Array<{ kind: string; id: string }>;
}

export interface PluginFolder {
  /** The folder, such as `plugins/linear`. */
  folder: string;
  file: string;
  manifest: PluginManifest;
}

/** Every plugin manifest in the repository: the built-in plugins and the examples. Invalid ones are problems. */
export function readPluginFolders(problems: Problem[] = []): PluginFolder[] {
  const found: PluginFolder[] = [];
  const candidates = [
    ...folders("plugins").map((folder) => ({ folder, file: `${folder}/plugin.json` })),
    ...folders("examples/plugins").map((folder) => ({ folder, file: `${folder}/${contracts().plugins.manifestFile}` })),
  ];
  for (const { folder, file } of candidates) {
    if (!exists(file)) {
      problems.push({ file: folder, message: `A plugin folder without ${file.split("/").pop()}.` });
      continue;
    }
    const manifest = JSON.parse(read(file));
    found.push({ folder, file, manifest: { contributes: [], ...manifest } });
  }
  return found;
}

function fieldTable(name: string): string {
  const rows = fieldRows(component(name), new Map(), 1);
  return table(
    ["Field", "Type", "Required", "Default", "Description"],
    rows.map((row) => [code(row.name), row.type, row.required ? "yes" : "", row.default ? code(row.default) : "", row.description]),
  );
}

export function renderManifestPage(): string {
  const source = component("PluginSource");
  const sourceKinds = (source.oneOf ?? source.anyOf ?? [])
    .map((member: any) => {
      const parts = member.allOf ?? [member];
      const properties = Object.assign({}, ...parts.map((part: any) => part.properties ?? {}));
      const kind = properties.kind;
      const fields = Object.keys(properties).filter((key) => key !== "kind");
      return kind?.const ? [code(kind.const), fields.length ? fields.map(code).join(", ") : "—"] : null;
    })
    .filter(Boolean) as string[][];
  const toManifest = (file: string) => relativePath(MANIFEST_PAGE, file);
  const plugins = contracts().plugins;
  const approval = (permission: string, otherwise: string) => (plugins.approvedPermissions.includes(permission) ? "approved by name at install" : otherwise);
  return [
    generatedBanner(`the manifest schemas in ${MANIFEST_SOURCE}`),
    "",
    "# Plugin manifest",
    "",
    `The manifest is the one part of a plugin every side reads. An installed plugin keeps it in \`${plugins.manifestFile}\` at the root of its source; ` +
      `a built-in plugin in \`plugins/<name>/plugin.json\`. It is validated by \`PluginManifest\` in [\`${MANIFEST_SOURCE}\`](${toManifest(MANIFEST_SOURCE)}), ` +
      "and every object in it is parsed loosely: a field this build does not know is kept and served as written. " +
      "Why it is shaped this way is in [Plugin architecture](../../architecture/06-plugin-architecture.md).",
    "",
    "## Versions this build understands",
    "",
    table(
      ["What", "Value", "Refused when"],
      [
        [code("manifestVersion"), plugins.manifestVersion, "a manifest's is higher"],
        [code("server.api"), plugins.serverApiVersion, "a manifest's is higher"],
        [code("worker.api"), plugins.workerApiVersion, "a manifest's is higher"],
      ],
    ),
    "",
    "## Top-level fields",
    "",
    fieldTable("PluginManifest"),
    "",
    "## `source`",
    "",
    "Where the code comes from. A kind this build does not know is kept and ignored.",
    "",
    table(["Kind", "Fields"], sourceKinds),
    "",
    "## `client`",
    "",
    fieldTable("PluginClient"),
    "",
    "## `server`",
    "",
    fieldTable("PluginServer"),
    "",
    "## `worker`",
    "",
    fieldTable("PluginWorker"),
    "",
    "## `contributes[]`",
    "",
    fieldTable("PluginContribution"),
    "",
    `Kinds this build places: ${plugins.contributionKinds.map(code).join(", ")}. Any other kind is stored and never placed.`,
    "",
    "## Permissions with rules attached",
    "",
    table(
      ["Permission", "Needed for", "Approval"],
      [
        [code(plugins.permissions.workerExecute), "a `worker` half (code run on worker computers)", approval(plugins.permissions.workerExecute, "asked for")],
        [code(plugins.permissions.agentsExtend), "`host.agents.extend` in an installed plugin", approval(plugins.permissions.agentsExtend, "shown at install")],
        [code(plugins.permissions.tasksWrite), "`host.trackers.register` in an installed plugin", approval(plugins.permissions.tasksWrite, "shown at install")],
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
