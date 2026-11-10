import assert from "node:assert/strict";
import test from "node:test";
import { JSDOM } from "jsdom";
import type { NoteCaptureView } from "@autopilot/contracts";
import type { UiState } from "../src/lib/store";

const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "http://localhost" });
const globals = globalThis as Record<string, unknown>;
globals.window = dom.window;
globals.document = dom.window.document;
globals.HTMLElement = dom.window.HTMLElement;
globals.HTMLInputElement = dom.window.HTMLInputElement;
globals.HTMLTextAreaElement = dom.window.HTMLTextAreaElement;
globals.HTMLSelectElement = dom.window.HTMLSelectElement;
globals.Node = dom.window.Node;
globals.Event = dom.window.Event;
globals.IS_REACT_ACT_ENVIRONMENT = true;

const { createElement, act } = await import("react");
const { createRoot } = await import("react-dom/client");
const { CaptureNotice } = await import("../src/components/CaptureNotice");
const { CapturePrompt } = await import("../src/components/CapturePrompt");
const { CaptureResolve } = await import("../src/components/CaptureResolve");
const { CaptureWorkspace } = await import("../src/components/CaptureWorkspace");
const {
  captureDestination,
  captureNotice,
  capturePrompt,
  captureRoutingLabel,
  unresolvedCaptures,
} = await import("../src/lib/noteCapture");
const { store } = await import("../src/lib/store");

function capture(overrides: Partial<NoteCaptureView> = {}): NoteCaptureView {
  return {
    id: "ncap_1",
    title: "Onboarding idea",
    body: "Make the first run feel obvious.",
    excerpt: "Make the first run feel obvious.",
    status: "pending",
    projectId: null,
    projectName: null,
    projectNoteId: null,
    routing: null,
    candidates: [],
    reason: null,
    error: null,
    createdAt: "2026-11-08T10:00:00.000Z",
    updatedAt: "2026-11-08T10:00:00.000Z",
    filedAt: null,
    acknowledgedAt: null,
    ...overrides,
  };
}

const filed = capture({
  status: "filed",
  projectId: "p1",
  projectName: "Onboarding",
  projectNoteId: "pnote_1",
  routing: { basis: "content", confidence: 1, shorthand: null },
});

const ambiguous = capture({
  id: "ncap_ambiguous",
  status: "needs_project",
  reason: "The note could point to more than one project.",
  candidates: [
    { projectId: "p1", projectName: "Onboarding", score: 4, reason: "name" },
    { projectId: "p2", projectName: "Billing", score: 4, reason: "name" },
  ],
});

const projects = [
  { id: "p1", name: "Onboarding" },
  { id: "p2", name: "Billing" },
] as unknown as UiState["projects"];

function state(overrides: Partial<UiState> = {}): UiState {
  return {
    captureOpen: false,
    captureResolveOpen: false,
    captureNotice: null,
    noteCaptures: [],
    noteCapturesLoaded: true,
    projects,
    ...overrides,
  } as UiState;
}

function resetStore() {
  store.set({
    captureOpen: false,
    captureResolveOpen: false,
    captureNotice: null,
    noteCaptures: [],
    noteCapturesLoaded: false,
  });
}

function response(body: unknown, ok = true, status = 200): Response {
  return { ok, status, json: async () => body } as Response;
}

async function settle(ms = 0) {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, ms));
  });
}

function mount(element: ReturnType<typeof createElement>) {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  return {
    host,
    render: (next = element) => act(async () => root.render(next)),
    unmount: () => act(async () => root.unmount()),
  };
}

function button(host: HTMLElement, text: string): HTMLButtonElement {
  const match = [...host.querySelectorAll<HTMLButtonElement>("button")].find((node) =>
    node.textContent?.includes(text),
  );
  assert.ok(match, `button "${text}" rendered`);
  return match;
}

function setValue(
  element: HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement,
  value: string,
) {
  const prototype =
    element instanceof dom.window.HTMLTextAreaElement
      ? dom.window.HTMLTextAreaElement.prototype
      : element instanceof dom.window.HTMLSelectElement
        ? dom.window.HTMLSelectElement.prototype
        : dom.window.HTMLInputElement.prototype;
  const setter = Object.getOwnPropertyDescriptor(prototype, "value")?.set;
  assert.ok(setter, "native value setter exists");
  setter.call(element, value);
  element.dispatchEvent(new dom.window.Event("input", { bubbles: true }));
  element.dispatchEvent(new dom.window.Event("change", { bubbles: true }));
}

