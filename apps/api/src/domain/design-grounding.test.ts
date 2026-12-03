import assert from "node:assert/strict";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { playbookPrompt, projectPlaybook } from "./project-playbook";
import test from "node:test";
import { splitCommandLine, DesignArtifactSchema, type DesignArtifact, type DesignGrounding } from "@autopilot/contracts";
import type { Db } from "../db";
import { CommandService } from "./commands";
import {
  attachGroundingToArtifact,
  discoverComponentFiles,
  discoverTokenSource,
  createDesignGroundingCollector,
  deliverDesignGrounding,
  ensureDesignGrounding,
  playbookScreenCapture,
  requestedGroundingScreens,
  type CaptureRuntimes,
  type DesignGroundingRepoReader,
  type DesignGroundingScreenCapture,
} from "./design-grounding";
import { EventStore } from "./store";
import { CheckoutLeases } from "./checkout-provisioning";
import { execFileSync } from "node:child_process";
import { openMemoryDb, seedAccounts } from "../db/testing";

const COMMIT = "0123456789abcdef0123456789abcdef01234567";
const PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

process.env.AUTOPILOT_GROUNDING_APP_SOURCE = "product/src/App.tsx";
process.env.AUTOPILOT_GROUNDING_COMPONENT_DIR = "product/src/components";
process.env.AUTOPILOT_GROUNDING_TOKEN_SOURCE = "product/src/styles.css";

const FILES: Record<string, string> = {
  "product/src/App.tsx": `import { DesignWorkspace } from "./components/DesignWorkspace";
import { ProjectTaskDetail } from "./components/ProjectTaskDetail";`,
  "product/src/components/DesignReview.tsx": `export function DesignReview() {
  return <div className="task-page-panel"><button className="btn primary">Send</button><span className="status-dot" /><span className="hint">hi</span></div>;
}`,
  "product/src/components/ProjectTaskBoard.tsx": `export function ProjectTaskBoard() { return <div className="banner" role="alert" />; }`,
  "product/src/styles.css": `:root {
  --bg: #0c0d0f;
  --accent: #6b96f5;
  --radius: 6px;
}`,
};

function fakeRepos(overrides: Partial<DesignGroundingRepoReader> = {}): DesignGroundingRepoReader {
  return {
    revParse: async () => COMMIT,
    hasRef: async () => true,
    listTree: async () => Object.keys(FILES),
    readFileAt: async (_repoPath, _ref, filePath) => {
      const value = FILES[filePath];
      if (!value) throw new Error(`missing ${filePath}`);
      return value;
    },
    ...overrides,
  };
}

function fakeCapture(): DesignGroundingScreenCapture {
  return {
    describe: () => "fake Chrome",
    capture: async ({ outFile }) => {
      await writeFile(outFile, Buffer.from(PNG, "base64"));
    },
  };
}

async function seedProject(db: Db, options: { repo?: boolean; runtime?: boolean } = {}): Promise<void> {
  await db.rows(
    `insert into projects (id, name, slug, configuration)
     values ('proj_1','Checkout','checkout','{}'::jsonb)`,
  );
  if (options.repo !== false) {
    await db.rows(
      `insert into repos (id, project_id, name, mirror_path, remote_url, default_branch)
       values ('repo_1','proj_1','checkout','/tmp/autopilot-grounding/repo.git','https://example.test/checkout.git','main')`,
    );
  }
  if (options.runtime !== false) {
    await db.rows(
      `insert into runtimes (id, name, status, token, capabilities)
       values ('rt_1','test','online','token',$1::jsonb)`,
      [
        JSON.stringify({
          adapters: ["claude"],
          models: ["claude/default"],
          harnesses: [{ id: "claude", adapter: "claude", status: "ready" }],
        }),
      ],
    );
  }
}

const CONTEXT = {
  route: "/projects",
  components: ["DesignReview"],
  screens: ["Current design ticket -> /design"],
  patterns: ["shared .btn actions"],
  evidence: "Reviewers could not see the current screen.",
};

