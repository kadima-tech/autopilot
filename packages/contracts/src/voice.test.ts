import assert from "node:assert/strict";
import test from "node:test";
import { composePrompt } from "./prompt-parts";
import { VOICE_TARGET_REQUIRED, VoiceMessage, VoiceTargetKind, VoiceTargetSchema, voiceScreenProblem, voiceScreens } from "./voice";
import { leaseChat } from "./worker-protocol";
import { BUILTIN_PLUGINS, DEFAULT_LAYOUT, resolveLayout, type InstalledPlugin } from "./workspace";

const IDS = { projectId: "proj_1", taskId: "ptask_1", workstreamId: "ws_1", conversationId: "pconv_1", actionId: "pact_1", approvalId: "apv_1", section: "voice", screen: "planning" };

test("every target kind needs exactly its own ids", () => {
  for (const kind of VoiceTargetKind.options) {
    const required = VOICE_TARGET_REQUIRED[kind];
    const minimal = { kind, ...Object.fromEntries(required.map((field) => [field, IDS[field]])) };
    assert.deepEqual(VoiceTargetSchema.parse(minimal), minimal, kind);
    assert.equal(VoiceTargetSchema.safeParse({ kind, ...IDS }).success, true, `${kind} with every id`);
    for (const field of required) {
      const { [field]: _dropped, ...rest } = minimal as Record<string, string>;
      const result = VoiceTargetSchema.safeParse(rest);
      assert.equal(result.success, false, `${kind} without ${field}`);
      assert.deepEqual(result.error!.issues.map((issue) => [issue.path, issue.message]), [[[field], `A ${kind} target requires ${field}`]]);
    }
  }
  assert.deepEqual(VOICE_TARGET_REQUIRED.settings, []);
  assert.deepEqual(VOICE_TARGET_REQUIRED["needs-you"], []);
  assert.deepEqual(VOICE_TARGET_REQUIRED["head-of-product"], []);
  assert.deepEqual(VoiceTargetSchema.parse({ kind: "notes", projectId: "proj_1" }), { kind: "notes", projectId: "proj_1" });
  assert.deepEqual(VoiceTargetSchema.parse({ kind: "settings-section", section: "voice" }), { kind: "settings-section", section: "voice" });
  assert.equal(VoiceTargetSchema.safeParse({ kind: "settings-section", section: "" }).success, false);
  assert.equal(VoiceTargetSchema.safeParse({ kind: "inbox" }).success, false);
  assert.equal(VoiceTargetSchema.safeParse({ kind: "project", projectId: "" }).success, false);
});

test("a view target names a screen the layout has, and a tab of it", () => {
  const target = { kind: "view", screen: "planning", tab: "board", projectId: "proj_1" };
  assert.deepEqual(VoiceTargetSchema.parse(target), target);
  assert.equal(VoiceTargetSchema.safeParse({ kind: "view", tab: "board" }).error!.issues[0]!.message, "A view target requires screen");
  assert.deepEqual(VoiceTargetSchema.parse({ kind: "board", projectId: "proj_1" }), { kind: "board", projectId: "proj_1" }, "a target from before `view` still parses");

  const plugins: InstalledPlugin[] = BUILTIN_PLUGINS.map((manifest) => ({ manifest, enabled: true, builtin: true }));
  const screens = voiceScreens({ plugins, resolved: resolveLayout(DEFAULT_LAYOUT, plugins) });
  assert.deepEqual(screens.map((screen) => screen.id), ["engineering", "design", "planning", "projects", "settings"]);
  const planning = screens[2]!;
  assert.deepEqual([planning.title, planning.placement, planning.description], ["Planning", "main", "The PM, the board, notes and memory."]);
  assert.deepEqual(planning.tabs.map((tab) => tab.id), ["conversation", "breakouts", "board", "notes", "memory", "mcps", "terminal", "settings"]);
  assert.equal(screens[4]!.tabs.at(-1)!.title, "Plugins", "a tab another plugin adds to the view's slot counts");

  assert.equal(voiceScreenProblem(screens, { screen: "planning", tab: "board" }), null);
  assert.equal(voiceScreenProblem(screens, { screen: "design" }), null);
  assert.equal(voiceScreenProblem(screens, { screen: "calendar" }), 'There is no view "calendar"');
  assert.equal(voiceScreenProblem(screens, { screen: "design", tab: "board" }), 'The Design view has no tab "board"');
  assert.equal(voiceScreenProblem(screens, {}), 'There is no view ""');

  const withoutPlanning = plugins.map((plugin) => (plugin.manifest.id === "autopilot.planning" ? { ...plugin, enabled: false } : plugin));
  const fewer = voiceScreens({ plugins: withoutPlanning, resolved: resolveLayout(DEFAULT_LAYOUT, withoutPlanning) });
  assert.equal(voiceScreenProblem(fewer, { screen: "planning" }), 'There is no view "planning"', "a view whose plugin is off cannot be opened");
});

