import assert from "node:assert/strict";
import test from "node:test";
import type { ProjectHarnessPolicy } from "@autopilot/contracts";
import type { Db } from "../db";
import type { AppUpdater } from "./app-update";
import { CommandService } from "./commands";
import type { RepoManager } from "./repo-manager";
import type { EventStore } from "./store";

interface Route {
  adapter?: string;
  model?: string;
  reason?: string;
  error?: string;
}

function runtime(adapters: string[]) {
  return {
    name: "test-runtime",
    capabilities: {
      adapters,
      models: adapters.map((adapter) => `${adapter}/default`),
    },
  };
}

function serviceWithRuntimes(runtimes: unknown[]): CommandService {
  const db = {
    rows: async (sql: string) => (sql.includes("from runtimes") ? runtimes : []),
  } as unknown as Db;
  return new CommandService(db, {} as EventStore, {} as RepoManager, {} as AppUpdater);
}

function choose(
  service: CommandService,
  requestedAdapter: string | undefined,
  policy: Partial<ProjectHarnessPolicy>,
): Promise<Route> {
  const privateService = service as unknown as {
    chooseRouting(
      adapter?: string,
      model?: string,
      policy?: ProjectHarnessPolicy,
    ): Promise<Route>;
  };
  return privateService.chooseRouting(requestedAdapter, undefined, {
    allowedHarnesses: null,
    defaultHarness: null,
    harnessAccounts: {},
    harnessModels: {},
    ...policy,
  });
}

const unrestricted: ProjectHarnessPolicy = {
  allowedHarnesses: null,
  defaultHarness: null,
  harnessAccounts: {},
  harnessModels: {},
};

test("auto-routing only considers harnesses assigned to the project", async () => {
  const service = serviceWithRuntimes([runtime(["opencode", "claude"])]);
  const route = await choose(service, undefined, {
    allowedHarnesses: ["claude"],
    defaultHarness: null,
  });

  assert.equal(route.adapter, "claude");
  assert.match(route.reason ?? "", /allowed harness/);
});

test("the project default harness wins when it is online and assigned", async () => {
  const service = serviceWithRuntimes([runtime(["opencode", "claude", "codex"])]);
  const route = await choose(service, undefined, {
    allowedHarnesses: ["claude", "codex"],
    defaultHarness: "codex",
  });

  assert.equal(route.adapter, "codex");
  assert.match(route.reason ?? "", /project default/);
});

test("an unassigned harness cannot be requested explicitly", async () => {
  const service = serviceWithRuntimes([runtime(["opencode", "claude"])]);
  const route = await choose(service, "opencode", {
    allowedHarnesses: ["claude"],
    defaultHarness: "claude",
  });

  assert.equal(route.adapter, undefined);
  assert.match(route.error ?? "", /not assigned to this project/);
  assert.match(route.error ?? "", /claude/);
});

test("an empty assignment fails closed instead of falling back to scripted", async () => {
  const service = serviceWithRuntimes([runtime(["opencode", "claude"])]);
  const route = await choose(service, undefined, {
    allowedHarnesses: [],
    defaultHarness: null,
  });

  assert.equal(route.adapter, undefined);
  assert.match(route.error ?? "", /no harness assigned/i);
});

test("an assigned harness that is offline reports the assignment instead of running another", async () => {
  const service = serviceWithRuntimes([runtime(["opencode"])]);
  const route = await choose(service, undefined, {
    allowedHarnesses: ["claude"],
    defaultHarness: null,
  });

  assert.equal(route.adapter, undefined);
  assert.match(route.error ?? "", /assigned harnesses \(claude\)/);
});

test("without an assignment the previous ambient routing is unchanged", async () => {
  const service = serviceWithRuntimes([runtime(["codex", "opencode"])]);
  const route = await choose(service, undefined, unrestricted);

  assert.equal(route.adapter, "opencode");
  assert.match(route.reason ?? "", /detected harness/);
});

test("the deterministic adapter remains requestable under a restricted project", async () => {
  const service = serviceWithRuntimes([runtime(["claude"])]);
  const route = await choose(service, "scripted", {
    allowedHarnesses: ["claude"],
    defaultHarness: null,
  });

  assert.equal(route.adapter, "scripted");
});
