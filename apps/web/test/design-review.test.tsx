import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { DesignModeOffering } from "@autopilot/contracts";
import { DesignModeOfferingGrid } from "../src/components/DesignReviewDialog";
import { TicketDesignReviews } from "../src/components/TicketDesignReviews";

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

test("the ticket entry is the same design review, not a second implementation surface", () => {
  const html = renderToStaticMarkup(
    createElement(TicketDesignReviews, {
      projectId: "proj_1",
      taskId: "ptask_1",
      taskTitle: "Review the checkout empty state",
      objective: "Users need clearer next steps",
    }),
  );

  assert.match(html, /Design reviews/);
  assert.match(html, /Start design review/);
  assert.match(html, /never starts a worker/);
  assert.equal(html.includes("Spawn worker"), false);
});