test("a voice message is text with a request key, optionally raised by the system about an item", () => {
  assert.deepEqual(VoiceMessage.parse({ text: "  What needs me?  ", requestKey: "k1" }), { text: "What needs me?", requestKey: "k1" });
  const notice = { text: "An approval is waiting", requestKey: "k2", origin: "system", about: { kind: "approval", workstreamId: "ws_1", approvalId: "apv_1" } };
  assert.deepEqual(VoiceMessage.parse(notice), notice);
  assert.equal(VoiceMessage.safeParse({ text: " ", requestKey: "k" }).success, false);
  assert.equal(VoiceMessage.safeParse({ text: "Hi", requestKey: "k", origin: "agent" }).success, false);
  const viewed = { text: "Open this ticket", requestKey: "k3", view: { screen: "planning", projectId: "proj_1", taskId: "ptask_1", tab: "board", conversationId: "pconv_1" } };
  assert.deepEqual(VoiceMessage.parse(viewed), viewed);
  assert.deepEqual(VoiceMessage.parse({ ...viewed, view: { screen: "engineering", workstreamId: "ws_1" } }).view, { screen: "engineering", workstreamId: "ws_1" });
  assert.equal(VoiceMessage.safeParse({ ...viewed, view: { projectId: "proj_1" } }).success, false, "a view names its screen");
  const bad = VoiceMessage.safeParse({ text: "Hi", requestKey: "k", about: { kind: "approval", workstreamId: "ws_1" } });
  assert.deepEqual(bad.error!.issues.map((issue) => issue.path), [["about", "approvalId"]]);
});

test("the voice lease swaps the supervisor's role for the voice role and lists its tools", () => {
  const grants = [{ id: "voice.status", url: "http://cp/api/voice/tools/status", usage: "Read the portfolio: {}" }];
  const chat = leaseChat("supervisor", { voice: true, toolGrants: grants });
  assert.deepEqual(chat.promptParts, ["role.voice"]);
  assert.equal(chat.contextFile, undefined, "the context is inline in the objective");
  assert.equal(leaseChat("supervisor", {}).contextFile?.file, "portfolio-context.txt");
  assert.deepEqual(leaseChat("supervisor", {}).promptParts, ["role.supervisor", "ui.a2ui"]);
  assert.deepEqual(leaseChat("planning", { voice: true }).promptParts, ["role.pm", "tool.planning.pm", "ui.a2ui"]);
  const prompt = composePrompt(chat.promptParts, { task: { title: "Voice", objective: "Answer" }, pluginTools: grants });
  assert.match(prompt.system, /^You are the voice of Autopilot/);
  assert.doesNotMatch(prompt.system, /Head of Product|Voice is out of scope/);
  assert.match(prompt.task, /autopilot tool <key>[\s\S]*- voice\.status: Read the portfolio: \{\}\n\nVoice\n\nAnswer$/);
});
