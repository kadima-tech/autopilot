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
const { CaptureWorkspace } = await import("../src/components/CaptureWorkspace");
const { captureNotice, captureRoutingLabel, captureDestination } = await import("../src/lib/noteCapture");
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

const projects = [
  { id: "p1", name: "Onboarding" },
  { id: "p2", name: "Billing" },
] as unknown as UiState["projects"];

function state(captures: NoteCaptureView[], open = true): UiState {
  return {
    captureOpen: open,
    projects,
    noteCaptures: captures,
    noteCapturesLoaded: true,
  } as UiState;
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

test("notification content names the destination and keeps failure recoverable", () => {
  const filed = capture({
    status: "filed",
    projectId: "p1",
    projectName: "Onboarding",
    projectNoteId: "pnote_1",
    routing: { basis: "content", confidence: 1, shorthand: null },
  });
  assert.equal(captureDestination(filed), "Filed to Onboarding");
  assert.equal(captureRoutingLabel(filed), "Inferred from note content · 100% confidence");
  assert.deepEqual(captureNotice(filed), {
    title: "Filed to Onboarding",
    body: "Onboarding idea",
    action: "open",
    actionLabel: "Open note",
  });

  const failed = capture({
    status: "failed",
    error: "The note could not be routed: database unavailable",
  });
  assert.equal(captureNotice(failed)?.action, "retry");
  assert.match(captureNotice(failed)?.body ?? "", /database unavailable/);

  const ambiguous = capture({
    status: "needs_project",
    reason: "The note could point to more than one project.",
    candidates: [{ projectId: "p2", projectName: "Billing", score: 3, reason: "name" }],
  });
  assert.equal(captureNotice(ambiguous)?.action, "choose");
  assert.equal(captureNotice(ambiguous)?.title, "Which project should this note go to?");

  const unknownShorthand = capture({
    status: "needs_project",
    routing: { basis: "shorthand", confidence: 0, shorthand: "unknown" },
  });
  assert.match(captureRoutingLabel(unknownShorthand) ?? "", /did not resolve/);

  assert.equal(captureNotice(capture()), null);
});

test("capture accepts a note with no project and shows pending then filed", async (t) => {
  const originalFetch = globalThis.fetch;
  const originalOpen = store.openNote;
  const commands: any[] = [];
  const pending = capture();
  const filed = capture({
    status: "filed",
    projectId: "p1",
    projectName: "Onboarding",
    projectNoteId: "pnote_1",
    routing: { basis: "content", confidence: 1, shorthand: null },
  });
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    if (url === "/api/note-captures") return response({ captures: [] });
    if (url === "/api/commands") {
      const command = JSON.parse(String(init?.body ?? "{}"));
      commands.push(command);
      return response({ ok: true, result: { capture: pending } });
    }
    throw new Error(`unexpected fetch ${url}`);
  }) as typeof fetch;
  const opened: Array<[string, string]> = [];
  store.openNote = ((projectId: string, noteId: string) => {
    opened.push([projectId, noteId]);
    store.set({ captureOpen: false });
  }) as typeof store.openNote;
  t.after(() => {
    globalThis.fetch = originalFetch;
    store.openNote = originalOpen;
  });

  const workspace = mount(createElement(CaptureWorkspace, { state: state([]) }));
  try {
    await workspace.render();
    await settle();

    const body = workspace.host.querySelector<HTMLTextAreaElement>('textarea[aria-label="Rough note"]');
    assert.ok(body, "the global capture body renders");
    await act(async () => setValue(body, "Make the first run feel obvious."));
    await act(async () => button(workspace.host, "Capture note").click());
    await settle(20);

    assert.equal(commands.length, 1);
    assert.equal(commands[0].type, "note.capture");
    assert.equal(commands[0].payload.body, "Make the first run feel obvious.");
    assert.equal("projectId" in commands[0].payload, false, "capture never asks for a project");
    assert.match(workspace.host.textContent ?? "", /Captured\. Routing in the background/);
    assert.equal(store.state.noteCaptures[0]?.status, "pending");

    await workspace.render(createElement(CaptureWorkspace, { state: state([filed]) }));
    assert.match(workspace.host.textContent ?? "", /Filed to Onboarding/);
    assert.match(workspace.host.textContent ?? "", /Open note/);
    await act(async () => button(workspace.host, "Open note").click());
    assert.deepEqual(opened, [["p1", "pnote_1"]]);
  } finally {
    await workspace.unmount();
  }
});

