import assert from "node:assert/strict";
import { readFileSync, writeFileSync } from "node:fs";
import test from "node:test";
import { BREAKOUT_RULES, DESIGN_RULES, PLANNING_RULES } from "@autopilot/contracts/prompt-parts";
import { leaseChat } from "@autopilot/contracts/worker-protocol";
import type { AgentToolAccess, ChatSurface } from "@autopilot/contracts";
import { AUTOPILOT_RULES, CONFLICT_FIX_RULES, composeRunPrompt, type PromptInput } from "./prompt";

/** A run as a lease describes it: the surface and lease fields that pick its prompt parts and tool grants. */
type RunCase = PromptInput & { surface?: ChatSurface; conflictFix?: boolean; tools?: AgentToolAccess | null };

const render = (run: RunCase = {}) =>
  composeRunPrompt(leaseChat(run.surface ?? "workstream", { conflictFix: run.conflictFix, tools: run.tools }), run);
const buildPrompt = (run: RunCase) => render(run).combined;
const buildTaskPrompt = (run: RunCase) => render(run).task;
const buildSystemPrompt = (run?: RunCase) => render(run).system;
const task = { title: "Add retries", objective: "Retry transient failures.", risk: "low" };

test("the rules lead the combined prompt", () => {
  const prompt = buildPrompt({ task });
  assert.equal(prompt.startsWith(`${AUTOPILOT_RULES}\n\n---\n\n# Task\n\nAdd retries`), true);
});

test("each surface is granted its own prompt parts", () => {
  const parts = (surface: ChatSurface, conflictFix?: boolean) => leaseChat(surface, { conflictFix }).promptParts;
  assert.deepEqual(parts("workstream"), ["rules.worktree", "design.handoff", "tool.pr", "tool.image"]);
  assert.deepEqual(parts("workstream", true), ["rules.worktree", "rules.conflict-fix", "design.handoff", "tool.pr", "tool.image"]);
  assert.deepEqual(parts("planning"), ["role.pm", "tool.planning.pm"]);
  assert.deepEqual(parts("breakout"), ["role.breakout", "tool.planning.breakout"]);
  assert.deepEqual(parts("design"), ["role.design"]);
  assert.deepEqual(parts("supervisor"), ["role.supervisor"]);
});

test("a two-channel harness gets the role rules once", () => {
  for (const [surface, rules] of [["planning", PLANNING_RULES], ["breakout", BREAKOUT_RULES], ["design", DESIGN_RULES]] as const) {
    const ctx = { surface, task: { title: "PM", objective: "Plan", risk: "low" } };
    const sent = `${buildSystemPrompt(ctx)}\n${buildTaskPrompt(ctx)}`;
    assert.equal(sent.split(rules).length - 1, 1, surface);
    assert.equal(buildPrompt(ctx).split(rules).length - 1, 1, `${surface} combined`);
  }
});

test("the system prompt is the rules alone", () => {
  assert.equal(buildSystemPrompt(), AUTOPILOT_RULES);
});

test("an empty objective still produces a complete task", () => {
  assert.match(buildTaskPrompt({ task: { ...task, objective: "" } }), /Complete the task described above\./);
});

