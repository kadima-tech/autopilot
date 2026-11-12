import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type {
  DesignModeOffering,
  ProjectTaskDesignSpec,
  ProjectTaskView,
} from "@autopilot/contracts";
import { DesignReview, designOutputStage } from "../src/components/DesignReview";
import { DesignWorkspace, designWorkspaceGroup, designWorkspaceTasks, groupDesignWorkspaceTasks } from "../src/components/DesignWorkspace";
import { NewDesignDialog } from "../src/components/NewDesignDialog";
import { store, type UiState } from "../src/lib/store";
import type { DesignReviewView, DesignVersionView } from "@autopilot/contracts";
import { DesignModeOfferingGrid } from "../src/components/DesignReviewDialog";
import { DesignTicketPanel, FeatureDesignPanel } from "../src/components/DesignTicketPanel";
import { DesignGroundingPanel } from "../src/components/DesignGroundingPanel";
import type { DesignGrounding } from "@autopilot/contracts";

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
  assert.doesNotMatch(html, /<select/);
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
  assert.match(html, /Open in Design/);
  assert.doesNotMatch(html, /role="dialog"/);
  assert.equal(html.includes("Spawn worker"), false);
});


const version = (n: number, stage = "spec"): DesignVersionView => ({
  id: `version_${n}`, reviewId: "review", stage: stage as any, version: n,
  artifact: { kind: stage as any, format: "html", title: "Checkout prototype", body: `<h1>Checkout iteration ${n}</h1>` },
  mode: "html-prototype", packId: "discovery-shotgun", harness: "claude", harnessReason: "Project default",
  generator: "harness-v2", prompt: "Design the selected direction", notes: n === 2 ? "Make the summary clearer" : "",
  status: "draft", approvedAt: null, approvedBy: null, createdAt: "2026-11-09T09:00:00Z",
});
function reviewFixture(): DesignReviewView {
  const versions = [version(1), version(2)];
  return { id: "review", projectId: "proj_1", projectTaskId: "design", projectTaskTitle: "Checkout design",
    designForTaskId: "feature", designForTaskTitle: "Checkout", intent: "new_feature", title: "Design: Checkout",
    mode: "html-prototype", modeLabel: "Interactive HTML prototype", packId: "discovery-shotgun", packName: "Elephant–Goldfish + Design Shotgun",
    status: "in_progress", stage: "spec", awaitingGate: "g3", pinnedSpecVersionId: null, handoffProjectTaskId: null,
    updatedAt: "2026-11-09T09:00:00Z", brief: "Improve checkout", stageVersions: { brief: [], critique: [], directions: [], spec: versions, handoff: [] },
    versions, gates: [], nextStage: "spec", chosenDirectionId: "workflow", chosenDirectionVersionId: "directions_1", pinnedSpec: null,
    handoffVersionId: null, lastError: null, createdAt: "2026-11-09T08:00:00Z", executions: [],
  };
}

function directionsVersion() {
  const directions = ["surface", "guided", "ticket", "conversation"].map((id, index) => ({
    id, name: `Direction ${index + 1}`,
    summary: `Explore ${id}`, tradeoffs: ["Requires a usability test"],
    bestFor: "Design reviewers",
  }));
  return {
    id: "directions_1", reviewId: "review", stage: "directions" as const, version: 1,
    artifact: {
      kind: "directions" as const, format: "markdown" as const, title: "Designs — Checkout", body: "# Designs",
      directions,
      options: directions.map((direction) => ({
        id: direction.id, name: direction.name, summary: direction.summary,
        html: `<!doctype html><h1>${direction.name}</h1>`,
      })),
    },
    mode: "html-prototype" as const, packId: "discovery-shotgun", harness: "claude", harnessReason: "Project default",
    generator: "harness-v2", prompt: "Draw four designs", notes: "",
    status: "draft" as const, approvedAt: null, approvedBy: null, createdAt: "2026-11-09T09:00:00Z",
  };
}

