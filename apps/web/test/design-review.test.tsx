import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type {
  DesignModeOffering,
  ProjectTaskDesignSpec,
  ProjectTaskView,
} from "@autopilot/contracts";
import { DesignModeOfferingGrid } from "../src/components/DesignReviewDialog";
import { DesignTicketPanel, FeatureDesignPanel } from "../src/components/DesignTicketPanel";

function mode(overrides: Partial<DesignModeOffering> = {}): DesignModeOffering {
  return {
    id: "annotated-spec",
    label: "Annotated low-fi spec",
    description: "A Markdown specification with annotations.",
    available: true,
    reason: "1 qualified harness: Claude Code.",
    qualifiedHarnesses: [
      {
        adapter: "claude",
        name: "Claude Code",
        status: "ready",
        allowed: true,
        modes: ["annotated-spec", "html-prototype"],
        needs: ["text", "files", "html"],
        reason: "Ready; can produce Annotated low-fi spec / Interactive HTML prototype.",
      },
    ],
    ...overrides,
  };
}

function task(overrides: Partial<ProjectTaskView> = {}): ProjectTaskView {
  return {
    id: "ptask_feature",
    projectId: "proj_1",
    title: "Checkout review surface",
    objective: "Review the checkout empty state.",
    status: "backlog",
    sortOrder: 0,
    kind: "feature",
    needsDesign: false,
    designForTaskId: null,
    designForTaskTitle: null,
    designTicket: null,
    design: null,
    designSpec: null,
    externalSource: null,
    externalId: null,
    externalIdentifier: null,
    externalNumber: null,
    externalUrl: null,
    externalState: null,
    assignee: null,
    sync: null,
    delivery: { source: "platform", label: "Platform", provider: null, active: false, reason: null },
    createdAt: "2026-01-01T00:00:00.000Z",
    updatedAt: "2026-01-01T00:00:00.000Z",
    workstreams: [],
    stats: { filesChanged: 0, additions: 0, deletions: 0, commits: 0, testsPassed: 0, testsFailed: 0 },
    progress: { total: 0, done: 0, running: 0, needsAction: 0 },
    ...overrides,
  };
}

const spec: ProjectTaskDesignSpec = {
  reviewId: "dreview_1",
  versionId: "dver_spec",
  version: 1,
  title: "Annotated spec — Checkout review surface",
  mode: "annotated-spec",
  body: "# Pinned spec\n\nThe approved spec.",
  directionId: "direction-surface",
  attachedAt: "2026-01-02T00:00:00.000Z",
};

test("unsupported output modes are rendered unavailable with a readable reason", () => {
  const image = mode({
    id: "generated-image",
    label: "Generated image",
    description: "A rendered visual direction.",
    available: false,
    reason: "No configured harness can generate images. The detected harnesses emit text and files only.",
    qualifiedHarnesses: [],
  });
  const html = renderToStaticMarkup(
    createElement(DesignModeOfferingGrid, {
      modes: [mode(), image],
      selected: "annotated-spec",
      onSelect: () => {},
    }),
  );

  assert.match(html, /Annotated low-fi spec/);
  assert.match(html, /Claude Code/);
  assert.match(html, /Generated image/);
  assert.match(html, /No configured harness can generate images/);
  assert.match(html, /unavailable/);
  assert.match(html, /disabled=""/);
});

test("a feature ticket carries a default-off Needs design flag without a worker action", () => {
  const html = renderToStaticMarkup(createElement(FeatureDesignPanel, { task: task() }));
  assert.match(html, /Needs design/);
  assert.match(html, /New feature/);
  assert.match(html, /Annotated low-fi spec/);
  assert.match(html, /Create design ticket/);
  assert.equal(html.includes("Spawn worker"), false);
});

test("a linked feature shows the one design ticket and the pinned spec attached at G3", () => {
  const html = renderToStaticMarkup(
    createElement(FeatureDesignPanel, {
      task: task({
        needsDesign: true,
        designTicket: {
          id: "ptask_design",
          title: "Design: Checkout review surface",
          status: "in_review",
          stage: "spec",
          awaitingGate: "g3",
        },
        designSpec: spec,
      }),
    }),
  );
  assert.match(html, /Design: Checkout review surface/);
  assert.match(html, /G3 pending/);
  assert.match(html, /Pinned design spec/);
  assert.match(html, /v1/);
  assert.match(html, /approved spec/i);
});

test("a design ticket shows its current stage, pending gate and no worker spawn", () => {
  const html = renderToStaticMarkup(
    createElement(DesignTicketPanel, {
      task: task({
        id: "ptask_design",
        kind: "design",
        title: "Design: Checkout review surface",
        status: "in_review",
        designForTaskId: "ptask_feature",
        designForTaskTitle: "Checkout review surface",
        design: {
          reviewId: "dreview_1",
          intent: "iteration",
          mode: "html-prototype",
          packId: null,
          stage: "directions",
          awaitingGate: "g2",
          status: "in_progress",
          pinnedSpecVersionId: null,
          featureTaskId: "ptask_feature",
          featureTaskTitle: "Checkout review surface",
        },
      }),
    }),
  );
  assert.match(html, /Design run/);
  assert.match(html, /Directions/);
  assert.match(html, /G2 pending/);
  assert.match(html, /Iteration/);
  assert.match(html, /Open design review/);
  assert.match(html, /No worker is started/);
  assert.equal(html.includes("Spawn worker"), false);
});
