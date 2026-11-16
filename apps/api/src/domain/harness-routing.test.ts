import assert from "node:assert/strict";
import test from "node:test";
import type { ProjectHarnessPolicy } from "@autopilot/contracts";
import type { Db } from "../db";
import { seededAccountRows } from "../db/testing";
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
    // Every harness has one connected account: a run needs a configured account as well as a runtime.
    rows: async (sql: string) => (sql.includes("from runtimes") ? runtimes : (seededAccountRows(sql) ?? [])),
  } as unknown as Db;
  return new CommandService(db, {} as EventStore, {} as RepoManager, {} as AppUpdater);
}

async function choose(
  service: CommandService,
  requestedAdapter: string | undefined,
  policy: Partial<ProjectHarnessPolicy>,
  requestedModel?: string,
): Promise<Route> {
  const privateService = service as unknown as {
    chooseRouting(
      adapter?: string,
      model?: string,
      policy?: ProjectHarnessPolicy,
    ): Promise<Route>;
  };
  const resolved = await privateService.chooseRouting(requestedAdapter, requestedModel, {
    allowedHarnesses: null,
    defaultHarness: null,
    harnessAccounts: {},
    harnessModels: {},
    autoRouteModels: true,
    ...policy,
  });
  return "error" in resolved
    ? resolved
    : { adapter: resolved.adapter, model: resolved.model ?? "", reason: resolved.reason };
}

function runtimeWithModels(adapter: string, models: string[]) {
  return {
    name: "test-runtime",
    capabilities: {
      adapters: [adapter],
      harnesses: [
        {
          id: adapter,
          adapter,
          status: "ready",
          models: {
            status: "ok",
            models: models.map((id) => ({ id, label: id })),
            stale: false,
            checkedAt: new Date().toISOString(),
            detail: null,
          },
        },
      ],
    },
  };
}

const unrestricted: ProjectHarnessPolicy = {
  allowedHarnesses: null,
  defaultHarness: null,
  harnessAccounts: {},
  harnessModels: {},
  autoRouteModels: true,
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

test("without an assignment auto-routing follows the global fallback order", async () => {
  const service = serviceWithRuntimes([runtime(["opencode", "codex"])]);
  const route = await choose(service, undefined, unrestricted);

  assert.equal(route.adapter, "codex");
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

test("a saved project model is the model the run actually uses", async () => {
  const service = serviceWithRuntimes([runtimeWithModels("claude", ["opus-4", "sonnet"])]);
  const route = await choose(service, "claude", {
    allowedHarnesses: ["claude"],
    defaultHarness: "claude",
    harnessModels: { claude: "opus-4" },
  });

  assert.equal(route.adapter, "claude");
  assert.equal(route.model, "claude/opus-4", "the saved choice is qualified with its harness");
});

test("an explicit request model wins over the project's saved model", async () => {
  const service = serviceWithRuntimes([runtimeWithModels("claude", ["opus-4", "sonnet"])]);
  const route = await choose(
    service,
    "claude",
    { allowedHarnesses: ["claude"], defaultHarness: "claude", harnessModels: { claude: "opus-4" } },
    "sonnet",
  );

  assert.equal(route.model, "claude/sonnet");
});

test("an explicit harness default is recorded, not hidden as unset", async () => {
  const service = serviceWithRuntimes([runtimeWithModels("claude", ["opus-4"])]);
  const route = await choose(service, "claude", {
    allowedHarnesses: ["claude"],
    defaultHarness: "claude",
    harnessModels: { claude: "default" },
  });

  assert.equal(route.model, "claude/default");
});

test("a saved model the harness no longer reports blocks routing with the alternatives", async () => {
  const service = serviceWithRuntimes([runtimeWithModels("claude", ["opus-4", "sonnet"])]);
  const route = await choose(service, "claude", {
    allowedHarnesses: ["claude"],
    defaultHarness: "claude",
    harnessModels: { claude: "retired" },
  });

  assert.equal(route.adapter, undefined);
  assert.match(route.error ?? "", /no longer supported|cannot be used/);
  assert.match(route.error ?? "", /currently reports|not currently reported/);
  assert.match(route.error ?? "", /opus-4, sonnet/);
});

test("an unavailable catalog keeps a saved model as unverified instead of substituting", async () => {
  const service = serviceWithRuntimes([runtime(["claude"])]);
  const route = await choose(service, "claude", {
    allowedHarnesses: ["claude"],
    defaultHarness: "claude",
    harnessModels: { claude: "private-preview" },
  });

  assert.equal(route.adapter, "claude");
  assert.equal(route.model, "claude/private-preview", "absence of a live list is not proof the model was removed");
});