function collector(db: Db, overrides: { capture?: DesignGroundingScreenCapture | null; runtimeCommit?: string | null } = {}) {
  return createDesignGroundingCollector({
    db,
    repos: fakeRepos(),
    runtimeUrl: "http://127.0.0.1:3000",
    runtimeCommit: overrides.runtimeCommit === undefined ? COMMIT : overrides.runtimeCommit,
    capture: overrides.capture === undefined ? fakeCapture() : overrides.capture,
  });
}

test("grounding assembly captures screenshots at a named commit with the component, token and convention inventory", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db);

  const grounding = await collector(db).collect({
    projectId: "proj_1",
    reviewId: "dreview_1",
    title: "Design the checkout review",
    intent: "new_feature",
    context: CONTEXT,
  });

  assert.equal(grounding.status, "captured", JSON.stringify(grounding.missing));
  assert.equal(grounding.provisional, false);
  assert.equal(grounding.provenance?.commit, COMMIT);
  assert.equal(grounding.provenance?.ref, "refs/remotes/origin/main");
  assert.equal(grounding.provenance?.commitMatchesRuntime, true);
  assert.equal(grounding.screens.length, 2);
  assert.ok(grounding.screens.every((screen) => screen.captured && screen.url && screen.attachmentId));
  assert.match(grounding.screens[0]!.url!, /^\/api\/attachments\/att_/);
  assert.deepEqual(grounding.components.map((component) => component.name), ["DesignReview"]);
  assert.ok(grounding.tokens.some((token) => token.name === "--accent" && token.value === "#6b96f5"));
  assert.ok(grounding.conventions.some((convention) => convention.name.includes(".btn")));
  assert.equal(grounding.missing.length, 0, JSON.stringify(grounding.missing));

  const attachment = await db.one<any>(`select * from attachments where id = $1`, [
    grounding.screens[0]!.attachmentId,
  ]);
  assert.equal(attachment?.mime_type, "image/png");
  assert.equal(attachment?.workstream_id, null, "the grounding screenshot is not attached to engineering work");
  assert.equal(Buffer.from(String(attachment?.data), "base64").toString("ascii", 1, 4), "PNG");
});

test("grounding is scoped to the feature and degrades to explicit missing evidence when nothing can be captured", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db, { repo: false, runtime: false });

  const grounding = await collector(db).collect({
    projectId: "proj_1",
    reviewId: "dreview_1",
    title: "Design the checkout review",
    intent: "new_feature",
    context: CONTEXT,
  });

  assert.equal(grounding.status, "unavailable");
  assert.equal(grounding.provisional, true);
  assert.equal(grounding.provenance, null);
  assert.ok(grounding.missing.some((entry) => entry.kind === "commit"));
  assert.ok(grounding.missing.some((entry) => entry.kind === "screen" && entry.route === "/design"));
  assert.ok(grounding.missing.some((entry) => entry.kind === "component" && entry.detail.includes("inventory")));
  assert.ok(grounding.screens.every((screen) => !screen.captured && screen.missingReason));
});

test("a screen can name the UI clicks that reach it in a state-routed app", () => {
  const screens = requestedGroundingScreens({
    route: "/",
    components: [],
    screens: ["Design studio -> / [Design > Open project]"],
    patterns: [],
    evidence: "",
  });
  assert.equal(screens[0]?.name, "Design studio");
  assert.equal(screens[0]?.route, "/");
  assert.deepEqual(screens[0]?.clicks, ["Design", "Open project"]);
});

test("a named state without a route is reported missing instead of screenshotted as another screen", () => {
  const screens = requestedGroundingScreens({
    route: "",
    components: [],
    screens: ["empty cart"],
    patterns: [],
    evidence: "",
  });
  assert.equal(screens.length, 1);
  assert.equal(screens[0]!.route, "");
  assert.match(screens[0]!.missing?.detail ?? "", /no route or URL/);
});

