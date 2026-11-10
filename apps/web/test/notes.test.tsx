import assert from "node:assert/strict";
import test from "node:test";
import { JSDOM } from "jsdom";
import type { ProjectNoteSummary, ProjectNoteView } from "@autopilot/contracts";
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
const { NotesWorkspace } = await import("../src/components/NotesWorkspace");
const { store } = await import("../src/lib/store");
const {
  filterNotes,
  noteDisplayTitle,
  noteQuote,
  noteStatusLabel,
  taskStatusLabel,
} = await import("../src/lib/notes");

function note(overrides: Partial<ProjectNoteView> = {}): ProjectNoteView {
  return {
    id: "pnote_1",
    projectId: "p1",
    title: "Onboarding idea",
    body: "Make the first run feel obvious.",
    excerpt: "Make the first run feel obvious.",
    status: "raw",
    promotedTask: null,
    producedTickets: [],
    revision: 1,
    createdAt: "2026-11-08T10:00:00.000Z",
    updatedAt: "2026-11-08T10:00:00.000Z",
    promotedAt: null,
    archivedAt: null,
    dismissedAt: null,
    dismissedReason: null,
    archivedFrom: null,
    dismissedFrom: null,
    createdBy: "local-user",
    updatedBy: "local-user",
    ...overrides,
  };
}

function state(notesVersion = 0, projects: UiState["projects"] = []): UiState {
  return { notesVersion, projects } as UiState;
}

function response(body: unknown, ok = true, status = 200): Response {
  return {
    ok,
    status,
    json: async () => body,
  } as Response;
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

test("note presentation helpers keep untitled notes readable and quotes bounded", () => {
  const untitled = note({ title: "", body: "\n\nFirst real line\nSecond line", excerpt: "First real line" });
  assert.equal(noteDisplayTitle(untitled), "First real line");
  assert.equal(noteDisplayTitle(note()), "Onboarding idea");
  assert.equal(noteStatusLabel("shaping"), "Shaping");
  assert.equal(taskStatusLabel("in_review"), "In Review");

  const quote = noteQuote({ title: "Big note", body: "x".repeat(30) }, 10);
  assert.match(quote, /^About this note — Big note\n\n/);
  assert.match(quote, /note truncated; open Notes to read the rest/);

  const notes = [
    note({ id: "raw" }),
    note({ id: "shaping", status: "shaping" }),
    note({ id: "archived", status: "archived" }),
  ] as ProjectNoteSummary[];
  assert.deepEqual(filterNotes(notes, "all").map((item) => item.id), ["raw", "shaping"]);
  assert.deepEqual(filterNotes(notes, "archived").map((item) => item.id), ["archived"]);
});

test("the collection hides archived notes until the Archived filter is selected", async (t) => {
  const originalFetch = globalThis.fetch;
  const active = note();
  const archived = note({
    id: "pnote_old",
    title: "Old thought",
    body: "An old idea",
    excerpt: "An old idea",
    status: "archived",
    archivedAt: "2026-11-07T10:00:00.000Z",
    archivedFrom: "raw",
    revision: 3,
  });
  globalThis.fetch = (async (input: RequestInfo | URL) => {
    const url = String(input);
    if (url.includes("/notes?")) return response({ notes: [active, archived] });
    if (url.endsWith("/notes/pnote_1")) return response({ note: active });
    if (url.endsWith("/notes/pnote_old")) return response({ note: archived });
    throw new Error(`unexpected fetch ${url}`);
  }) as typeof fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
  });

  const discussed: Array<{ title: string; body?: string }> = [];
  const workspace = mount(
    createElement(NotesWorkspace, {
      state: state(),
      projectId: "p1",
      onDiscuss: (value: { title: string; body: string }) => discussed.push(value),
    }),
  );
  try {
    await workspace.render();
    await settle(260);

    assert.match(workspace.host.textContent ?? "", /Onboarding idea/);
    assert.doesNotMatch(workspace.host.textContent ?? "", /Old thought/);

    await act(async () => button(workspace.host, "Archived").click());
    assert.match(workspace.host.textContent ?? "", /Old thought/);
    assert.match(workspace.host.textContent ?? "", /No archived notes|Old thought/);

    await act(async () => button(workspace.host, "All").click());
    const row = [...workspace.host.querySelectorAll<HTMLButtonElement>(".notes-row-open")].find((node) =>
      node.textContent?.includes("Onboarding idea"),
    );
    assert.ok(row, "the active note row renders");
    await act(async () => row.click());
    await settle(30);

    const body = workspace.host.querySelector<HTMLTextAreaElement>('textarea[aria-label="Note body"]');
    assert.ok(body, "the editor opens the full note");
    assert.equal(body.value, active.body);

    await act(async () => button(workspace.host, "Discuss with PM").click());
    assert.equal(discussed.length, 1);
    assert.equal(discussed[0]?.title, "Onboarding idea");
    assert.match(discussed[0]?.body ?? "", /Make the first run/);
  } finally {
    await workspace.unmount();
  }
});

