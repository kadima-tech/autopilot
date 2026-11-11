import assert from "node:assert/strict";
import test from "node:test";
import { JSDOM } from "jsdom";
import { emptyHarnessModelCatalog } from "@autopilot/contracts";

const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "http://localhost" });
const globals = globalThis as Record<string, unknown>;
globals.window = dom.window;
globals.document = dom.window.document;
globals.HTMLElement = dom.window.HTMLElement;
globals.HTMLTextAreaElement = dom.window.HTMLTextAreaElement;
globals.Node = dom.window.Node;
globals.Event = dom.window.Event;
globals.File = dom.window.File;
globals.FileReader = dom.window.FileReader;
globals.IS_REACT_ACT_ENVIRONMENT = true;

const { createElement, act, useState } = await import("react");
const { createRoot } = await import("react-dom/client");
const { ChatComposer } = await import("../src/chat/ChatComposer");
const { composerKeyAction, composerKeyHint } = await import("../src/chat/keymap");
const { DESIGN_COMPOSER, PLANNING_COMPOSER, WORKSTREAM_COMPOSER } = await import("../src/chat/spec");
type Props = Parameters<typeof ChatComposer>[0];
type SendCall = { text: string; options: Parameters<Props["onSend"]>[1] };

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

function typeInto(element: HTMLTextAreaElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(dom.window.HTMLTextAreaElement.prototype, "value")?.set;
  setter!.call(element, value);
  element.dispatchEvent(new dom.window.Event("input", { bubbles: true }));
}

function press(element: HTMLElement, init: KeyboardEventInit) {
  const event = new dom.window.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true, ...init });
  element.dispatchEvent(event);
  return event;
}

function buttons(host: HTMLElement) {
  return [...host.querySelectorAll<HTMLButtonElement>("button")].map((node) => node.textContent?.trim());
}

function button(host: HTMLElement, text: string) {
  const match = [...host.querySelectorAll<HTMLButtonElement>("button")].find((node) => node.textContent?.trim() === text);
  assert.ok(match, `button "${text}" rendered`);
  return match;
}

async function setup(props: Partial<Props> = {}) {
  const sends: SendCall[] = [];
  const view = mount(
    createElement(ChatComposer, {
      spec: WORKSTREAM_COMPOSER,
      state: { phase: "idle" },
      ariaLabel: "Message the agent",
      onSend: async (text, options) => {
        sends.push({ text, options });
        return { ok: true };
      },
      ...props,
    }),
  );
  await view.render();
  const textarea = view.host.querySelector<HTMLTextAreaElement>("textarea")!;
  return { view, textarea, sends };
}

test("the keymap: Enter sends, Shift+Enter is a newline, Cmd/Ctrl+Enter sends now, IME never sends", () => {
  assert.equal(composerKeyAction({ key: "Enter" }), "send");
  assert.equal(composerKeyAction({ key: "Enter", shiftKey: true }), "newline");
  assert.equal(composerKeyAction({ key: "Enter", metaKey: true }), "send-now");
  assert.equal(composerKeyAction({ key: "Enter", ctrlKey: true }), "send-now");
  assert.equal(composerKeyAction({ key: "Enter", isComposing: true }), "ignore");
  assert.equal(composerKeyAction({ key: "Enter", keyCode: 229 }), "ignore");
  assert.equal(composerKeyAction({ key: "Enter", metaKey: true, isComposing: true }), "ignore");
  assert.equal(composerKeyAction({ key: "a" }), "ignore");
});

test("the key hint names the same keys on every surface", () => {
  assert.match(composerKeyHint({ interrupt: false, queue: false }), /^↵ send · ⇧↵ new line$/);
  assert.match(composerKeyHint({ interrupt: true, queue: true }), /^↵ queue · ⇧↵ new line · (⌘↵|Ctrl\+↵) send now$/);
});