test("a capture failure marks the pass provisional with the exact route that failed", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db);

  // Only /design fails; /projects still produces a PNG.
  const mixed: DesignGroundingScreenCapture = {
    describe: () => "mixed capture",
    capture: async ({ url, outFile }) => {
      if (url.endsWith("/design")) throw new Error("page did not render");
      await writeFile(outFile, Buffer.from(PNG, "base64"));
    },
  };
  const grounding = await collector(db, { capture: mixed }).collect({
    projectId: "proj_1",
    reviewId: "dreview_1",
    title: "Design the checkout review",
    intent: "new_feature",
    context: CONTEXT,
  });

  assert.equal(grounding.status, "partial");
  assert.equal(grounding.provisional, true);
  assert.ok(grounding.missing.some((entry) => entry.kind === "screen" && entry.route === "/design" && /did not render/.test(entry.detail)));
  assert.ok(grounding.screens.some((screen) => screen.route === "/projects" && screen.captured));
});

test("a stored pack is reused so every stage cites the same commit", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db);
  await db.rows(
    `insert into design_reviews (id, project_id, design_for_task_id, title, brief, mode, status, stage, context)
     values ('dreview_1','proj_1',null,'Design','brief','annotated-spec','in_progress','brief',$1::jsonb)`,
    [JSON.stringify(CONTEXT)],
  );

  let calls = 0;
  const real = collector(db);
  const counting = {
    async collect(input: Parameters<typeof real.collect>[0]) {
      calls += 1;
      return real.collect(input);
    },
  };

  const first = await ensureDesignGrounding(db, "dreview_1", counting);
  const second = await ensureDesignGrounding(db, "dreview_1", counting);
  assert.equal(calls, 1);
  assert.equal(first?.provenance?.commit, COMMIT);
  assert.equal(second?.provenance?.commit, COMMIT);
  const row = await db.one<any>(`select grounding from design_reviews where id = 'dreview_1'`);
  const stored = typeof row.grounding === "string" ? JSON.parse(row.grounding) : row.grounding;
  assert.equal(stored.provenance.commit, COMMIT);
});

test("the artifact carries authoritative provenance, screenshots and reuse/change/add and validates", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db);
  const grounding = await collector(db).collect({
    projectId: "proj_1",
    reviewId: "dreview_1",
    title: "Design the checkout review",
    intent: "new_feature",
    context: CONTEXT,
  });

  const artifact: DesignArtifact = {
    kind: "directions",
    format: "markdown",
    title: "Designs — checkout",
    body: "# Designs\n\nFour options.",
    directions: [
      {
        id: "surface",
        name: "Review panel",
        summary: "Add a review panel beside the ticket.",
        tradeoffs: ["Adds density"],
        bestFor: "Reviewers",
        impact: {
          reuse: ["DesignReview", "shared .btn actions"],
          change: ["/projects"],
          add: ["Review panel"],
          newPatternJustification: "No existing panel shows a review beside the ticket.",
        },
      },
    ],
    options: [
      {
        id: "surface",
        name: "Review panel",
        summary: "Add a review panel beside the ticket.",
        impact: {
          reuse: ["DesignReview"],
          change: ["/projects"],
          add: ["Review panel"],
          newPatternJustification: "No existing panel shows a review beside the ticket.",
        },
      },
    ],
  };

  const attached = attachGroundingToArtifact(
    artifact,
    grounding,
    { stage: "directions", intent: "new_feature", title: "checkout", context: CONTEXT },
    { prependBody: true },
  );

  assert.equal(attached.currentState?.provenance?.commit, COMMIT);
  assert.equal(attached.currentState?.screenshots.length, 2);
  assert.ok(attached.currentState?.reuse.includes("DesignReview"));
  assert.deepEqual(attached.currentState?.change, ["/projects"]);
  assert.deepEqual(attached.currentState?.add, ["Review panel"]);
  assert.match(attached.currentState?.newPatterns[0]?.whyExistingInsufficient ?? "", /No existing panel/);
  assert.match(attached.body, /## Current state \(grounding\)/);
  assert.match(attached.body, /\/api\/attachments\/att_/);
  assert.match(attached.body, /Review panel/);
  assert.equal(attached.meta?.grounding && (attached.meta.grounding as any).commit, COMMIT);
  assert.doesNotThrow(() => DesignArtifactSchema.parse(attached));
});