test("filing is a toast while an unresolved route is a persistent prompt", () => {
  assert.equal(captureDestination(filed), "Filed to Onboarding");
  assert.equal(captureRoutingLabel(filed), "Inferred from note content · 100% confidence");
  assert.deepEqual(captureNotice(filed), {
    title: "Filed to Onboarding",
    body: "Onboarding idea",
    action: "open",
    actionLabel: "Open note",
  });
  assert.equal(captureNotice(ambiguous), null);
  assert.equal(captureNotice(capture({ status: "failed", error: "boom" })), null);

  const prompt = capturePrompt([ambiguous]);
  assert.equal(prompt?.title, "Autopilot couldn't place a note");
  assert.equal(prompt?.body, "The note could point to more than one project.");
  assert.equal(prompt?.count, 1);

  const failed = capture({ id: "ncap_failed", status: "failed", error: "The route failed." });
  const multiple = capturePrompt([ambiguous, failed]);
  assert.equal(multiple?.title, "Autopilot couldn't place 2 notes");
  assert.equal(multiple?.body, "The note could point to more than one project.");
  assert.deepEqual(unresolvedCaptures([filed, ambiguous, failed]).map((item) => item.id), [
    "ncap_ambiguous",
    "ncap_failed",
  ]);

  const unknownShorthand = capture({
    status: "needs_project",
    routing: { basis: "shorthand", confidence: 0, shorthand: "unknown" },
  });
  assert.match(captureRoutingLabel(unknownShorthand) ?? "", /did not resolve/);
  assert.equal(capturePrompt([capture(), filed]), null);
});

test("quick capture is one free-text field, with no recent-captures list or title form", async (t) => {
  const originalFetch = globalThis.fetch;
  const commands: any[] = [];
  resetStore();
  store.set({ captureOpen: true });
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    if (url === "/api/commands") {
      const command = JSON.parse(String(init?.body ?? "{}"));
      commands.push(command);
      return response({ ok: true, result: { capture: capture() } });
    }
    throw new Error(`unexpected fetch ${url}`);
  }) as typeof fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
    resetStore();
  });

  const view = mount(createElement(CaptureWorkspace, { state: state({ captureOpen: true }) }));
  try {
    await view.render();
    await settle();

    assert.equal(
      view.host.querySelector('input[aria-label="Note title"]'),
      null,
      "the quick modal has no title field",
    );
    assert.doesNotMatch(view.host.textContent ?? "", /Recent captures/);
    assert.doesNotMatch(view.host.textContent ?? "", /Title \(optional\)/);
    const body = view.host.querySelector<HTMLTextAreaElement>('textarea[aria-label="Rough note"]');
    assert.ok(body, "the single free-text field renders");

    await act(async () => setValue(body, "Make the first run feel obvious."));
    await act(async () => {
      body.dispatchEvent(
        new dom.window.KeyboardEvent("keydown", { key: "Enter", bubbles: true }),
      );
    });
    await settle(20);

    assert.equal(commands.length, 1);
    assert.equal(commands[0].type, "note.capture");
    assert.deepEqual(commands[0].payload, { body: "Make the first run feel obvious." });
    assert.equal(store.state.captureOpen, false, "Return closes the quick modal after accepting");
    assert.equal(store.state.noteCaptures[0]?.status, "pending");

    // Shift+Return keeps composing instead of submitting.
    store.set({ captureOpen: true });
    await view.render(createElement(CaptureWorkspace, { state: state({ captureOpen: true }) }));
    const again = view.host.querySelector<HTMLTextAreaElement>('textarea[aria-label="Rough note"]');
    assert.ok(again);
    await act(async () => setValue(again, "Second line"));
    await act(async () => {
      again.dispatchEvent(
        new dom.window.KeyboardEvent("keydown", { key: "Enter", shiftKey: true, bubbles: true }),
      );
    });
    await settle(20);
    assert.equal(commands.length, 1, "Shift+Return does not submit");
  } finally {
    await view.unmount();
  }
});