test("Enter sends the trimmed draft and clears it only after the parent confirms", async () => {
  let finish!: () => void;
  const sends: string[] = [];
  const { view, textarea } = await setup({
    onSend: (text) =>
      new Promise((resolve) => {
        sends.push(text);
        finish = () => resolve({ ok: true });
      }),
  });
  try {
    await act(async () => typeInto(textarea, "  Ship it  "));
    const shift = await act(async () => press(textarea, { shiftKey: true }));
    assert.equal(shift.defaultPrevented, false, "Shift+Enter leaves the newline to the textarea");
    const ime = await act(async () => press(textarea, { isComposing: true }));
    assert.equal(ime.defaultPrevented, false, "an IME commit is left alone");
    assert.deepEqual(sends, []);

    const enter = await act(async () => press(textarea, {}));
    assert.equal(enter.defaultPrevented, true);
    await act(async () => press(textarea, {}));
    assert.deepEqual(sends, ["Ship it"], "a second Enter while sending does not send twice");
    assert.equal(textarea.value, "  Ship it  ", "no optimistic clear");
    assert.equal(button(view.host, "Sending…").disabled, true);

    await act(async () => finish());
    assert.equal(textarea.value, "");
  } finally {
    await view.unmount();
  }
});

test("a refused send keeps the draft and shows the error inline", async () => {
  const { view, textarea } = await setup({ onSend: async () => ({ ok: false, error: "Runtime offline" }) });
  try {
    await act(async () => typeInto(textarea, "Hello"));
    await act(async () => press(textarea, {}));
    assert.equal(textarea.value, "Hello");
    assert.equal(view.host.querySelector('[role="alert"]')?.textContent, "Runtime offline");
  } finally {
    await view.unmount();
  }
});

test("a running workstream queues on Enter and interrupts on Cmd+Enter or Send now", async () => {
  const { view, textarea, sends } = await setup({
    state: { phase: "running" },
    onSend: async (text, options) => {
      sends.push({ text, options });
      return { ok: true, note: options.interrupt ? "Interrupting" : "Queued" };
    },
  });
  try {
    assert.deepEqual(buttons(view.host).slice(-2), ["Send now", "Queue"]);
    assert.match(view.host.textContent ?? "", /↵ queue · ⇧↵ new line · (⌘↵|Ctrl\+↵) send now/);

    await act(async () => typeInto(textarea, "later"));
    await act(async () => press(textarea, {}));
    await act(async () => typeInto(textarea, "now"));
    await act(async () => press(textarea, { metaKey: true }));
    await act(async () => typeInto(textarea, "button"));
    await act(async () => button(view.host, "Send now").click());

    assert.deepEqual(
      sends.map((call) => [call.text, call.options.interrupt]),
      [["later", false], ["now", true], ["button", true]],
    );
    assert.match(view.host.textContent ?? "", /Interrupting/);
  } finally {
    await view.unmount();
  }
});

test("Cmd+Enter just sends where the spec has no interrupt", async () => {
  const { view, textarea, sends } = await setup({ spec: DESIGN_COMPOSER });
  try {
    await act(async () => typeInto(textarea, "Tighter spacing"));
    await act(async () => press(textarea, { ctrlKey: true }));
    assert.deepEqual(sends.map((call) => [call.text, call.options.interrupt]), [["Tighter spacing", false]]);
    assert.equal(buttons(view.host).includes("Send now"), false);
  } finally {
    await view.unmount();
  }
});

test("without queueing, a running turn shows Stop and holds the draft", async () => {
  const stops: number[] = [];
  const { view, textarea, sends } = await setup({
    spec: PLANNING_COMPOSER,
    state: { phase: "running" },
    onStop: async () => {
      stops.push(1);
    },
  });
  try {
    assert.equal(textarea.disabled, false, "the next reply can be drafted while the turn runs");
    await act(async () => typeInto(textarea, "next"));
    await act(async () => press(textarea, {}));
    await act(async () => press(textarea, { metaKey: true }));
    assert.deepEqual(sends, []);
    assert.equal(textarea.value, "next");
    assert.equal(buttons(view.host).includes("Send"), false);
    await act(async () => button(view.host, "Stop").click());
    assert.deepEqual(stops, [1]);
  } finally {
    await view.unmount();
  }
});

test("a running turn without stop or queue keeps a disabled Send", async () => {
  const { view, textarea } = await setup({ spec: DESIGN_COMPOSER, state: { phase: "running", status: "Working · Brief" } });
  try {
    await act(async () => typeInto(textarea, "next"));
    assert.equal(button(view.host, "Send").disabled, true);
    assert.equal(buttons(view.host).includes("Stop"), false);
    assert.match(view.host.textContent ?? "", /Working · Brief/);
  } finally {
    await view.unmount();
  }
});

