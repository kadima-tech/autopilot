import type { FastifyInstance } from "fastify";
import type { HarnessDefinition } from "@autopilot/contracts";
import type { PluginHost } from "@autopilot/plugin-api";
import type { Db } from "../db";
import type { CaptureRuntimes } from "../domain/design-grounding";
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
  readonly core: TrustedCore;
}

/** The core services a built-in plugin's `setup` and `routes` are given. */
export interface TrustedCore {
  db: Db;
  store: EventStore;
  /** The connected computers a playbook command can run on. Absent when no worker hub runs (tests). */
  runtimes?: CaptureRuntimes;
}

export interface TrustedPlugin {
  setup(host: TrustedHost): void | Promise<void>;
  /**
   * Add HTTP routes. Fastify cannot add a route once the server listens, so
   * every built-in plugin's routes are registered at start, whether the
   * plugin is in effect or not; they answer 404 while it is not, so turning
   * a plugin off and on again works without restarting the server. A route
   * must not depend on `setup` having run before it is in effect.
   */
  routes?(app: FastifyInstance, core: TrustedCore): void;
}

/** Marks a built-in plugin's default export. */
export function defineTrustedPlugin(plugin: TrustedPlugin): TrustedPlugin {
  return plugin;
}