test("a proposal cannot claim an uninventoried component or add a pattern without justification", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db);
  const grounding = await collector(db).collect({
    projectId: "proj_1",
    reviewId: "dreview_1",
    title: "Design the checkout review",
    intent: "new_feature",
    context: CONTEXT,
  });
  const base: DesignArtifact = {
    kind: "directions",
    format: "markdown",
    title: "Designs",
    body: "# Designs",
    directions: [],
    options: [],
  };

  assert.throws(
    () =>
      attachGroundingToArtifact(
        {
          ...base,
          directions: [{ id: "surface", name: "Review panel", summary: "Add a panel", tradeoffs: [], bestFor: "Reviewers" }],
        },
        grounding,
        { stage: "directions", intent: "new_feature", title: "checkout", context: CONTEXT },
      ),
    /does not declare impact/i,
  );

  assert.throws(
    () =>
      attachGroundingToArtifact(
        {
          ...base,
          impact: { reuse: ["ImaginaryPanel"], change: [], add: [] },
        },
        grounding,
        { stage: "directions", intent: "new_feature", title: "checkout", context: CONTEXT },
      ),
    /ImaginaryPanel.*not in the current product/i,
  );

  assert.throws(
    () =>
      attachGroundingToArtifact(
        {
          ...base,
          impact: { reuse: ["DesignReview"], change: [], add: ["Brand new shell"], newPatternJustification: " " },
        },
        grounding,
        { stage: "directions", intent: "new_feature", title: "checkout", context: CONTEXT },
      ),
    /without saying why the existing patterns are insufficient/i,
  );

  assert.throws(
    () =>
      attachGroundingToArtifact(
        {
          ...base,
          currentState: {
            provenance: { ...grounding.provenance!, commit: "ffffffffffffffffffffffffffffffffffffffff" },
            screenshots: [],
            reuse: [],
            change: [],
            add: [],
            newPatterns: [],
            missing: [],
            provisional: false,
            summary: "fabricated",
          },
        },
        grounding,
        { stage: "directions", intent: "new_feature", title: "checkout", context: CONTEXT },
      ),
    /cites commit fffffff/i,
  );
});