test("a locked composer cannot be typed into and uses the locked placeholder", async () => {
  const { view, textarea } = await setup({ spec: DESIGN_COMPOSER, state: { phase: "locked" } });
  try {
    assert.equal(textarea.disabled, true);
    assert.equal(textarea.placeholder, DESIGN_COMPOSER.placeholder.locked);
  } finally {
    await view.unmount();
  }
});

test("a blocked send explains itself instead of sending", async () => {
  const { view, textarea, sends } = await setup({ state: { phase: "idle", blocked: "Pick a supported model." } });
  try {
    await act(async () => typeInto(textarea, "go"));
    assert.equal(button(view.host, "Send").disabled, true);
    await act(async () => press(textarea, {}));
    assert.deepEqual(sends, []);
    assert.equal(view.host.querySelector('[role="alert"]')?.textContent, "Pick a supported model.");
  } finally {
    await view.unmount();
  }
});

test("attachments are offered only where the spec allows them and are sent with the message", async () => {
  const planning = await setup({ spec: PLANNING_COMPOSER });
  assert.equal(buttons(planning.view.host).some((text) => text?.includes("Attach image")), false);
  await planning.view.unmount();

  const { view, textarea, sends } = await setup();
  try {
    const input = view.host.querySelector<HTMLInputElement>('input[type="file"]')!;
    const file = new dom.window.File([new Uint8Array([137, 80, 78, 71])], "shot.png", { type: "image/png" });
    Object.defineProperty(input, "files", { value: [file], configurable: true });
    await act(async () => {
      input.dispatchEvent(new dom.window.Event("change", { bubbles: true }));
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    assert.ok(view.host.querySelector(".attachment-chip"), "the image is staged");

    await act(async () => press(textarea, {}));
    assert.equal(sends.length, 1, "an image alone is sendable");
    assert.deepEqual(
      sends[0]!.options.attachments.map((item) => [item.name, item.mimeType]),
      [["shot.png", "image/png"]],
    );
    assert.equal(view.host.querySelector(".attachment-chip"), null, "staged images clear after the send");
  } finally {
    await view.unmount();
  }
});

test("the harness choice renders where the spec allows it and rides along with the send", async () => {
  function Harnessed({ onSend }: { onSend: Props["onSend"] }) {
    const [adapter, setAdapter] = useState("");
    const [model, setModel] = useState("");
    return createElement(ChatComposer, {
      spec: PLANNING_COMPOSER,
      state: { phase: "idle" },
      ariaLabel: "Message project manager",
      onSend,
      harness: {
        harnesses: [
          { adapter: "claude", name: "Claude Code" },
          { adapter: "codex", name: "Codex" },
        ],
        adapter,
        onAdapterChange: (next) => {
          setAdapter(next);
          setModel("default");
        },
        modelAdapter: adapter || "claude",
        catalog: emptyHarnessModelCatalog("No live list."),
        model,
        onModelChange: setModel,
        harnessLabel: "PM harness",
        modelLabel: "Model",
        allowNotSet: true,
      },
    });
  }
  const sends: SendCall[] = [];
  const view = mount(
    createElement(Harnessed, {
      onSend: async (text, options) => {
        sends.push({ text, options });
        return { ok: true };
      },
    }),
  );
  await view.render();
  try {
    const select = view.host.querySelector<HTMLSelectElement>('select[aria-label="PM harness"]')!;
    assert.deepEqual([...select.options].map((option) => option.textContent), ["Project default", "Claude Code", "Codex"]);
    await act(async () => {
      select.value = "codex";
      select.dispatchEvent(new dom.window.Event("change", { bubbles: true }));
    });
    const textarea = view.host.querySelector<HTMLTextAreaElement>("textarea")!;
    await act(async () => typeInto(textarea, "Try codex"));
    await act(async () => press(textarea, {}));
    assert.equal(sends[0]?.options.adapter, "codex");
    assert.equal(sends[0]?.options.model, "default");
  } finally {
    await view.unmount();
  }

  const workstream = await setup({ spec: WORKSTREAM_COMPOSER });
  assert.equal(workstream.view.host.querySelector("select"), null, "no picker where the spec has none");
  await workstream.view.unmount();
});