test("a shaping note refines through the inline PM chat, not a promotion modal", async (t) => {
  const originalFetch = globalThis.fetch;
  const shaping = note({ id: "pnote_shaping", status: "shaping", title: "Shape this" });
  globalThis.fetch = (async (input: RequestInfo | URL) => {
    const url = String(input);
    if (url.includes("/notes?")) return response({ notes: [shaping] });
    if (url.endsWith("/notes/pnote_shaping")) return response({ note: shaping });
    throw new Error(`unexpected fetch ${url}`);
  }) as typeof fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
  });

  const refined: Array<Array<{ id: string; title: string }>> = [];
  const workspace = mount(
    createElement(NotesWorkspace, {
      state: state(),
      projectId: "p1",
      initialNoteId: shaping.id,
      onDiscuss: () => undefined,
      onRefine: (notes: Array<{ id: string; title: string }>) => refined.push(notes),
    }),
  );
  try {
    await workspace.render();
    await settle(260);
    assert.equal(workspace.host.querySelector('[role="dialog"]'), null);
    assert.doesNotMatch(workspace.host.textContent ?? "", /Promote to ticket/);
    assert.match(
      workspace.host.textContent ?? "",
      /Tickets are created from the inline PM refinement session\./,
    );
    await act(async () => button(workspace.host, "Refine with PM").click());
    assert.deepEqual(refined, [[{ id: shaping.id, title: shaping.title }]]);
  } finally {
    await workspace.unmount();
  }
});

test("a multi-note selection starts the existing PM composer with the notes named", async (t) => {
  const originalFetch = globalThis.fetch;
  const first = note({ id: "pnote_1", title: "First idea" });
  const second = note({ id: "pnote_2", title: "Second idea", body: "Another idea" });
  globalThis.fetch = (async (input: RequestInfo | URL) => {
    const url = String(input);
    if (url.includes("/notes?")) return response({ notes: [first, second] });
    if (url.endsWith("/notes/pnote_1")) return response({ note: first });
    if (url.endsWith("/notes/pnote_2")) return response({ note: second });
    throw new Error(`unexpected fetch ${url}`);
  }) as typeof fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
  });

  const refined: Array<Array<{ id: string; title: string }>> = [];
  const workspace = mount(
    createElement(NotesWorkspace, {
      state: state(),
      projectId: "p1",
      onDiscuss: () => undefined,
      onRefine: (notes: Array<{ id: string; title: string }>) => refined.push(notes),
    }),
  );
  try {
    await workspace.render();
    await settle(260);
    const boxes = [...workspace.host.querySelectorAll<HTMLInputElement>('input[type="checkbox"]')];
    assert.equal(boxes.length, 2);
    for (const box of boxes) await act(async () => box.click());
    await act(async () => button(workspace.host, "Refine selected with PM").click());
    assert.equal(refined.length, 1);
    assert.deepEqual(refined[0]?.map((item) => item.id).sort(), ["pnote_1", "pnote_2"]);
  } finally {
    await workspace.unmount();
  }
});

test("the first non-empty change creates the note and autosave reports Saved", async (t) => {
  const originalFetch = globalThis.fetch;
  const saved: ProjectNoteView[] = [];
  const summaries: ProjectNoteSummary[] = [];
  let createBody: any = null;
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    if (url.includes("/notes?")) return response({ notes: summaries });
    if (url === "/api/commands") {
      const command = JSON.parse(String(init?.body ?? "{}"));
      if (command.type === "projectNote.create") {
        createBody = command.payload;
        const created = note({
          id: "pnote_created",
          title: command.payload.title,
          body: command.payload.body,
          excerpt: command.payload.body,
          revision: 1,
        });
        saved.push(created);
        summaries.push(created);
        return response({ ok: true, result: { noteId: created.id, projectId: "p1", note: created } });
      }
      throw new Error(`unexpected command ${command.type}`);
    }
    if (url.endsWith("/notes/pnote_created")) return response({ note: saved[0] });
    throw new Error(`unexpected fetch ${url}`);
  }) as typeof fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
  });

  const workspace = mount(
    createElement(NotesWorkspace, {
      state: state(),
      projectId: "p1",
      onDiscuss: () => undefined,
    }),
  );
  try {
    await workspace.render();
    await settle(260);
    await act(async () => button(workspace.host, "New note").click());

    const body = workspace.host.querySelector<HTMLTextAreaElement>('textarea[aria-label="Note body"]');
    assert.ok(body, "a new note opens the editor");
    await act(async () => setValue(body, "A thought captured before it is a ticket."));
    await settle(900);

    assert.ok(createBody, "autosave created the note");
    assert.equal(createBody.body, "A thought captured before it is a ticket.");
    assert.match(workspace.host.textContent ?? "", /Saved just now/);
    assert.match(workspace.host.textContent ?? "", /A thought captured before it is a ticket\./);
  } finally {
    await workspace.unmount();
  }
});