test("Design shows the editor conversation beside a persistent four-design canvas", () => {
  const before = store.getSnapshot();
  try {
    store.set({ designTab: "conversation" });
    const conversation = renderToStaticMarkup(createElement(DesignReview, { reviewId: "review", initialReview: reviewFixture() }));
    assert.match(conversation, /Design conversation/);
    assert.match(conversation, /Make the summary clearer/);
    assert.match(conversation, /aria-label="Message the design agent"/);
    assert.match(conversation, /aria-label="Design harness for next run"/);
    assert.match(conversation, /aria-label="Design model for next run"/);
    assert.match(conversation, /Approve &amp; hand off/);
    assert.match(conversation, /Conversation/);
    assert.match(conversation, /History/);
    assert.match(conversation, /Design canvas/);
    assert.doesNotMatch(conversation, /role="dialog"/);

    const review = reviewFixture();
    const directions = directionsVersion();
    review.stageVersions.directions = [directions];
    review.stageVersions.spec = [];
    review.versions = [directions];
    review.awaitingGate = "g2";
    review.nextStage = "directions";
    review.chosenDirectionId = null;
    review.chosenDirectionVersionId = null;
    const designs = renderToStaticMarkup(createElement(DesignReview, { reviewId: "review", initialReview: review }));
    assert.match(designs, /Design canvas/);
    assert.match(designs, /Four materially different directions/);
    assert.equal((designs.match(/sandbox="allow-scripts"/g) ?? []).length, 4);
    assert.equal((designs.match(/>Choose<\/button>/g) ?? []).length, 4);
    assert.match(designs, /Open gallery/);
    assert.match(designs, /connect-src/);
  } finally {
    store.set(before);
  }
});