test("the persistent prompt opens the dedicated resolve modal", async (t) => {
  resetStore();
  t.after(resetStore);
  const view = mount(
    createElement(CapturePrompt, { state: state({ noteCaptures: [ambiguous] }) }),
  );
  try {
    await view.render();
    await settle();
    assert.match(view.host.textContent ?? "", /Autopilot couldn't place a note/);
    assert.match(view.host.textContent ?? "", /point to more than one project/);
    assert.equal(
      view.host.querySelector('button[aria-label*="Dismiss"]'),
      null,
      "the unresolved prompt has no dismiss action",
    );

    await act(async () => button(view.host, "Choose project").click());
    assert.equal(store.state.captureResolveOpen, true);
  } finally {
    await view.unmount();
  }
});

test("the resolve modal files the note into the chosen project", async (t) => {
  const originalFetch = globalThis.fetch;
  const commands: any[] = [];
  resetStore();
  store.set({ captureResolveOpen: true });
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    if (url === "/api/note-captures") return response({ captures: [ambiguous] });
    if (url === "/api/commands") {
      const command = JSON.parse(String(init?.body ?? "{}"));
      commands.push(command);
      return response({
        ok: true,
        result: {
          capture: {
            ...ambiguous,
            status: "filed",
            projectId: "p2",
            projectName: "Billing",
            projectNoteId: "pnote_2",
            routing: { basis: "manual", confidence: 1, shorthand: null },
          },
        },
      });
    }
    throw new Error(`unexpected fetch ${url}`);
  }) as typeof fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
    resetStore();
  });

  const view = mount(
    createElement(CaptureResolve, {
      state: state({ captureResolveOpen: true, noteCaptures: [ambiguous] }),
    }),
  );
  try {
    await view.render();
    await settle();
    assert.match(view.host.textContent ?? "", /Where should this note go\?/);

    await act(async () => button(view.host, "Billing").click());
    await settle(20);

    assert.equal(commands.length, 1);
    assert.equal(commands[0].type, "note.capture.resolve");
    assert.equal(commands[0].payload.captureId, "ncap_ambiguous");
    assert.equal(commands[0].payload.projectId, "p2");
    assert.equal(store.state.noteCaptures[0]?.status, "filed");
    assert.equal(store.state.captureResolveOpen, false, "resolving the last note closes the modal");
  } finally {
    await view.unmount();
  }
});

test("a failed route stays in the prompt and can be retried from the resolve modal", async (t) => {
  const originalFetch = globalThis.fetch;
  const commands: any[] = [];
  const failed = capture({
    id: "ncap_failed",
    status: "failed",
    error: "The note could not be routed: no projects.",
  });
  resetStore();
  store.set({ captureResolveOpen: true });
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    if (url === "/api/note-captures") return response({ captures: [failed] });
    if (url === "/api/commands") {
      const command = JSON.parse(String(init?.body ?? "{}"));
      commands.push(command);
      return response({ ok: true, result: { capture: { ...failed, status: "pending", error: null } } });
    }
    throw new Error(`unexpected fetch ${url}`);
  }) as typeof fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
    resetStore();
  });

  const prompt = mount(createElement(CapturePrompt, { state: state({ noteCaptures: [failed] }) }));
  try {
    await prompt.render();
    assert.match(prompt.host.textContent ?? "", /Autopilot couldn't place a note/);
    assert.match(prompt.host.textContent ?? "", /could not be routed/);
  } finally {
    await prompt.unmount();
  }

  const view = mount(
    createElement(CaptureResolve, {
      state: state({ captureResolveOpen: true, noteCaptures: [failed] }),
    }),
  );
  try {
    await view.render();
    await settle();
    await act(async () => button(view.host, "Retry").click());
    await settle(20);
    assert.equal(commands.length, 1);
    assert.equal(commands[0].type, "note.capture.retry");
    assert.equal(commands[0].payload.captureId, "ncap_failed");
  } finally {
    await view.unmount();
  }
});

test("the filed toast opens the note in its destination", async (t) => {
  const originalOpen = store.openNote;
  resetStore();
  const opened: Array<[string, string]> = [];
  store.openNote = ((projectId: string, noteId: string) => {
    opened.push([projectId, noteId]);
  }) as typeof store.openNote;
  t.after(() => {
    store.openNote = originalOpen;
    resetStore();
  });

  const view = mount(
    createElement(CaptureNotice, {
      state: state({ captureNotice: filed, noteCaptures: [ambiguous] }),
    }),
  );
  try {
    await view.render();
    assert.match(view.host.textContent ?? "", /Filed to Onboarding/);
    assert.match(view.host.querySelector(".capture-notice")?.className ?? "", /with-prompt/);
    await act(async () => button(view.host, "Open note").click());
    assert.deepEqual(opened, [["p1", "pnote_1"]]);
  } finally {
    await view.unmount();
  }
});

test("unresolved captures are re-read on a fresh open", async (t) => {
  const originalFetch = globalThis.fetch;
  resetStore();
  globalThis.fetch = (async (input: RequestInfo | URL) => {
    const url = String(input);
    if (url === "/api/note-captures") return response({ captures: [ambiguous] });
    throw new Error(`unexpected fetch ${url}`);
  }) as typeof fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
    resetStore();
  });

  await act(async () => {
    await store.refreshNoteCaptures();
  });
  assert.equal(store.state.noteCaptures[0]?.status, "needs_project");

  const view = mount(createElement(CapturePrompt, { state: { ...store.state } }));
  try {
    await view.render();
    assert.match(view.host.textContent ?? "", /Autopilot couldn't place a note/);
  } finally {
    await view.unmount();
  }
});
