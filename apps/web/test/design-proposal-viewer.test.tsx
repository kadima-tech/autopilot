import assert from "node:assert/strict";
import test from "node:test";
import { JSDOM } from "jsdom";
import type { DesignReviewView, DesignVersionView } from "@autopilot/contracts";

/**
 * These tests render the real design room in a DOM and drive the same clicks
 * and keys a reviewer uses: open a proposal, inspect the full-screen artifact,
 * Tab around the dialog and close it with Escape. The review is a prop fixture,
 * so a silent command would show up as a POST to /api/commands.
 */
const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "http://localhost" });
const globals = globalThis as Record<string, unknown>;
globals.window = dom.window;
globals.document = dom.window.document;
globals.HTMLElement = dom.window.HTMLElement;
globals.Node = dom.window.Node;
globals.Event = dom.window.Event;
globals.KeyboardEvent = dom.window.KeyboardEvent;
globals.IS_REACT_ACT_ENVIRONMENT = true;

const { createElement, act } = await import("react");
const { renderToStaticMarkup } = await import("react-dom/server");
const { createRoot } = await import("react-dom/client");
const { DesignReview } = await import("../src/components/DesignReview");
const {
  DesignProposalViewer,
  designProposalFromVersion,
  proposalFormat,
} = await import("../src/components/DesignProposalViewer");
const { store } = await import("../src/lib/store");

function directionsVersion(): DesignVersionView {
  const options = ["surface", "guided", "ticket", "conversation"].map((id, index) => ({
    id,
    name: `Direction ${index + 1}`,
    summary: `Explore ${id}`,
    html: `<!doctype html><html><body><h1>${id} prototype</h1><button>Continue</button></body></html>`,
    annotations: [{ id: `A${index + 1}`, target: `Direction ${index + 1}`, note: `Annotation for ${id}` }],
  }));
  return {
    id: "directions_1",
    reviewId: "review",
    stage: "directions",
    version: 1,
    artifact: {
      kind: "directions",
      format: "markdown",
      title: "Designs — Checkout",
      body: "# Designs",
      directions: options.map(option => ({
        id: option.id,
        name: option.name,
        summary: option.summary,
        tradeoffs: ["Requires a usability test"],
        bestFor: "Design reviewers",
      })),
      options,
    },
    mode: "html-prototype",
    packId: "discovery-shotgun",
    harness: "claude",
    harnessReason: "Project default",
    generator: "harness-v2",
    prompt: "Draw four designs",
    notes: "",
    status: "draft",
    approvedAt: null,
    approvedBy: null,
    createdAt: "2026-11-09T09:00:00Z",
  };
}

function reviewFixture(): DesignReviewView {
  const directions = directionsVersion();
  return {
    id: "review",
    projectId: "proj_1",
    projectTaskId: "design",
    projectTaskTitle: "Checkout design",
    designForTaskId: "feature",
    designForTaskTitle: "Checkout",
    intent: "new_feature",
    title: "Design: Checkout",
    mode: "html-prototype",
    modeLabel: "Interactive HTML prototype",
    packId: "discovery-shotgun",
    packName: "Elephant–Goldfish + Design Shotgun",
    status: "in_progress",
    stage: "directions",
    awaitingGate: "g2",
    pinnedSpecVersionId: null,
    handoffProjectTaskId: null,
    updatedAt: "2026-11-09T09:00:00Z",
    brief: "Improve checkout",
    stageVersions: { brief: [], critique: [], directions: [directions], spec: [], handoff: [] },
    versions: [directions],
    gates: [],
    nextStage: "directions",
    chosenDirectionId: null,
    chosenDirectionVersionId: null,
    pinnedSpec: null,
    handoffVersionId: null,
    lastError: null,
    createdAt: "2026-11-09T08:00:00Z",
    executions: [],
  };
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

function key(key: string, options: KeyboardEventInit = {}) {
  return new dom.window.KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...options });
}

