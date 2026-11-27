/**
 * Everything `pnpm docs:generate` writes and `pnpm docs:check` verifies, in
 * one pass: the generated reference pages, the generated regions inside
 * hand-written pages, and the problems every check found.
 */
import { readdirSync } from "node:fs";
import { PAGE_CHECKS } from "./checks";
import { COMMANDS_PAGE, readCommands, renderCommandsPage } from "./commands";
import { COMPONENTS_PAGE, readInventory, renderComponentsPage, renderComponentsRegion } from "./components";
import { fillRegions, regions } from "./markdown";
import { bundleOpenApi, OPENAPI_JSON, renderOpenApi, renderRoutesRegion } from "./openapi";
import { MCP_TOOLS_PAGE, renderMcpScopesRegion, renderMcpToolsPage, renderMcpToolsRegion } from "./mcp";
import { HOST_API_PAGE, MANIFEST_PAGE, renderHostApiPage, renderManifestPage } from "./plugins";
import { checkPortal, portalPages, readPortal, PORTAL_FILE } from "./portal";
import { tagged, type Problem } from "./problem";
import { renderStreamRegion } from "./stream";
import { abs, exists, existsOnDisk, read, setPendingFiles } from "./repo";

export const REFERENCE_DIR = "docs/portal/reference";

export interface Generation {
  /** Every file the generator owns, with the content it should have. */
  files: Map<string, string>;
  problems: Problem[];
}

export function generate(): Generation {
  const problems: Problem[] = [];
  const files = new Map<string, string>();
  const api = bundleOpenApi();
  const inventory = readInventory();
  problems.push(...tagged("openapi", api.problems), ...tagged("components", inventory.problems));

  files.set(OPENAPI_JSON, renderOpenApi(api));
  files.set(COMMANDS_PAGE, renderCommandsPage(readCommands()));
  files.set(MCP_TOOLS_PAGE, renderMcpToolsPage());
  files.set(MANIFEST_PAGE, renderManifestPage());
  files.set(HOST_API_PAGE, renderHostApiPage());
  files.set(COMPONENTS_PAGE, renderComponentsPage(inventory));

  setPendingFiles(files.keys());
  const portal = readPortal();
  const pages = portalPages(portal);
  const contents = (file: string) => files.get(file) ?? read(file);
  problems.push(...tagged("portal", checkPortal(portal, contents)));

  // Generated regions in the hand-written pages.
  for (const page of pages) {
    if (!page.file || files.has(page.file) || !exists(page.file)) continue;
    const original = read(page.file);
    if (regions(original).length === 0) continue;
    try {
      files.set(
        page.file,
        fillRegions(original, ({ name, argument }) => {
          if (name === "mcp-tools") return renderMcpToolsRegion(page.file);
          if (name === "mcp-scopes") return renderMcpScopesRegion();
          if (name === "routes") return renderRoutesRegion(api, argument, page.file);
          if (name === "stream-messages") return renderStreamRegion();
          if (name === "components") return renderComponentsRegion(inventory, argument, page.file);
          throw new Error(`Unknown generated region "${name}"`);
        }),
      );
    } catch (error) {
      problems.push({ file: page.file, message: (error as Error).message, check: "regions" });
    }
  }

  // Every generated page is a portal page, and nothing else lives in the reference folder.
  const listed = new Set(pages.map((page) => page.file ?? page.openapi));
  for (const file of files.keys()) {
    if (file.startsWith(REFERENCE_DIR) && !listed.has(file)) {
      problems.push({ file: PORTAL_FILE, message: `${file} is generated but no section lists it.`, check: "portal" });
    }
  }
  if (exists(REFERENCE_DIR)) {
    for (const name of readdirSync(abs(REFERENCE_DIR))) {
      const file = `${REFERENCE_DIR}/${name}`;
      if (!files.has(file)) problems.push({ file, message: "Not produced by the generator any more: delete it.", check: "portal" });
    }
  }

  // What each page says about the code, checked on the content it is about to have.
  for (const page of pages) {
    if (!page.file || !exists(page.file)) continue;
    const markdown = contents(page.file);
    for (const [check, run] of Object.entries(PAGE_CHECKS)) problems.push(...tagged(check, run(page.file, markdown)));
  }
  return { files, problems };
}

/** Generated files whose content on disk differs from what the generator produces. */
export function staleFiles(generation: Generation): string[] {
  return [...generation.files].filter(([file, content]) => !existsOnDisk(file) || read(file) !== content).map(([file]) => file);
}
