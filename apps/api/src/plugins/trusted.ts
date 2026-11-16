import type { FastifyInstance } from "fastify";
import type { HarnessDefinition } from "@autopilot/contracts";
import type { PluginHost } from "@autopilot/plugin-api";
import type { Db } from "../db";
import type { RepoProvider } from "../domain/providers";
import type { EventStore } from "../domain/store";
import type { TrackerDriver } from "../domain/trackers";

/**
 * What a built-in plugin's `setup` receives: the plugin host every plugin
 * gets, plus the extension points and core services only trusted code is
 * given. An installed plugin never sees this; it runs in its own process
 * with the plain `PluginHost`.
 */
export interface TrustedHost extends Omit<PluginHost, "trackers"> {
  /** The full tracker interface: a built-in tracker reads and writes the board itself. */
  readonly trackers: { register(driver: TrackerDriver): void };
  readonly forges: { register(provider: RepoProvider): void };
  /** A harness's definition, as the catalog describes it. Its worker plugin registers the code that runs it. */
  readonly harnesses: { define(definition: HarnessDefinition): void };
  readonly core: {
    db: Db;
    store: EventStore;
    /**
     * Add HTTP routes. They are registered once per process and answer 404
     * while the plugin is not in effect, so turning a plugin off takes its
     * routes with it without restarting the server.
     */
    routes(register: (app: FastifyInstance) => void): void;
  };
}

export interface TrustedPlugin {
  setup(host: TrustedHost): void | Promise<void>;
}

/** Marks a built-in plugin's default export. */
export function defineTrustedPlugin(plugin: TrustedPlugin): TrustedPlugin {
  return plugin;
}