function installReviewFetch(review: DesignReviewView) {
  const calls: Array<{ url: string; method: string }> = [];
  const realFetch = globalThis.fetch;
  globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
    calls.push({ url: String(input), method: init?.method ?? "GET" });
    if (String(input).includes("/api/design/reviews/")) {
      return { ok: true, json: async () => ({ ok: true, review }) } as Response;
    }
    return { ok: false, status: 500, json: async () => ({ ok: false, error: "unexpected request" }) } as Response;
  }) as typeof fetch;
  return { calls, restore: () => { globalThis.fetch = realFetch; } };
}

test("a proposal opens full screen, traps focus, closes with Escape and leaves the review untouched", async () => {
  const review = reviewFixture();
  const reviewSnapshot = JSON.parse(JSON.stringify(review));
  const storeSnapshot = store.getSnapshot();
  const network = installReviewFetch(review);
  const room = mount(createElement(DesignReview, { reviewId: "review", initialReview: review }));

  try {
    await room.render();
    await act(async () => { await Promise.resolve(); });

    const trigger = room.host.querySelector<HTMLButtonElement>('[aria-label="Open Direction 1 full screen"]');
    assert.ok(trigger, "the proposal exposes an explicit full-screen control");
    trigger.focus();
    await act(async () => { trigger.click(); });

    const dialog = room.host.querySelector<HTMLElement>('[role="dialog"][aria-modal="true"]');
    assert.ok(dialog, "the full-screen dialog is open");
    assert.match(dialog.textContent ?? "", /Direction 1/);
    assert.match(dialog.textContent ?? "", /Interactive HTML prototype/);

    const frame = dialog.querySelector<HTMLIFrameElement>("iframe.design-proposal-frame");
    assert.ok(frame, "the real prototype is rendered in a full-size frame");
    const srcdoc = frame.getAttribute("srcdoc") ?? "";
    assert.match(srcdoc, /<h1>surface prototype<\/h1>/, "the full artifact is used, not a thumbnail");
    assert.match(srcdoc, /<button>Continue<\/button>/);
    assert.match(srcdoc, /Content-Security-Policy/);
    assert.match(srcdoc, /autopilot:design-proposal-escape/, "Escape is relayed from inside the sandboxed prototype");

    const close = dialog.querySelector<HTMLButtonElement>('[aria-label="Close full screen"]');
    assert.ok(close);
    assert.equal(document.activeElement, close, "focus enters the dialog");

    // Tab from the last control wraps to the first, and Shift+Tab from the
    // first wraps back to the last. Focus cannot escape to the ticket behind.
    const frameNode = dialog.querySelector<HTMLIFrameElement>("iframe");
    frameNode?.focus();
    await act(async () => { window.dispatchEvent(key("Tab")); });
    assert.equal(document.activeElement, close, "Tab from the last focusable wraps into the dialog");
    await act(async () => { window.dispatchEvent(key("Tab", { shiftKey: true })); });
    assert.equal(document.activeElement, frameNode, "Shift+Tab from the first focusable wraps to the last");

    await act(async () => { window.dispatchEvent(key("Escape")); });

    assert.equal(room.host.querySelector('[role="dialog"][aria-modal="true"]'), null, "Escape closes the dialog");
    assert.equal(document.activeElement, trigger, "focus returns to the proposal that opened the viewer");
    assert.deepEqual(review, reviewSnapshot, "opening and closing did not mutate the review or its gate state");
    assert.equal(store.getSnapshot(), storeSnapshot, "the design ticket state did not change");
    assert.deepEqual(network.calls.filter(call => call.method === "POST"), [], "opening a proposal never sends an approval or pick command");
    assert.equal(review.awaitingGate, "g2", "the pending gate is unchanged");
  } finally {
    network.restore();
    await room.unmount();
  }
});

