import type { Db } from "../db";
import { InstalledPluginCalls, type IsolatedSetup } from "./isolated";

/** Where the Rust server takes this API's calls to the installed plugins it runs (`apps/server/src/routes/plugin_tools.rs`). */
export interface PluginHostLink {
  url: string;
  token: string;
}

const LINK_PATH = "/api/internal/plugin-host";
const LINK_HEADER = "x-autopilot-plugin-host";

/** The link autopilot-server hands its TypeScript API with `AUTOPILOT_PLUGIN_HOST=rust`, or null. */
export function pluginHostLink(env: NodeJS.ProcessEnv = process.env): PluginHostLink | null {
  const url = env.AUTOPILOT_PLUGIN_HOST_URL?.trim();
  const token = env.AUTOPILOT_PLUGIN_HOST_TOKEN?.trim();
  return env.AUTOPILOT_PLUGIN_HOST === "rust" && url && token ? { url: url.replace(/\/+$/, ""), token } : null;
}

/**
 * An installed plugin whose one process is the Rust server's. What it
 * registered is read from what the server published (`plugin_runtime`'s
 * `installed` row) and every call goes to that process, so the plugin never
 * runs twice.
 */
export class HostedPlugin extends InstalledPluginCalls {
  constructor(
    private readonly db: Db,
    private readonly link: PluginHostLink,
    private readonly options: { id: string; version: string; dir: string; entry: string },
  ) {
    super();
  }

  readonly running = true;

  matches(version: string, dir: string, entry: string): boolean {
    return this.options.version === version && this.options.dir === dir && this.options.entry === entry;
  }

  async setup(): Promise<IsolatedSetup> {
    const row = await this.db.one<{ setup: Partial<IsolatedSetup> | null }>(
      `select provides -> $1 as setup from plugin_runtime where id = 'installed'`,
      [this.options.id],
    );
    const setup = row?.setup;
    if (!setup) throw new Error("The control plane has not started this plugin");
    return {
      tools: setup.tools ?? [],
      trackers: setup.trackers ?? [],
      harnesses: setup.harnesses ?? [],
      agents: setup.agents ?? [],
      workflow: setup.workflow ?? [],
      turns: setup.turns ?? [],
    };
  }

  protected async call(method: string, params: unknown): Promise<unknown> {
    const res = await fetch(`${this.link.url}${LINK_PATH}`, {
      method: "POST",
      headers: { "content-type": "application/json", [LINK_HEADER]: this.link.token },
      body: JSON.stringify({ pluginId: this.options.id, method, params }),
    });
    const answer = (await res.json().catch(() => ({}))) as { result?: unknown; error?: string };
    if (!res.ok) throw new Error(answer.error ?? `The plugin host answered HTTP ${res.status}`);
    return answer.result ?? null;
  }

  stop(): void {}
}