test("an ambiguous route asks and files to the chosen project", async (t) => {
  const originalFetch = globalThis.fetch;
  const commands: any[] = [];
  const unresolved = capture({
    id: "ncap_ambiguous",
    status: "needs_project",
    reason: "The note could point to more than one project.",
    candidates: [
      { projectId: "p1", projectName: "Onboarding", score: 4, reason: "name" },
      { projectId: "p2", projectName: "Billing", score: 4, reason: "name" },
    ],
  });
  const filed = capture({
    ...unresolved,
    status: "filed",
    projectId: "p2",
    projectName: "Billing",
    projectNoteId: "pnote_2",
    routing: { basis: "manual", confidence: 1, shorthand: null },
  });
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    if (url === "/api/note-captures") return response({ captures: [unresolved] });
    if (url === "/api/commands") {
      const command = JSON.parse(String(init?.body ?? "{}"));
      commands.push(command);
      return response({ ok: true, result: { capture: filed } });
    }
    throw new Error(`unexpected fetch ${url}`);
  }) as typeof fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
  });

  const workspace = mount(createElement(CaptureWorkspace, { state: state([unresolved]) }));
  try {
    await workspace.render();
    await settle();
    assert.match(workspace.host.textContent ?? "", /point to more than one project/);

    await act(async () => button(workspace.host, "Billing").click());
    await settle(20);
    assert.equal(commands.length, 1);
    assert.equal(commands[0].type, "note.capture.resolve");
    assert.equal(commands[0].payload.captureId, "ncap_ambiguous");
    assert.equal(commands[0].payload.projectId, "p2");
    assert.match(workspace.host.textContent ?? "", /Filed to Billing/);
  } finally {
    await workspace.unmount();
  }
});

test("a filed note can be moved and the tray follows the destination", async (t) => {
  const originalFetch = globalThis.fetch;
  const commands: any[] = [];
  const filed = capture({
    id: "ncap_move",
    status: "filed",
    projectId: "p1",
    projectName: "Onboarding",
    projectNoteId: "pnote_move",
    routing: { basis: "shorthand", confidence: 1, shorthand: "onboarding" },
  });
  const moved = capture({
    ...filed,
    projectId: "p2",
    projectName: "Billing",
  });
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    if (url === "/api/note-captures") return response({ captures: [moved] });
    if (url === "/api/commands") {
      const command = JSON.parse(String(init?.body ?? "{}"));
      commands.push(command);
      return response({ ok: true, result: { note: {} } });
    }
    throw new Error(`unexpected fetch ${url}`);
  }) as typeof fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
  });

  const workspace = mount(createElement(CaptureWorkspace, { state: state([filed]) }));
  try {
    await workspace.render();
    await settle();
    assert.match(workspace.host.textContent ?? "", /Routed by #onboarding/);

    await act(async () => button(workspace.host, "Move").click());
    const select = workspace.host.querySelector<HTMLSelectElement>(
      'select[aria-label="Move note to another project"]',
    );
    assert.ok(select, "the transfer destination select renders");
    await act(async () => setValue(select, "p2"));
    await act(async () => button(workspace.host, "Move note").click());
    await settle(20);

    assert.equal(commands.length, 1);
    assert.equal(commands[0].type, "projectNote.transfer");
    assert.deepEqual(commands[0].payload, {
      projectId: "p1",
      noteId: "pnote_move",
      targetProjectId: "p2",
    });

    await workspace.render(createElement(CaptureWorkspace, { state: state([moved]) }));
    assert.match(workspace.host.textContent ?? "", /Filed to Billing/);
  } finally {
    await workspace.unmount();
  }
});

test("a persisted filed capture is re-read on a fresh open", async (t) => {
  const originalFetch = globalThis.fetch;
  const filed = capture({
    status: "filed",
    projectId: "p1",
    projectName: "Onboarding",
    projectNoteId: "pnote_persisted",
  });
  globalThis.fetch = (async (input: RequestInfo | URL) => {
    const url = String(input);
    if (url === "/api/note-captures") return response({ captures: [filed] });
    throw new Error(`unexpected fetch ${url}`);
  }) as typeof fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
  });

  store.set({ noteCaptures: [], noteCapturesLoaded: false });
  await act(async () => {
    await store.refreshNoteCaptures();
  });
  assert.equal(store.state.noteCaptures[0]?.status, "filed");
  assert.equal(store.state.noteCaptures[0]?.projectName, "Onboarding");

  const workspace = mount(
    createElement(CaptureWorkspace, { state: { ...store.state, captureOpen: true } }),
  );
  try {
    await workspace.render();
    await settle();
    assert.match(workspace.host.textContent ?? "", /Filed to Onboarding/);
    assert.match(workspace.host.textContent ?? "", /Open note/);
  } finally {
    await workspace.unmount();
  }
});