test("an annotated spec renders its full body and annotations without any approval control", () => {
  const spec: DesignVersionView = {
    id: "spec_1",
    reviewId: "review",
    stage: "spec",
    version: 2,
    artifact: {
      kind: "spec",
      format: "markdown",
      title: "Annotated spec — Checkout",
      body: "# Checkout spec\n\n- Empty state\n- Loading state\n- Error state",
      annotations: [{ id: "A1", target: "Empty state", note: "Show the saved-card hint." }],
    },
    mode: "annotated-spec",
    packId: null,
    harness: "claude",
    harnessReason: "Project default",
    generator: "builtin-v1",
    prompt: "Spec",
    notes: "",
    status: "draft",
    approvedAt: null,
    approvedBy: null,
    createdAt: "2026-11-09T09:00:00Z",
  };
  const proposal = designProposalFromVersion(spec);
  assert.equal(proposalFormat(proposal), "markdown");

  const html = renderToStaticMarkup(createElement(DesignProposalViewer, { proposal, onClose: () => {} }));
  assert.match(html, /role="dialog"/);
  assert.match(html, /aria-modal="true"/);
  assert.match(html, /Checkout spec/);
  assert.match(html, /Empty state/);
  assert.match(html, /Show the saved-card hint/);
  assert.match(html, /View only/);
  assert.doesNotMatch(html, /Approve|Choose this design|Choose<\/button>/);
});

test("a generated image can be inspected with zoom controls", async () => {
  const spec: DesignVersionView = {
    id: "spec_image",
    reviewId: "review",
    stage: "spec",
    version: 1,
    artifact: {
      kind: "spec",
      format: "image",
      title: "Generated direction — Checkout",
      body: "A rendered checkout direction.",
      image: { prompt: "A calmer checkout", alt: "Checkout direction", url: "/api/attachments/att_design", available: true },
    },
    mode: "generated-image",
    packId: null,
    harness: "claude",
    harnessReason: "Image generation",
    generator: "harness-v2",
    prompt: "Spec",
    notes: "",
    status: "draft",
    approvedAt: null,
    approvedBy: null,
    createdAt: "2026-11-09T09:00:00Z",
  };
  const proposal = designProposalFromVersion(spec);
  const viewer = mount(createElement(DesignProposalViewer, { proposal, onClose: () => {} }));

  try {
    await viewer.render();
    const image = viewer.host.querySelector<HTMLImageElement>(".design-proposal-image-scroll img");
    assert.ok(image);
    assert.equal(image.getAttribute("src"), "/api/attachments/att_design");
    assert.equal(image.getAttribute("alt"), "Checkout direction");
    assert.equal(image.style.width, "100%");

    const zoomIn = viewer.host.querySelector<HTMLButtonElement>('[aria-label="Zoom in"]');
    assert.ok(zoomIn);
    await act(async () => { zoomIn.click(); });
    assert.equal(image.style.width, "150%", "the real image is enlarged for inspection");
    assert.match(viewer.host.textContent ?? "", /150%/);
  } finally {
    await viewer.unmount();
  }
});

test("an unavailable generated image shows a clear fallback instead of a broken image", () => {
  const proposal = {
    id: "missing_image",
    name: "Generated direction — Checkout",
    format: "image" as const,
    image: { prompt: "A calmer checkout", alt: "Checkout direction", url: null, available: false },
  };
  const html = renderToStaticMarkup(createElement(DesignProposalViewer, { proposal, onClose: () => {} }));

  assert.match(html, /No image to inspect/);
  assert.match(html, /no image file was attached/);
  assert.match(html, /Prompt: A calmer checkout/);
  assert.doesNotMatch(html, /<img/);
  assert.doesNotMatch(html, /Zoom in/);
});

test("a proposal with no renderable artifact has a readable fallback", () => {
  const html = renderToStaticMarkup(createElement(DesignProposalViewer, {
    proposal: { id: "empty", name: "Direction without a preview", format: "html" as const },
    onClose: () => {},
  }));

  assert.match(html, /Preview not available/);
  assert.match(html, /did not include a renderable artifact/);
});
