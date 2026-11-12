import type { DesktopScreen } from "./desktop";

/** `?screen=&workstream=&project=`: where a link from outside the web app (the native app's "Open in web") lands. */
export interface DeepLink {
  screen?: DesktopScreen;
  workstreamId?: string;
  projectId?: string;
}

const SCREENS: readonly DesktopScreen[] = ["engineering", "planning", "projects", "design"];
const KEYS = ["screen", "workstream", "project"] as const;

export function parseDeepLink(search: string): DeepLink | null {
  const params = new URLSearchParams(search);
  const screen = params.get("screen");
  const link: DeepLink = {
    screen: SCREENS.find((candidate) => candidate === screen),
    workstreamId: params.get("workstream") || undefined,
    projectId: params.get("project") || undefined,
  };
  return link.screen || link.workstreamId || link.projectId ? link : null;
}

/** The URL without the deep-link parameters, so a reload does not navigate again. */
export function withoutDeepLink(href: string): string {
  const url = new URL(href);
  for (const key of KEYS) url.searchParams.delete(key);
  return `${url.pathname}${url.search}${url.hash}`;
}
