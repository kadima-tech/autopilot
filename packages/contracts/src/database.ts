import type { ToolParameter,ToolRole } from "./tools";

export interface BuiltinTool {
  key: string;
  name: string;
  description: string;
  permission: string;
  parameters: ToolParameter[];
  roles: ToolRole[];
}

/** The demo project a fresh install starts with: its repository's files and the local runtime. */
export interface SeedProject {
  project: { id: string; name: string; slug: string };
  repo: { id: string; name: string; defaultBranch: string; commitMessage: string };
  runtime: { id: string; name: string; host: string; token: string; capabilities: Record<string, unknown> };
  files: Record<string, string>;
}