test("starting a design ticket stores the pack on the review and emits a current-state artifact", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db);
  await db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order)
     values ('ptask_feature','proj_1','Checkout review','Make the current review visible.','backlog',0)`,
  );
  const commands = new CommandService(db, new EventStore(db), fakeRepos() as any, {} as any);
  commands.attachDesignExecution({ grounding: collector(db) });

  const created = await commands.execute({
    type: "projectTask.update",
    payload: {
      taskId: "ptask_feature",
      needsDesign: true,
      designIntent: "iteration",
      designMode: "annotated-spec",
      designContext: CONTEXT,
    },
  } as any);
  assert.equal(created.ok, true, created.error);
  const design = await db.one<any>(`select id from project_tasks where kind = 'design'`);
  assert.ok(design);

  const started = await commands.execute({
    type: "design.ticket.start",
    payload: { taskId: String(design.id) },
  } as any);
  assert.equal(started.ok, true, started.error);
  const review = (started.result as any).review;
  assert.equal(review.grounding.status, "captured");
  assert.equal(review.grounding.provenance.commit, COMMIT);
  const brief = review.stageVersions.brief[0];
  assert.equal(brief.artifact.currentState.provenance.commit, COMMIT);
  assert.match(brief.artifact.body, /## Current state \(grounding\)/);
  assert.match(brief.artifact.body, /Current design ticket \(\/design\)/);
  assert.match(brief.artifact.body, /\/api\/attachments\/att_/);
  assert.equal((await db.rows(`select id from workstreams`)).length, 0, "grounding never starts engineering");
});

test("the design worker objective carries the grounding pack and its usage contract", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db);
  await db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order)
     values ('ptask_feature','proj_1','Checkout review','Make the current review visible.','backlog',0)`,
  );
  const captured: Array<{ objective: string; prompt: string }> = [];
  const commands = new CommandService(db, new EventStore(db), fakeRepos() as any, {} as any);
  commands.attachDesignExecution({
    grounding: collector(db),
    enqueue: async (request) => void captured.push({ objective: request.objective, prompt: request.prompt }),
  });

  const created = await commands.execute({
    type: "projectTask.update",
    payload: {
      taskId: "ptask_feature",
      needsDesign: true,
      designIntent: "iteration",
      designMode: "annotated-spec",
      designContext: CONTEXT,
    },
  } as any);
  assert.equal(created.ok, true, created.error);
  const design = await db.one<any>(`select id from project_tasks where kind = 'design'`);
  const started = await commands.execute({
    type: "design.ticket.start",
    payload: { taskId: String(design.id) },
  } as any);
  assert.equal(started.ok, true, started.error);

  assert.equal(captured.length, 1);
  assert.match(captured[0]!.objective, new RegExp(COMMIT));
  assert.match(captured[0]!.objective, /Current design ticket/);
  assert.match(captured[0]!.objective, /api\/attachments\/att_/);
  assert.match(captured[0]!.objective, /grounding pack/i);
  assert.match(captured[0]!.objective, /Base the proposal on the current-state grounding pack/);
  assert.match(captured[0]!.objective, /Do not write grounding or currentState/);
  assert.match(captured[0]!.prompt, /Design the|Brief|grounding/i);
});

test("a pass with no collector writes a provisional pack onto the review", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db, { repo: false, runtime: false });
  await db.rows(
    `insert into design_reviews (id, project_id, design_for_task_id, title, brief, mode, status, stage, context)
     values ('dreview_1','proj_1',null,'Design','brief','annotated-spec','in_progress','brief',$1::jsonb)`,
    [JSON.stringify(CONTEXT)],
  );
  const grounding: DesignGrounding | null = await ensureDesignGrounding(db, "dreview_1");
  assert.equal(grounding?.status, "unavailable");
  assert.equal(grounding?.provisional, true);
  assert.ok(grounding?.missing.some((entry) => entry.kind === "screen" && entry.route === "/design"));
});

test("a design lease's model input carries the pack's screenshots as images, and says so honestly when it cannot", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db);
  const grounding = await collector(db).collect({
    projectId: "proj_1", reviewId: "dreview_1", title: "Design the checkout review",
    intent: "new_feature", context: CONTEXT,
  });

  const delivered = await deliverDesignGrounding(db, grounding);
  assert.equal(delivered.images.length, grounding.screens.length);
  assert.ok(delivered.images.every((image) => image.mimeType === "image/png" && image.data === PNG));
  for (const image of delivered.images) assert.ok(delivered.note.includes(`image "${image.name}"`));
  assert.ok(delivered.note.includes(COMMIT));
  assert.doesNotMatch(delivered.note, /Grounding is incomplete/);

  // Already attached by the reviewer: not sent twice.
  const skipped = await deliverDesignGrounding(db, grounding, new Set([grounding.screens[0]!.attachmentId!]));
  assert.equal(skipped.images.length, grounding.screens.length - 1);

  // A captured screenshot that cannot be read is named, and the pass is provisional.
  await db.rows(`delete from attachments where id = $1`, [grounding.screens[0]!.attachmentId]);
  const broken = await deliverDesignGrounding(db, grounding);
  assert.equal(broken.images.length, grounding.screens.length - 1);
  assert.match(broken.note, /could not be read from storage/);
  assert.match(broken.note, /keep the proposal provisional/);

  // Without a pack: no images, an explicit statement.
  const none = await deliverDesignGrounding(db, null);
  assert.equal(none.images.length, 0);
  assert.match(none.note, /grounding: NONE/);
});