test("an engineering kick-off points at the authoritative pinned design and how to read it", () => {
  const design = {
    reviewId: "dreview_1",
    versionId: "dver_spec",
    version: 2,
    title: "Checkout review spec",
    mode: "annotated-spec" as const,
    format: "markdown" as const,
    path: "/tmp/worktree/.autopilot/design/dreview_1/dver_spec-v2.md",
  };
  const prompt = buildTaskPrompt({ task: { ...task, design } });

  assert.match(prompt, /## Pinned design \(authoritative\)/);
  assert.match(prompt, /Design review: `dreview_1`/);
  assert.match(prompt, /Pinned version: \*\*2\*\* \(`dver_spec`\) — authoritative/);
  assert.match(prompt, /Location: `\/tmp\/worktree\/\.autopilot\/design\/dreview_1\/dver_spec-v2\.md`/);
  assert.match(prompt, /design review record is the source of truth/);
  assert.match(prompt, /materialised read-only for this worktree/);
  assert.doesNotMatch(buildTaskPrompt({ task }), /## Pinned design \(authoritative\)/);
});

test("the rules cover the platform contract", () => {
  for (const phrase of ["platform handles git", "Nobody is watching this run", "pull/merge request", "subagent"]) {
    assert.match(AUTOPILOT_RULES, new RegExp(phrase, "i"));
  }
});

test("the merge-conflict exception is scoped to conflict-fix runs", () => {
  const normal = buildPrompt({ task });
  assert.equal(normal.includes(CONFLICT_FIX_RULES), false);
  assert.equal(normal.includes("merge --no-ff --no-commit"), false);

  const conflict = buildPrompt({ task, conflictFix: true });
  assert.equal(conflict.startsWith(AUTOPILOT_RULES), true);
  assert.equal(conflict.includes(CONFLICT_FIX_RULES), true);
  assert.match(conflict, /git merge --no-ff --no-commit/);
  assert.match(conflict, /Do not commit, push, rebase/);
  assert.match(buildSystemPrompt({ conflictFix: true }), /Merge-conflict exception/);
});

const tools = {
  openChangeUrl: "http://127.0.0.1:3001/api/agent/tools/open-change",
  imageUrl: "http://127.0.0.1:3001/api/agent/tools/attach-image",
  token: "run-token",
};

test("the screenshot tool is advertised even without a review remote", () => {
  const prompt = buildTaskPrompt({ task, tools: { ...tools, openChangeUrl: null } });

  assert.match(prompt, /autopilot image add/);
  assert.equal(prompt.includes("autopilot pr open"), false);
});

test("the pull request and screenshot tools are advertised when both are usable", () => {
  const prompt = buildTaskPrompt({ task, tools });

  assert.match(prompt, /autopilot pr open/);
  assert.match(prompt, /autopilot image add/);
});

test("no run tools means neither hand-off is advertised", () => {
  const prompt = buildTaskPrompt({ task, tools: null });

  assert.equal(prompt.includes("autopilot image add"), false);
  assert.equal(prompt.includes("autopilot pr open"), false);
});


test("design prompts describe artifact work without the engineering PR lifecycle", () => {
  const ctx = { surface: "design" as const, task: { title: "Design checkout", objective: "Explore three directions", risk: "low" } };
  assert.match(buildSystemPrompt(ctx), /design agent in Autopilot Design/);
  const prompt = buildPrompt(ctx);
  assert.match(prompt, /design-artifact.json/);
  assert.match(prompt, /Explore three directions/);
  assert.doesNotMatch(prompt, /autopilot pr open|git commit/);
});

test("breakout prompts carry the focused problem and the narrower tool contract", () => {
  const ctx = {
    surface: "breakout" as const,
    task: {
      title: "Breakout: Pricing model",
      objective: "Problem: decide usage pricing.\nLinked PM thread: Project manager",
      risk: "low",
    },
  };
  const system = buildSystemPrompt(ctx);
  assert.match(system, /breakout agent in Autopilot Planning/);
  assert.match(system, /same project, not a second project/);
  assert.match(system, /Capture is not refinement/);
  assert.match(system, /never creates a ticket and never starts a worker/);
  const prompt = buildPrompt(ctx);
  assert.match(prompt, /Breakout: Pricing model/);
  assert.match(prompt, /decide usage pricing/);
  assert.match(prompt, /autopilot planning context/);
  assert.match(prompt, /autopilot planning note/);
  assert.match(prompt, /autopilot planning action/);
  assert.doesNotMatch(prompt, /autopilot planning plan/);
  assert.doesNotMatch(prompt, /autopilot pr open/);
});

// Captured before the prompt text moved to contracts; regenerate only for an intended change.
// Role runs' `task` changed once on purpose: it no longer repeats the rules sent as `system`.
const goldenFile = new URL("./prompt.golden.json", import.meta.url);
const pinnedDesign = {
  reviewId: "dreview_1",
  versionId: "dver_spec",
  version: 2,
  title: "Checkout review spec",
  mode: "annotated-spec" as const,
  format: "markdown" as const,
  path: "/tmp/worktree/.autopilot/design/dreview_1/dver_spec-v2.md",
};
const workspace = {
  runId: "run_golden",
  worktree: "/tmp/worktree",
  branch: "autopilot/run-1",
  baseBranch: "develop",
  workstreamBranch: "autopilot/ws-1",
  model: "test/model",
  profile: null,
};
const goldenCases: Record<string, RunCase> = {
  "task.minimal": { task },
  "task.empty-objective": { task: { ...task, objective: "" } },
  "task.tools": { ...workspace, task, tools },
  "task.tools-without-review-remote": { ...workspace, task, tools: { ...tools, openChangeUrl: null } },
  "task.no-tools": { ...workspace, task, tools: null },
  "task.pinned-design": { ...workspace, task: { ...task, design: pinnedDesign }, tools },
  "conflict-fix.minimal": { task, conflictFix: true },
  "conflict-fix.tools": { ...workspace, task: { title: "Resolve conflict", objective: "Merge develop.", risk: "low" }, tools, conflictFix: true },
  planning: { ...workspace, surface: "planning", task: { title: "Project manager", objective: "Plan the next release.", risk: "low" }, tools },
  breakout: {
    ...workspace,
    surface: "breakout",
    task: { title: "Breakout: Pricing model", objective: "Problem: decide usage pricing.\nLinked PM thread: Project manager", risk: "low" },
    tools,
  },
  design: { ...workspace, surface: "design", task: { title: "Design checkout", objective: "Explore three directions", risk: "low" }, tools },
  "design.conflict-flag-ignored": { surface: "design", task: { title: "Design checkout", objective: "", risk: "low" }, conflictFix: true },
};

function renderGolden(): Record<string, { system: string; task: string; combined: string }> {
  return Object.fromEntries(
    Object.entries(goldenCases).map(([name, run]) => {
      const { system, task, combined } = render(run);
      return [name, { system, task, combined }];
    }),
  );
}

test("every surface renders byte-identical system, task and combined prompts", () => {
  const rendered = renderGolden();
  if (process.env.UPDATE_PROMPT_GOLDEN === "1") {
    writeFileSync(goldenFile, `${JSON.stringify(rendered, null, 2)}\n`);
    return;
  }
  const golden = JSON.parse(readFileSync(goldenFile, "utf8")) as typeof rendered;
  assert.deepEqual(Object.keys(rendered).sort(), Object.keys(golden).sort());
  for (const [name, expected] of Object.entries(golden)) {
    for (const channel of ["system", "task", "combined"] as const) {
      assert.equal(rendered[name]![channel], expected[channel], `${name}.${channel} changed`);
    }
  }
});


test("the supervisor prompt has no engineering rules or project tools", () => {
  const chat = leaseChat("supervisor", {});
  assert.deepEqual(chat.toolGrants, []);
  assert.equal(chat.workspace, "scratch");
  const prompt = buildPrompt({surface:"supervisor",task:{title:"Head of Product",objective:"Report status",risk:"low"}});
  assert.match(prompt,/You are the Head of Product/);
  assert.match(prompt,/Do not run commands/);
  assert.doesNotMatch(prompt,/# Pull request skill/);
});

test("the voice prompt is the voice role with the tools its lease grants", () => {
  const chat = leaseChat("supervisor", {
    voice: true,
    toolGrants: [{ id: "voice.pending", url: "http://control.test/api/voice/tools/pending", usage: "Everything waiting on the user: {}" }],
  });
  const prompt = composeRunPrompt(chat, { task: { title: "Voice", objective: "Read voice-context.txt", risk: "low" } });
  assert.match(prompt.system, /^You are the voice of Autopilot/);
  assert.match(prompt.task, /autopilot tool <key>/);
  assert.match(prompt.task, /- voice\.pending: Everything waiting on the user: \{\}/);
  assert.doesNotMatch(prompt.combined, /You are the Head of Product|# Pull request skill/);
});

test("a run is told about the plugin tools it was granted, and nothing changes without any", () => {
  const chat = leaseChat("workstream", { tools: null });
  const without = composeRunPrompt(chat, { task });
  const granted = composeRunPrompt(
    {
      ...chat,
      toolGrants: [
        { id: "pr.open", url: "http://control.test/open-change" },
        { id: "example.hello.remember", url: "http://control.test/call", usage: "Keep a fact a later run will need." },
      ],
    },
    { task },
  );
  const line = "- example.hello.remember: Keep a fact a later run will need.";
  assert.ok(granted.task.includes("autopilot tool <key>"));
  assert.ok(granted.task.includes(line));
  assert.ok(granted.combined.includes(line));
  assert.ok(!granted.task.includes("- pr.open:"), "built-in tools keep their own prompt parts");
  assert.ok(!without.task.includes("Additional tools"));
  assert.ok(!without.combined.includes("Additional tools"));

  const pm = composeRunPrompt(
    { ...leaseChat("planning"), toolGrants: [{ id: "example.hello.recall", url: "http://control.test/call", usage: "Read the notes." }] },
    { task },
  );
  assert.ok(pm.task.includes("- example.hello.recall: Read the notes."));
  assert.equal(pm.system, PLANNING_RULES);
});

test("a plugin's instructions for the agent are in its prompt, before the plugin tools", () => {
  const task = { title: "Add a flag", objective: "Add the flag.", risk: "low" };
  const added = "This project keeps notes between runs.";
  const chat = leaseChat("workstream", {
    toolGrants: [{ id: "example.hello.recall", url: "http://control.test/call", usage: "Read the notes." }],
    instructions: [added],
  });
  assert.deepEqual(chat.instructions, [added]);
  const prompt = composeRunPrompt(chat, { task });
  for (const text of [prompt.task, prompt.combined]) {
    assert.ok(text.includes(added));
    assert.ok(text.indexOf(added) < text.indexOf("- example.hello.recall"));
  }
  const plain = leaseChat("workstream", { toolGrants: [], instructions: [] });
  assert.equal("instructions" in plain, false);
  assert.ok(!composeRunPrompt(plain, { task }).combined.includes(added));
});
