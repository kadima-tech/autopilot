import assert from "node:assert/strict";
import test from "node:test";
import { JSDOM } from "jsdom";
import type { ChatEntry } from "@autopilot/contracts";

const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "http://localhost" });
const globals = globalThis as Record<string, unknown>;
globals.window = dom.window;
globals.document = dom.window.document;
globals.HTMLElement = dom.window.HTMLElement;
globals.Node = dom.window.Node;
globals.Event = dom.window.Event;
globals.IS_REACT_ACT_ENVIRONMENT = true;

const { createElement, act, useState } = await import("react");
const { createRoot } = await import("react-dom/client");
const { Chat } = await import("../src/chat/Chat");
const { PLANNING_CHAT } = await import("../src/chat/spec");
const { planningWidgets } = await import("../src/chat/widgets/sets");
const { entryTextWeight } = await import("../src/chat/timeline");
const { MIN_VISIBLE_ENTRIES, VISIBLE_TEXT_BUDGET, budgetedTailCount } = await import("../src/lib/activityWindow");

type Source = import("../src/chat/source").ChatSource;

function table(rows: number, cols: number, tag: string): string {
  const head = `| ${Array.from({ length: cols }, (_, c) => `Column ${c}`).join(" | ")} |`;
  const sep = `| ${Array.from({ length: cols }, () => "---").join(" | ")} |`;
  const body = Array.from({ length: rows }, (_, r) =>
    `| ${Array.from({ length: cols }, (_, c) => `**${tag}-${r}-${c}** \`code_${c}\` some _emphasis_ [link](https://example.com/${r})`).join(" | ")} |`);
  return [head, sep, ...body].join("\n");
}

/** A long PM thread: every third answer carries a 60×8 Markdown table, like the transcript that froze the workbench. */
function pmThread(count: number, offset = 0, large = true): ChatEntry[] {
  const entries: ChatEntry[] = [];
  for (let index = offset; index < offset + count; index += 1) {
    const createdAt = new Date(Date.UTC(2026, 10, 1, 8, 0, index)).toISOString();
    entries.push({ key: `u${index}`, seq: index * 2, turnId: `t${index}`, createdAt, role: "user", kind: "text", text: `Question ${index}?` });
    entries.push({
      key: `a${index}`, seq: index * 2 + 1, turnId: `t${index}`, createdAt, role: "agent", kind: "text",
      text: `## Answer ${index}\n\nSee below.\n\n${large && index % 3 === 0 ? table(60, 8, `t${index}`) : table(4, 3, `t${index}`)}`,
    });
  }
  return entries;
}

function source(entries: ChatEntry[], overrides: Partial<Source> = {}): Source {
  return {
    view: { entries, turn: null, hasOlder: false, loading: false, loadingOlder: false, error: null, version: 0 },
    send: async () => ({ ok: true }),
    decide: () => undefined,
    loadOlder: () => null,
    ...overrides,
  };
}

async function mount(element: ReturnType<typeof createElement>) {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(element));
  return {
    host,
    async unmount() {
      await act(async () => root.unmount());
      host.remove();
    },
  };
}

test("the window keeps the newest rows within a count cap and a text budget", () => {
  const sizes = [10, 10, 10, 10, 10];
  const weight = (size: number) => size;
  assert.equal(budgetedTailCount(sizes, 3, 1000, weight), 3, "the count cap applies");
  assert.equal(budgetedTailCount(sizes, 10, 25, weight), 2, "stops before the row that overspends");
  assert.equal(budgetedTailCount(sizes, 10, 5, weight, 4), 4, "but never below the minimum");
  assert.equal(budgetedTailCount(sizes, 10, 25, weight, 1, 1), 1, "counts back from `end`");
  assert.equal(budgetedTailCount([], 10, 25, weight), 0);
});

test("a long PM thread with large tables mounts a bounded window quickly", async () => {
  const entries = pmThread(200);
  const started = performance.now();
  const view = await mount(createElement(Chat, {
    source: source(entries),
    spec: PLANNING_CHAT,
    widgets: planningWidgets,
    resetKey: "pm",
    scroll: { className: "planning-transcript" },
    composer: null,
  }));
  const elapsed = performance.now() - started;
  try {
    const rows = view.host.querySelectorAll(".planning-agent-message, .planning-user-message").length;
    assert.ok(rows >= MIN_VISIBLE_ENTRIES, `at least the minimum renders (${rows})`);
    assert.ok(rows < 40, `a 400-row thread mounts only its newest rows (${rows})`);
    const shown = entries.slice(-rows).reduce((sum, entry) => sum + entryTextWeight(entry), 0);
    assert.ok(shown <= VISIBLE_TEXT_BUDGET + 50_000, `the rendered text stays near the budget (${shown})`);
    assert.ok(view.host.querySelectorAll("td").length < 2_000, "only a few large tables are in the DOM");
    assert.ok(elapsed < 2_000, `mounting took ${Math.round(elapsed)}ms`);
    assert.match(view.host.textContent ?? "", /Answer 199/, "the newest answer is on screen");

    const button = view.host.querySelector<HTMLButtonElement>(".timeline-older")!;
    const label = button.textContent ?? "";
    const reveal = Number(/Show (\d+) earlier/.exec(label)?.[1]);
    assert.ok(reveal > 0 && reveal < 40, label);
    await act(async () => button.click());
    const after = view.host.querySelectorAll(".planning-agent-message, .planning-user-message").length;
    assert.equal(after, rows + reveal, "Show earlier reveals one budgeted chunk");
  } finally {
    await view.unmount();
  }
});

test("a fetched page of heavy messages is revealed one chunk at a time", async () => {
  function Harness() {
    const [entries, setEntries] = useState(() => pmThread(10, 100, false));
    const [hasOlder, setHasOlder] = useState(true);
    const paged: Source = source(entries, {
      view: { entries, turn: null, hasOlder, loading: false, loadingOlder: false, error: null, version: 0 },
      loadOlder: (onPage) => {
        const page = pmThread(100, 0);
        setEntries((current) => [...page, ...current]);
        setHasOlder(false);
        onPage?.(page.length);
        return Promise.resolve(true);
      },
    });
    return createElement(Chat, { source: paged, spec: PLANNING_CHAT, widgets: planningWidgets, resetKey: "pm", composer: null });
  }
  const view = await mount(createElement(Harness));
  try {
    const rows = () => view.host.querySelectorAll(".planning-agent-message, .planning-user-message").length;
    const before = rows();
    // Nothing is hidden yet, so the earlier button fetches the previous page.
    const button = view.host.querySelector<HTMLButtonElement>(".timeline-older")!;
    assert.match(button.textContent ?? "", /Earlier messages/);
    await act(async () => button.click());
    const after = rows();
    assert.ok(after > before, "part of the page is shown");
    assert.ok(after < before + 60, `the 200-row page is not mounted at once (${before} → ${after})`);
    assert.match(view.host.querySelector(".timeline-older")?.textContent ?? "", /Show \d+ earlier/);
  } finally {
    await view.unmount();
  }
});