test("grounding finds components and tokens in the tree when nothing is configured", () => {
  const tree = [
    "apps/native/ui/src/lib.rs",
    "apps/native/ui/src/button.rs",
    "apps/native/ui/src/theme.rs",
    "apps/native/shared/src/theme.tokens.css",
    "web/src/components/Card.tsx",
    "web/src/components/Card.test.tsx",
    "README.md",
  ];
  assert.deepEqual(discoverComponentFiles(tree), ["apps/native/ui/src/button.rs", "web/src/components/Card.tsx"]);
  assert.equal(discoverTokenSource(tree), "apps/native/shared/src/theme.tokens.css");
  assert.equal(discoverTokenSource(["README.md"]), "");
});

test("a playbook capture runs on the connected computer that has the repository checked out", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db);
  await db.rows(`update projects set configuration = $1::jsonb where id = 'proj_1'`, [
    JSON.stringify({ playbook: { capture: "pnpm native -- --capture {out} --screen {route}" } }),
  ]);
  await db.rows(`update runtimes set machine_id = 'mach_studio', name = 'Mac Studio' where id = 'rt_1'`);
  await db.rows(
    `insert into runtimes (id, name, status, token, machine_id) values ('rt_laptop','MacBook','offline','token2','mach_laptop')`,
  );

  // A repository added by its remote URL has no checkout on the control plane's disk.
  const none = await playbookScreenCapture(db, "proj_1");
  assert.equal(none?.capture, null);
  assert.match(none?.missing ?? "", /no checkout of the repository is recorded/);

  await db.rows(
    `insert into repo_local_sources (repo_id, machine_id, path) values
       ('repo_1','mach_laptop','/Users/me/autopilot'), ('repo_1','mach_studio','/Volumes/dev/autopilot')`,
  );
  const calls: Array<Record<string, unknown>> = [];
  const runtimes: CaptureRuntimes = {
    verifyRuntimes: async () => [{ runtimeId: "rt_1", name: "Mac Studio" }],
    execInWorkspace: async (input) => {
      calls.push(input);
      return { ok: true, detail: "Finished successfully.", screenshot: { data: PNG } };
    },
  };

  const offline = await playbookScreenCapture(db, "proj_1", null, { ...runtimes, verifyRuntimes: async () => [] });
  assert.equal(offline?.capture, null);
  assert.match(offline?.missing ?? "", /MacBook, Mac Studio|Mac Studio, MacBook/);
  assert.match(offline?.missing ?? "", /not online/);

  const found = await playbookScreenCapture(db, "proj_1", null, runtimes);
  assert.equal(found?.missing, null);
  assert.ok(found?.capture);
  assert.equal(found.capture.needsUrl, false);
  const dir = await mkdtemp(path.join(os.tmpdir(), "runtime-capture-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const outFile = path.join(dir, "screen.png");
  await found.capture.capture({ url: "canvas", outFile });
  assert.deepEqual(await readFile(outFile), Buffer.from(PNG, "base64"));
  assert.equal(calls.length, 1);
  assert.equal(calls[0]!.runtimeId, "rt_1");
  assert.equal(calls[0]!.action, "capture");
  assert.equal(calls[0]!.command, "pnpm native -- --capture {out} --screen {route}");
  assert.equal(calls[0]!.workspace, "/Volumes/dev/autopilot");
  assert.equal(calls[0]!.workspaceOnRuntime, true);
  assert.equal(calls[0]!.route, "canvas");

  // A failure on the computer reaches the agent with the runtime's reason.
  const failing = await playbookScreenCapture(db, "proj_1", null, {
    ...runtimes,
    execInWorkspace: async () => ({ ok: false, detail: "Exited with status 1.", output: "error: no such command" }),
  });
  await assert.rejects(
    failing!.capture!.capture({ url: "canvas", outFile }),
    /failed on Mac Studio in \/Volumes\/dev\/autopilot: Exited with status 1\. error: no such command/,
  );
});

