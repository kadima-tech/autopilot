import assert from "node:assert/strict";
import test from "node:test";
import { JSDOM } from "jsdom";
import type { ProjectView } from "@autopilot/contracts";

/**
 * The reconnect action is rendered from an auth-error surface (the Integrations
 * panel) and must complete the device flow without a navigation or restart.
 * These tests drive the real component with a fake control plane.
 */
const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "http://localhost" });
const globals = globalThis as Record<string, unknown>;
globals.window = dom.window;
globals.document = dom.window.document;
globals.HTMLElement = dom.window.HTMLElement;
globals.Node = dom.window.Node;
globals.Event = dom.window.Event;
globals.IS_REACT_ACT_ENVIRONMENT = true;
// The device verification page is opened in a new tab by the real component.
(dom.window as unknown as { open: () => null }).open = () => null;

const { createElement, act } = await import("react");
const { createRoot } = await import("react-dom/client");
const { GithubIntegrationPanel } = await import("../src/components/GithubIntegrationPanel");
const { store } = await import("../src/lib/store");

function project(): ProjectView {
  return {
    id: "p1",
    name: "Checkout",
    slug: "checkout",
    stage: "active",
    description: "Storefront and its API",
    repoName: "web",
    hasRemote: true,
    provider: "github",
    organization: "acme",
    sortOrder: 0,
    source: null,
    active: false,
    activeWorkstreams: 0,
    openWorkspaces: 0,
    totalWorkspaces: 0,
    lastActiveAt: null,
    repositoryCount: 1,
    taskCount: 0,
    configuration: {},
    repositories: [],
    integrations: [
      {
        id: "int_github",
        projectId: "p1",
        provider: "github",
        name: "GitHub Issues",
        enabled: true,
        config: {
          hasToken: true,
          tokenSource: "oauth",
          oauthLogin: "octocat",
          oauthScopes: ["repo"],
          oauthAvailable: true,
          repository: "acme/web",
        },
        configured: true,
        auth: {
          state: "needs_reauth",
          message:
            "GitHub rejected the saved credential (Bad credentials). Reconnect GitHub to authorize this project again.",
          reconnectable: true,
        },
        status: { state: "error", message: "GitHub rejected the saved credential." },
        lastSyncedAt: new Date().toISOString(),
        createdAt: new Date().toISOString(),
        updatedAt: new Date().toISOString(),
      },
    ],
  };
}

interface FakeCall {
  url: string;
  method: string;
  body: any;
}

function fakeFetch(handler: (call: FakeCall) => { status: number; payload: unknown }) {
  const calls: FakeCall[] = [];
  const fetchImpl = async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    const method = String(init?.method ?? "GET");
    let body: any = null;
    if (typeof init?.body === "string") {
      try {
        body = JSON.parse(init.body);
      } catch {
        body = init.body;
      }
    }
    const call = { url, method, body };
    calls.push(call);
    const { status, payload } = handler(call);
    return {
      ok: status >= 200 && status < 300,
      status,
      json: async () => payload,
      text: async () => JSON.stringify(payload),
      headers: { get: () => null },
    } as unknown as Response;
  };
  globals.fetch = fetchImpl as typeof fetch;
  return calls;
}

async function mount(element: ReturnType<typeof createElement>) {
  const container = dom.window.document.createElement("div");
  dom.window.document.body.appendChild(container);
  const root = createRoot(container);
  await act(async () => {
    root.render(element);
  });
  return {
    container,
    async unmount() {
      await act(async () => root.unmount());
      container.remove();
    },
  };
}

test("reconnecting from the auth-error panel completes in place and recovers the surface", async (t) => {
  const calls = fakeFetch((call) => {
    if (call.url.endsWith("/api/integrations/github/oauth/status")) {
      return { status: 200, payload: { available: true, scope: "repo" } };
    }
    if (call.method === "POST" && call.url.endsWith("/integrations/github/oauth/start")) {
      return {
        status: 200,
        payload: {
          flowId: "flow_1",
          userCode: "ABCD-1234",
          verificationUri: "https://github.com/login/device",
          expiresAt: new Date(Date.now() + 900_000).toISOString(),
          intervalSeconds: 5,
        },
      };
    }
    if (call.method === "POST" && call.url.endsWith("/oauth/flow_1/poll")) {
      return {
        status: 200,
        payload: {
          state: "complete",
          login: "octocat",
          scopes: ["repo"],
          integration: { config: { hasToken: true } },
        },
      };
    }
    return { status: 200, payload: {} };
  });

  let snapshots = 0;
  const originalSnapshot = store.refreshSnapshot;
  const originalTasks = store.refreshProjectTasks;
  store.refreshSnapshot = async () => {
    snapshots += 1;
  };
  store.refreshProjectTasks = async () => {};

  const view = await mount(createElement(GithubIntegrationPanel, { project: project() }));
  t.after(async () => {
    store.refreshSnapshot = originalSnapshot;
    store.refreshProjectTasks = originalTasks;
    await view.unmount();
  });

  const reconnect = [...view.container.querySelectorAll("button")].find((button) =>
    button.textContent?.includes("Reconnect GitHub"),
  );
  assert.ok(reconnect, "the auth-error panel offers the reconnect action");

  await act(async () => {
    reconnect!.click();
    // The component polls immediately after the flow starts.
    await new Promise((resolve) => setTimeout(resolve, 10));
  });

  const startCall = calls.find((call) =>
    call.url.endsWith("/integrations/github/oauth/start"),
  );
  assert.ok(startCall);
  assert.equal(startCall!.body.integrationId, "int_github");
  assert.equal(startCall!.body.config.repository, "acme/web");
  const pollCall = calls.find((call) => call.url.endsWith("/oauth/flow_1/poll"));
  assert.ok(pollCall, "the same page polls the device flow");

  assert.match(view.container.textContent ?? "", /Connected to GitHub as @octocat/);
  assert.equal(snapshots, 1, "the surface refreshes itself after reconnecting");
  assert.doesNotMatch(view.container.innerHTML, /gho_|ghp_|ghr_/);
});

test("a failed reconnect shows the reason and a readable next step on the same surface", async (t) => {
  fakeFetch((call) => {
    if (call.url.endsWith("/api/integrations/github/oauth/status")) {
      return { status: 200, payload: { available: true, scope: "repo" } };
    }
    if (call.method === "POST" && call.url.endsWith("/integrations/github/oauth/start")) {
      return {
        status: 400,
        payload: {
          error:
            "GitHub could not start the OAuth device flow: Device Flow is not enabled on the GitHub OAuth App.",
        },
      };
    }
    return { status: 200, payload: {} };
  });

  const view = await mount(createElement(GithubIntegrationPanel, { project: project() }));
  t.after(async () => {
    await view.unmount();
  });

  const reconnect = [...view.container.querySelectorAll("button")].find((button) =>
    button.textContent?.includes("Reconnect GitHub"),
  );
  assert.ok(reconnect);

  await act(async () => {
    reconnect!.click();
    await new Promise((resolve) => setTimeout(resolve, 10));
  });

  assert.match(view.container.textContent ?? "", /Reconnect failed\./);
  assert.match(view.container.textContent ?? "", /Device Flow is not enabled/);
  assert.match(view.container.textContent ?? "", /GITHUB_OAUTH_CLIENT_ID/);
});
