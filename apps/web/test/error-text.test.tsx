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

const { createElement, act } = await import("react");
const { createRoot } = await import("react-dom/client");
const { renderToStaticMarkup } = await import("react-dom/server");
const { ErrorText, splitError } = await import("../src/components/ErrorText");
const { DesignGate, withoutBannerError } = await import("../src/chat/widgets/DesignGate");

const zodDump = `Design review stopped before producing output: [\n${Array.from({ length: 40 }, (_, index) =>
  `  {"expected":"array","code":"invalid_type","path":["options",${index},"annotations"],"message":"Invalid input: expected array, received object"}`).join(",\n")}\n]`;

test("an error splits into its first line and the rest", () => {
  assert.deepEqual(splitError("Short failure."), { headline: "Short failure.", details: "" });
  assert.deepEqual(splitError("Summary line.\n\n- a is missing\n- b is missing"), {
    headline: "Summary line.",
    details: "- a is missing\n- b is missing",
  });
});

test("an over-long first line is clipped and kept whole in the details", () => {
  const long = `Failure: ${"x".repeat(1000)}`;
  const { headline, details } = splitError(long);
  assert.ok(headline.length <= 281);
  assert.ok(headline.endsWith("…"));
  assert.equal(details, long);
});

test("a stored raw zod dump renders as one line with collapsed details", () => {
  const html = renderToStaticMarkup(createElement(ErrorText, { text: zodDump }));
  assert.match(html, /<span class="error-text-headline">Design review stopped before producing output:<\/span>/);
  assert.match(html, /Show details/);
  assert.doesNotMatch(html, /invalid_type/);
});

test("Show details expands the full text in a bounded well and hides it again", async () => {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(createElement(ErrorText, { text: "Summary.\n\n- options[0].annotations should be a list" })));
  assert.equal(host.querySelector("pre"), null);
  const toggle = host.querySelector<HTMLButtonElement>(".error-text-toggle")!;
  await act(async () => toggle.click());
  assert.equal(toggle.getAttribute("aria-expanded"), "true");
  assert.equal(host.querySelector("pre.error-text-details")?.textContent, "- options[0].annotations should be a list");
  assert.equal(toggle.textContent, "Hide details");
  await act(async () => toggle.click());
  assert.equal(host.querySelector("pre"), null);
  await act(async () => root.unmount());
  host.remove();
});

test("a transcript error note collapses long errors; gate notes stay plain", () => {
  const error = renderToStaticMarkup(createElement(DesignGate, { data: { kind: "error", body: `The Directions run failed. ${zodDump}` } }));
  assert.match(error, /role="alert"/);
  assert.match(error, /Show details/);
  assert.doesNotMatch(error, /invalid_type/);
  const gate = renderToStaticMarkup(createElement(DesignGate, { data: { kind: "gate", body: "G1 approved." } }));
  assert.equal(gate, '<div class="design-system-note design-system-note-gate" role="status"><span>G1 approved.</span></div>');
});

test("the error shown in the banner is dropped from the matching transcript note", () => {
  const entry = (key: string, body: string): ChatEntry => ({
    key, seq: null, turnId: null, createdAt: "2026-11-11T10:00:00.000Z", role: "system", kind: "widget",
    widget: { type: "error", data: { kind: "error", body, stage: "directions", versionId: null } },
  });
  const entries = [entry("old", "The Brief run failed. Runtime went away."), entry("new", "The Directions run failed. Bad output.\n\n- a")];
  const next = withoutBannerError(entries, "Bad output.\n\n- a");
  assert.equal((next[0]!.widget!.data as { body: string }).body, "The Brief run failed. Runtime went away.");
  assert.equal((next[1]!.widget!.data as { body: string }).body, "The Directions run failed.");
  assert.equal(withoutBannerError(entries, null), entries);
  assert.equal(withoutBannerError(entries, "Something else"), entries);
});