test("a failed run's long error is collapsed in the banner and not repeated in the conversation", () => {
  const before = store.getSnapshot();
  try {
    store.set({ designTab: "conversation" });
    const details = Array.from({ length: 30 }, (_, index) => `- options[${index}].annotations should be a list, not an object`).join("\n");
    const lastError = `Design review stopped before producing output: The design agent's output didn't match the expected format: 30 problems, e.g. options[0].annotations should be a list, not an object.\n\n${details}`;
    const review = reviewFixture();
    review.status = "blocked";
    review.awaitingGate = null;
    review.lastError = lastError;
    review.conversation = [{
      id: "error-turn_1", role: "system", kind: "error",
      body: `The Directions run failed. ${lastError}`,
      stage: "directions", versionId: null, createdAt: "2026-11-09T09:30:00Z",
    }];
    const html = renderToStaticMarkup(createElement(DesignReview, { reviewId: "review", initialReview: review }));
    assert.equal((html.match(/30 problems/g) ?? []).length, 1, "the summary is shown once, in the banner");
    assert.match(html, /role="alert"[^>]*><span class="error-text-block grow"><span class="error-text-headline">Design review stopped before producing output: The design agent&#x27;s output didn&#x27;t match/);
    assert.match(html, /aria-expanded="false"[^>]*>Show details<\/button>/);
    assert.doesNotMatch(html, /options\[29\]/, "the per-problem lines stay collapsed");
    assert.match(html, />Try again with this model<\/button>/);
    assert.match(html, /design-system-note-error[^>]*><span class="error-text-block"><span class="error-text-headline">The Directions run failed\.<\/span><\/span>/);
  } finally {
    store.set(before);
  }
});

test("a legacy HTML spec row is summarized instead of dumping markup into the conversation", () => {
  const before = store.getSnapshot();
  try {
    store.set({ designTab: "conversation" });
    const review = reviewFixture();
    review.stageVersions.spec = [];
    review.versions = [];
    review.awaitingGate = null;
    review.conversation = [{
      id: "stage_spec", role: "agent", kind: "stage",
      body: "Interactive prototype — Checkout. <!doctype html><html><head><style>.app{display:grid}</style></head><body>Checkout</body></html>",
      stage: "spec", versionId: "version_1", createdAt: "2026-11-09T09:00:00Z",
    }];
    const html = renderToStaticMarkup(createElement(DesignReview, { reviewId: "review", initialReview: review }));
    assert.doesNotMatch(html, /<!doctype html>/);
    assert.match(html, /Spec tab of the canvas/);
  } finally {
    store.set(before);
  }
});

test("design tickets are grouped by what the reviewer needs to do next", () => {
  const design = (overrides: Record<string, unknown> = {}) => ({
    reviewId: "dreview_1", intent: "iteration", mode: "html-prototype", packId: null,
    stage: "directions", awaitingGate: null, status: "in_progress",
    pinnedSpecVersionId: null, featureTaskId: null, featureTaskTitle: null, ...overrides,
  }) as ProjectTaskView["design"];
  const tickets = [
    task({ id: "gate", kind: "design", status: "in_progress", design: design({ awaitingGate: "g2" }) }),
    task({ id: "build", kind: "design", status: "in_progress", design: design() }),
    task({ id: "review", kind: "design", status: "in_review", design: design({ stage: "spec" }) }),
    task({ id: "done", kind: "design", status: "done", design: design({ stage: "handoff", status: "handed_off" }) }),
  ];
  assert.deepEqual(tickets.map(ticket => designWorkspaceGroup(ticket)), ["needs_you", "designing", "in_review", "recent"]);
  assert.deepEqual(
    groupDesignWorkspaceTasks(tickets).map(group => [group.key, group.tasks.map(ticket => ticket.id)]),
    [["needs_you", ["gate"]], ["designing", ["build"]], ["in_review", ["review"]], ["recent", ["done"]]],
  );
});

test("the initial output stays on the last produced artifact while the next stage is pending", () => {
  const review = reviewFixture(); review.awaitingGate = null; review.versions = [version(1, "critique")]; review.nextStage = "directions";
  assert.equal(designOutputStage(review), "critique");
  review.awaitingGate = "g2";
  assert.equal(designOutputStage(review), "directions");
});

function designState(): UiState {
  return { ...store.getSnapshot(), view: "design", projectTasksLoaded: true,
    projects: [{ id: "proj_1", name: "Checkout", organization: "Local", active: true } as any, { id: "proj_2", name: "Billing", organization: "Local" } as any],
    projectId: "proj_1", projectFilters: { organizations: [], activeOnly: false, query: "" },
    projectTasks: [task(), task({ id: "design", kind: "design", status: "in_review", designForTaskId: "feature", designForTaskTitle: "Checkout" }), task({ id: "other", kind: "design", projectId: "proj_2" })],
  };
}

test("Design filters by ticket kind and project, preserving completed designs for history", () => {
  const state = designState();
  assert.deepEqual(designWorkspaceTasks(state).map(t => t.id), ["design"]);
  assert.deepEqual(designWorkspaceTasks({ ...state, projectId: "all" }).map(t => t.id).sort(), ["design", "other"]);
  assert.equal(designWorkspaceTasks(state, "missing").length, 0);
  state.projectTasks[1].status = "done";
  assert.equal(designWorkspaceTasks(state).length, 1);
  const html = renderToStaticMarkup(createElement(DesignWorkspace, { state }));
  assert.match(html, /Workspace/); assert.match(html, /New design/); assert.match(html, /Design ticket status/); assert.match(html, /Harnesses/); assert.doesNotMatch(html, /Spawn worker/);
});

test("new design captures the idea without tracker, harness or methodology setup", () => {
  const html = renderToStaticMarkup(createElement(NewDesignDialog, { state: designState() }));
  assert.match(html, /What would you like to design/);
  assert.match(html, /Create design/);
  assert.doesNotMatch(html, /Assignee|Tracker user|Output mode|Current route|Stage harness|Risk/);
});

test("opening a design ticket routes directly to Design", () => {
  const before = store.getSnapshot();
  const refresh = store.refreshProjectTasks, load = store.loadProjectTask;
  store.refreshProjectTasks = async () => {}; store.loadProjectTask = async () => null;
  try {
    store.set(designState()); store.openProjectTask("design");
    assert.equal(store.state.view, "design"); assert.equal(store.state.designTaskId, "design");
    assert.equal(store.state.projectTaskDetailId, null);
  } finally { store.refreshProjectTasks = refresh; store.loadProjectTask = load; store.set(before); }
});


const groundingFixture: DesignGrounding = {
  status: "captured",
  provenance: {
    repository: { id: "repo_1", name: "checkout", remoteUrl: "https://example.test/checkout.git", defaultBranch: "main" },
    ref: "refs/remotes/origin/main",
    commit: "0123456789abcdef0123456789abcdef01234567",
    shortCommit: "0123456",
    capturedAt: "2026-11-09T09:00:00Z",
    runtimeUrl: "http://127.0.0.1:5180",
    runtimeCommit: "0123456789abcdef0123456789abcdef01234567",
    commitMatchesRuntime: true,
  },
  requestedScreens: [{ name: "Project board", route: "/board" }],
  screens: [{
    id: "screen-board", name: "Project board", route: "/board",
    url: "/api/attachments/att_board", attachmentId: "att_board",
    alt: "Project board from checkout @ 0123456", captured: true, missingReason: null,
  }],
  components: [{ name: "ProjectTaskBoard", path: "apps/web/src/components/ProjectTaskBoard.tsx" }],
  tokens: [{ name: "--accent", value: "#6b96f5", source: "apps/web/src/styles.css" }],
  conventions: [{ name: "Primary actions use .btn", evidence: "ProjectTaskBoard.tsx: Uses .btn." }],
  missing: [],
  provisional: false,
  notes: [],
};

test("the current-state section shows linked screenshots, provenance and reuse/change/add with new-pattern justification", () => {
  const html = renderToStaticMarkup(createElement(DesignGroundingPanel, {
    grounding: groundingFixture,
    currentState: {
      provenance: groundingFixture.provenance,
      screenshots: groundingFixture.screens,
      reuse: ["ProjectTaskBoard"],
      change: ["/board"],
      add: ["Review rail"],
      newPatterns: [{ name: "Review rail", whyExistingInsufficient: "No existing component shows a review rail beside the board." }],
      missing: [],
      provisional: false,
      summary: "Current state from checkout at 0123456.",
    },
  }));
  assert.match(html, /Current state/);
  assert.match(html, /0123456/);
  assert.match(html, /api\/attachments\/att_board/);
  assert.match(html, /Project board/);
  assert.match(html, /ProjectTaskBoard/);
  assert.match(html, /--accent/);
  assert.match(html, /Primary actions use .btn/);
  assert.match(html, /Review rail/);
  assert.match(html, /No existing component shows a review rail/);
  assert.match(html, /matches running build/);
});

test("a design with a missing grounding pack is visibly provisional in the studio", () => {
  const review = reviewFixture();
  review.grounding = {
    ...groundingFixture,
    status: "unavailable",
    provenance: null,
    screens: [],
    components: [],
    tokens: [],
    conventions: [],
    missing: [{ kind: "commit", detail: "This project has no repository." }],
    provisional: true,
  };
  const html = renderToStaticMarkup(createElement(DesignReview, { reviewId: "review", initialReview: review }));
  assert.match(html, /Current state/);
  assert.match(html, /Provisional/);
  assert.match(html, /no current-product grounding|not captured|missing/i);
});

test("new design lets the author name the screens the pass is grounded in", () => {
  const html = renderToStaticMarkup(createElement(NewDesignDialog, { state: designState() }));
  assert.match(html, /Entry route/);
  assert.match(html, /Screens in scope/);
});
