/**
 * The component inventory: every Rust crate in the Cargo workspace, every
 * pnpm workspace package and every plugin, each with the description its own
 * manifest gives it, grouped by the areas in `docs/portal/areas.json`.
 */
import { relativePath } from "./api";
import { code, generatedBanner, table } from "./markdown";
import type { Problem } from "./problem";
import { exists, folders, read, readJson } from "./repo";
import { readPluginFolders } from "./plugins";

export const AREAS_FILE = "docs/portal/areas.json";
export const COMPONENTS_PAGE = "docs/portal/reference/components.md";

export interface Area {
  id: string;
  title: string;
  description: string;
  /** Folder prefixes whose components belong here; the longest match wins. */
  match: string[];
}

export interface Component {
  path: string;
  name: string;
  kind: "crate" | "package" | "plugin";
  description: string;
  /** The file the name and description come from. */
  manifest: string;
}

/** `[package]` keys from a Cargo.toml, without a TOML dependency: the crates keep them on one line. */
function cargoPackage(file: string): { name?: string; description?: string } {
  const text = read(file);
  const section = /^\[package\]\s*$([\s\S]*?)(?=^\[|$(?![\s\S]))/m.exec(text)?.[1] ?? "";
  const value = (key: string) => new RegExp(`^${key}\\s*=\\s*"((?:[^"\\\\]|\\\\.)*)"`, "m").exec(section)?.[1];
  return { name: value("name"), description: value("description") };
}

export function cargoMembers(): string[] {
  const text = read("Cargo.toml");
  const members = /^members\s*=\s*\[([\s\S]*?)\]/m.exec(text)?.[1] ?? "";
  return [...members.matchAll(/"([^"]+)"/g)].map((m) => m[1]!);
}

/** The pnpm workspace's package folders (`apps/*` style globs expanded one level). */
export function pnpmPackages(): string[] {
  const globs = [...read("pnpm-workspace.yaml").matchAll(/^\s*-\s*"([^"]+)"/gm)].map((m) => m[1]!);
  const found: string[] = [];
  for (const glob of globs) {
    const candidates = glob.endsWith("/*") ? folders(glob.slice(0, -2)) : [glob];
    for (const folder of candidates) if (exists(`${folder}/package.json`)) found.push(folder);
  }
  return found.sort();
}

export function readComponents(problems: Problem[] = []): Component[] {
  const components: Component[] = [];
  for (const member of cargoMembers()) {
    const manifest = `${member}/Cargo.toml`;
    const { name, description } = cargoPackage(manifest);
    if (!description) problems.push({ file: manifest, message: "The crate has no `description`; the component inventory needs one." });
    components.push({ path: member, name: name ?? member, kind: "crate", description: description ?? "", manifest });
  }
  const plugins = new Map(readPluginFolders(problems).map((plugin) => [plugin.folder, plugin]));
  for (const folder of pnpmPackages()) {
    const plugin = plugins.get(folder);
    if (plugin) continue;
    const manifest = `${folder}/package.json`;
    const pkg = readJson<{ name?: string; description?: string }>(manifest);
    if (!pkg.description) problems.push({ file: manifest, message: "The package has no `description`; the component inventory needs one." });
    components.push({ path: folder, name: pkg.name ?? folder, kind: "package", description: pkg.description ?? "", manifest });
  }
  for (const plugin of plugins.values()) {
    components.push({
      path: plugin.folder,
      name: plugin.manifest.id,
      kind: "plugin",
      description: plugin.manifest.description,
      manifest: plugin.file,
    });
  }
  return components.sort((a, b) => a.path.localeCompare(b.path));
}

export function areaOf(component: Component, areas: Area[]): Area | null {
  let best: Area | null = null;
  let length = -1;
  for (const area of areas) {
    for (const prefix of area.match) {
      if ((component.path === prefix || component.path.startsWith(`${prefix}/`)) && prefix.length > length) {
        best = area;
        length = prefix.length;
      }
    }
  }
  return best;
}

export interface Inventory {
  areas: Area[];
  components: Component[];
  problems: Problem[];
}

export function readInventory(): Inventory {
  const problems: Problem[] = [];
  const areas = readJson<{ areas: Area[] }>(AREAS_FILE).areas;
  const components = readComponents(problems);
  for (const component of components) {
    if (!areaOf(component, areas)) {
      problems.push({ file: AREAS_FILE, message: `${component.path} (${component.name}) belongs to no area. Add its folder to an area's "match".` });
    }
  }
  for (const area of areas) {
    if (!components.some((component) => areaOf(component, areas) === area)) {
      problems.push({ file: AREAS_FILE, message: `Area "${area.id}" has no components. Remove it or fix its "match".` });
    }
  }
  return { areas, components, problems };
}

const KIND_LABEL = { crate: "Rust crate", package: "npm package", plugin: "Plugin" } as const;

function componentTable(components: Component[], page: string): string {
  return table(
    ["Component", "Name", "Kind", "What it is"],
    components.map((component) => [
      `[${code(component.path)}](${relativePath(page, component.manifest)})`,
      code(component.name),
      KIND_LABEL[component.kind],
      component.description,
    ]),
  );
}

export function renderComponentsPage(inventory: Inventory): string {
  const lines = [
    generatedBanner(`Cargo.toml, pnpm-workspace.yaml, each component's manifest and ${AREAS_FILE}`),
    "",
    "# Components",
    "",
    `Every crate, package and plugin in the repository, with the description its own manifest (\`Cargo.toml\`, \`package.json\`, \`plugin.json\`) gives it. ` +
      `${inventory.components.length} components in ${inventory.areas.length} areas. A new one must have a description and belong to an area in ` +
      `[\`${AREAS_FILE}\`](../areas.json), or \`pnpm docs:check\` fails.`,
    "",
  ];
  for (const area of inventory.areas) {
    const members = inventory.components.filter((component) => areaOf(component, inventory.areas) === area);
    lines.push(`## ${area.title}`, "", area.description, "", componentTable(members, COMPONENTS_PAGE), "");
  }
  return lines.join("\n");
}

/** `<!-- generated:components <area id> -->`: one area's components, for a hand-written page. */
export function renderComponentsRegion(inventory: Inventory, areaId: string, page: string): string {
  const area = inventory.areas.find((candidate) => candidate.id === areaId);
  if (!area) throw new Error(`No area "${areaId}" in ${AREAS_FILE}`);
  return componentTable(
    inventory.components.filter((component) => areaOf(component, inventory.areas) === area),
    page,
  );
}
