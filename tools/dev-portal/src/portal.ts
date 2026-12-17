import type { Problem } from "./problem";
import { exists, read, readJson } from "./repo";
import { title } from "./markdown";

export const PORTAL_FILE = "docs/portal/portal.json";

export interface PortalPage {
  slug: string;
  file?: string;
  openapi?: string;
  label?: string;
}

export interface PortalSection {
  label: string;
  pages: PortalPage[];
}

export interface PortalManifest {
  title: string;
  description: string;
  repository: string;
  branch: string;
  sections: PortalSection[];
}

export function readPortal(): PortalManifest {
  return readJson<PortalManifest>(PORTAL_FILE);
}

export function portalPages(portal: PortalManifest = readPortal()): PortalPage[] {
  return portal.sections.flatMap((section) => section.pages);
}

export function checkPortal(portal: PortalManifest, contents: (file: string) => string = read): Problem[] {
  const problems: Problem[] = [];
  const slugs = new Set<string>();
  const files = new Set<string>();
  for (const section of portal.sections) {
    if (section.pages.length === 0) problems.push({ file: PORTAL_FILE, message: `Section "${section.label}" has no pages.` });
    for (const page of section.pages) {
      if (slugs.has(page.slug)) problems.push({ file: PORTAL_FILE, message: `Slug "${page.slug}" is used twice.` });
      if (Boolean(page.file) === Boolean(page.openapi)) {
        problems.push({ file: PORTAL_FILE, message: `"${page.slug}" needs either "file" or "openapi".` });
        continue;
      }
      if (page.openapi) {
        if (!page.openapi.endsWith(".json") || !exists(page.openapi)) problems.push({ file: PORTAL_FILE, message: `${page.openapi} is not a generated OpenAPI document.` });
        files.add(page.openapi);
        slugs.add(page.slug);
        continue;
      }
      const file = page.file!;
      if (files.has(file)) problems.push({ file: PORTAL_FILE, message: `${file} is listed twice.` });
      if (!/^([a-z0-9-]+(\/[a-z0-9-]+)*)?$/.test(page.slug)) {
        problems.push({ file: PORTAL_FILE, message: `Slug "${page.slug}" must be lowercase words separated by "-" and "/".` });
      }
      slugs.add(page.slug);
      files.add(file);
      if (!file.endsWith(".md")) problems.push({ file: PORTAL_FILE, message: `${file} is not a Markdown file.` });
      else if (!exists(file)) problems.push({ file: PORTAL_FILE, message: `${file} does not exist.` });
      else if (!title(contents(file))) {
        problems.push({ file, line: 1, message: "A portal page must open with a `# Title` heading." });
      }
    }
  }
  if (!slugs.has("")) problems.push({ file: PORTAL_FILE, message: 'No home page: one page needs the slug "".' });
  return problems;
}