test("a promoted note is read-only and its banner opens the ticket", async (t) => {
  const originalFetch = globalThis.fetch;
  const originalOpen = store.openProjectTask;
  const promoted = note({
    id: "pnote_promoted",
    status: "promoted",
    revision: 5,
    promotedTask: { id: "ptask_1", title: "Ship onboarding", status: "planned" },
    promotedAt: "2026-11-08T11:00:00.000Z",
  });
  let opened: string[] = [];
  store.openProjectTask = ((id: string) => {
    opened.push(id);
  }) as typeof store.openProjectTask;
  globalThis.fetch = (async (input: RequestInfo | URL) => {
    const url = String(input);
    if (url.includes("/notes?")) return response({ notes: [promoted] });
    if (url.endsWith("/notes/pnote_promoted")) return response({ note: promoted });
    throw new Error(`unexpected fetch ${url}`);
  }) as typeof fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
    store.openProjectTask = originalOpen;
  });

  const workspace = mount(
    createElement(NotesWorkspace, {
      state: state(),
      projectId: "p1",
      initialNoteId: promoted.id,
      onDiscuss: () => undefined,
    }),
  );
  try {
    await workspace.render();
    await settle(260);
    assert.equal(workspace.host.querySelector('textarea[aria-label="Note body"]'), null);
    assert.match(workspace.host.textContent ?? "", /Promoted to/);
    assert.match(workspace.host.textContent ?? "", /Ship onboarding/);
    assert.match(workspace.host.textContent ?? "", /Promoted/);

    await act(async () => button(workspace.host, "Open ticket").click());
    assert.deepEqual(opened, ["ptask_1"]);
  } finally {
    await workspace.unmount();
  }
});

test("a note can be moved to another project from the editor", async (t) => {
  const originalFetch = globalThis.fetch;
  const originalOpen = store.openNote;
  const current = note({ id: "pnote_move", status: "raw", revision: 3 });
  const moved = note({ ...current, projectId: "p2", revision: 4 });
  const commands: any[] = [];
  const opened: Array<[string, string]> = [];
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    if (url.includes("/notes?")) return response({ notes: [current] });
    if (url.endsWith("/notes/pnote_move")) return response({ note: current });
    if (url === "/api/commands") {
      const command = JSON.parse(String(init?.body ?? "{}"));
      commands.push(command);
      return response({ ok: true, result: { note: moved } });
    }
    throw new Error(`unexpected fetch ${url}`);
  }) as typeof fetch;
  store.openNote = ((projectId: string, noteId: string) => {
    opened.push([projectId, noteId]);
  }) as typeof store.openNote;
  t.after(() => {
    globalThis.fetch = originalFetch;
    store.openNote = originalOpen;
  });

  const projects = [
    { id: "p1", name: "Onboarding" },
    { id: "p2", name: "Billing" },
  ] as unknown as UiState["projects"];
  const workspace = mount(
    createElement(NotesWorkspace, {
      state: state(0, projects),
      projectId: "p1",
      initialNoteId: current.id,
      onDiscuss: () => undefined,
    }),
  );
  try {
    await workspace.render();
    await settle(260);

    await act(async () => button(workspace.host, "Move to project…").click());
    const select = workspace.host.querySelector<HTMLSelectElement>(
      'select[aria-label="Destination project"]',
    );
    assert.ok(select, "the move dialog renders a destination project select");
    await act(async () => setValue(select, "p2"));
    await act(async () => button(workspace.host, "Move note").click());
    await settle(20);

    assert.equal(commands.length, 1);
    assert.equal(commands[0].type, "projectNote.transfer");
    assert.deepEqual(commands[0].payload, {
      projectId: "p1",
      noteId: "pnote_move",
      targetProjectId: "p2",
      expectedRevision: 3,
    });
    assert.deepEqual(opened, [["p2", "pnote_move"]]);
  } finally {
    await workspace.unmount();
  }
});