test("an agent's capture runs in its own workstream's checkout on the computer running it, with nothing recorded", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db);
  await db.rows(`update projects set configuration = $1::jsonb where id = 'proj_1'`, [
    JSON.stringify({ playbook: { capture: "pnpm native -- --capture {out} --screen {route}" } }),
  ]);
  await db.rows(`update runtimes set name = 'Mac Studio' where id = 'rt_1'`);
  await db.exec(`
    insert into workstreams (id, project_id, repo_id, title, branch, workspace_mode, status)
      values ('ws_canvas','proj_1','repo_1','Map the app','agent/map','forge','running');
    insert into tasks (id, workstream_id, title) values ('task_canvas','ws_canvas','T');
    insert into runs (id, task_id, workstream_id, adapter, runtime_id, status) values ('run_canvas','task_canvas','ws_canvas','claude','rt_1','running');
  `);
  const calls: Array<Record<string, unknown>> = [];
  const runtimes: CaptureRuntimes = {
    verifyRuntimes: async () => [{ runtimeId: "rt_1", name: "Mac Studio", transport: "git" }],
    execInWorkspace: async (input) => {
      calls.push(input);
      return { ok: true, detail: "Finished successfully.", screenshot: { data: PNG } };
    },
  };

  const found = await playbookScreenCapture(db, "proj_1", null, runtimes, "ws_canvas");
  assert.equal(found?.missing, null);
  const dir = await mkdtemp(path.join(os.tmpdir(), "workstream-capture-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  await found!.capture!.capture({ url: "canvas", outFile: path.join(dir, "screen.png") });
  assert.equal(calls[0]!.runtimeId, "rt_1");
  assert.equal(calls[0]!.workstreamId, "ws_canvas");
  assert.equal(calls[0]!.workspace, undefined, "the computer finds the workstream's checkout itself");
  assert.equal(calls[0]!.workspaceOnRuntime, undefined);

  // That computer offline and nothing recorded: the agent is told what to fix.
  const offline = await playbookScreenCapture(db, "proj_1", null, { ...runtimes, verifyRuntimes: async () => [] }, "ws_canvas");
  assert.equal(offline?.capture, null);
  assert.match(offline?.missing ?? "", /holds this work's checkout is not online/);

  // A runtime sharing the control plane's disk has no checkout of its own at home.
  const shared = await playbookScreenCapture(db, "proj_1", null, { ...runtimes, verifyRuntimes: async () => [{ runtimeId: "rt_1", name: "Mac Studio", transport: "shared" }] }, "ws_canvas");
  assert.equal(shared?.capture, null);
});

test("with no checkout anywhere, an online computer prepares one of the base branch for the capture", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db);
  const remote = await mkdtemp(path.join(os.tmpdir(), "capture-remote-"));
  t.after(() => rm(remote, { recursive: true, force: true }));
  execFileSync("git", ["init", "--quiet", "--bare", "--initial-branch=main", remote]);
  const work = await mkdtemp(path.join(os.tmpdir(), "capture-work-"));
  t.after(() => rm(work, { recursive: true, force: true }));
  execFileSync("git", ["clone", "--quiet", remote, work]);
  execFileSync("git", ["-C", work, "-c", "user.email=a@b", "-c", "user.name=a", "commit", "--quiet", "--allow-empty", "-m", "first"]);
  execFileSync("git", ["-C", work, "push", "--quiet", "origin", "HEAD:main"]);
  await db.rows(`update repos set remote_url = $1, default_branch = 'main', source_path = null where id = 'repo_1'`, [remote]);
  await db.rows(`update projects set configuration = $1::jsonb where id = 'proj_1'`, [
    JSON.stringify({ playbook: { capture: "pnpm native -- --capture {out} --screen {route}" } }),
  ]);
  const leases = new CheckoutLeases(db);
  const studio = { runtimeId: "rt_1", name: "Mac Studio", transport: "git" as const, forgeWorkspace: true, checkoutOnDemand: true, publicKey: null };
  const calls: Array<Record<string, unknown>> = [];
  const runtimes: CaptureRuntimes = {
    checkoutLeases: leases,
    verifyRuntimes: async () => [studio],
    execInWorkspace: async (input) => {
      calls.push(input);
      return { ok: true, detail: "done", screenshot: { data: PNG } };
    },
  };

  const found = await playbookScreenCapture(db, "proj_1", null, runtimes);
  assert.equal(found?.missing, null);
  assert.ok(found?.capture);

  // A file remote has no forge credential to seal, so the provisioner says so and holds nothing.
  const dir = await mkdtemp(path.join(os.tmpdir(), "prepared-capture-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  await assert.rejects(found.capture.capture({ url: "canvas", outFile: path.join(dir, "s.png") }), /no forge credential it can seal to Mac Studio/);
  assert.equal(calls.length, 0);
  assert.equal((await db.one<{ n: number }>(`select count(*)::int as n from checkout_leases`))?.n, 0);

  // No computer can prepare a checkout: the agent is told what is missing.
  const unable = await playbookScreenCapture(db, "proj_1", null, { ...runtimes, verifyRuntimes: async () => [{ ...studio, checkoutOnDemand: false }] });
  assert.equal(unable?.capture, null);
  assert.match(unable?.missing ?? "", /no checkout of the repository is recorded/);
});

test("a project's playbook says how to screenshot it, with no product URL or global setting", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  t.after(async () => db.close());
  await seedProject(db);
  const dir = await mkdtemp(path.join(os.tmpdir(), "playbook-checkout-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const script = `require("fs").writeFileSync(process.argv[1], Buffer.from("${PNG}", "base64")); if (process.argv[2] !== "design") process.exit(3)`;
  await db.rows(`update repos set source_path = $1 where id = 'repo_1'`, [dir]);
  await db.rows(`update projects set configuration = $1::jsonb where id = 'proj_1'`, [
    JSON.stringify({ playbook: { capture: `node -e '${script}' {out} {route}`, rules: "Never edit generated files." } }),
  ]);
  assert.deepEqual(splitCommandLine(`a "b c" 'd e' f`), ["a", "b c", "d e", "f"]);
  const grounding = await createDesignGroundingCollector({
    db,
    repos: fakeRepos(),
    runtimeUrl: null,
    runtimeCommit: COMMIT,
    capture: null,
  }).collect({
    projectId: "proj_1",
    reviewId: "dreview_1",
    title: "Design the design screen",
    intent: "new_feature",
    context: { ...CONTEXT, route: "design", screens: ["Design -> design"] },
  });
  assert.ok(!grounding.missing.some((entry) => entry.kind === "runtime"), JSON.stringify(grounding.missing));
  assert.ok(grounding.screens.some((screen) => screen.captured), JSON.stringify(grounding.screens));
  assert.match(playbookPrompt(projectPlaybook({ playbook: { rules: "Never edit generated files." } })), /Never edit generated files/);
  assert.deepEqual(
    projectPlaybook({
      playbook: {
        capture: "shot {out}",
        captureFallback: "fixture {out}",
        captureSurface: "Workstream activity",
        captureRoute: "workstream",
      },
    }),
    {
      capture: "shot {out}",
      captureFallback: "fixture {out}",
      captureSurface: "Workstream activity",
      captureRoute: "workstream",
    },
  );
  assert.deepEqual(projectPlaybook({}), {});
});
