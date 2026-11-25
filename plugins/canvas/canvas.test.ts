import assert from "node:assert/strict";
import test from "node:test";
import type { PluginStorage } from "@autopilot/plugin-api";
import { AGENT_INSTRUCTIONS, canvasTools, readable, type ScreenRenderer } from "./agent";
import { agentAppliesDirectly, applyOps, type CanvasFrame, CanvasError, CanvasOp, describeOps, emptyCanvas, FRAME_GAP, FRAME_HEIGHT, FRAME_WIDTH, frameSize, nextSlot, readCanvas, roomStamp } from "./canvas";
import { designRoot } from "./design";
import { CanvasStore, StaleChangeError } from "./store";
import { APPROVED_CLOSED, canvasProject, handoffBlocked, proposalKey, proposalSpec, roundsOf, ticketCanvasKey, ticketView } from "./tickets";
import { AGENT_INSTRUCTIONS_MAX } from "../../apps/api/src/domain/tools";
import Fastify from "fastify";
import { openMemoryDb } from "../../apps/api/src/db/testing";
import { canvasTarget, registerCanvasRoutes } from "./routes";
import { STORAGE_NAME } from "../../apps/api/src/plugins/storage";

function memoryStorage(): PluginStorage {
  const data = new Map<string, unknown>();
  // Names are checked as the host checks them.
  const key = (collection: string, id: string) => {
    for (const name of [collection, id]) if (!STORAGE_NAME.test(name)) throw new Error(`Not a storage name: ${name}`);
    return `${collection}/${id}`;
  };
  return {
    async get(collection, id) {
      return structuredClone(data.get(key(collection, id)) ?? null);
    },
    async put(collection, id, value) {
      data.set(key(collection, id), structuredClone(value));
    },
    async delete(collection, id) {
      data.delete(key(collection, id));
    },
    async list(collection) {
      return [...data].filter(([k]) => k.startsWith(`${collection}/`)).map(([k, value]) => ({ key: k.slice(collection.length + 1), value }));
    },
  };
}

/** Storage that refuses what the host refuses: a value over 256 KB. */
function limitedStorage(): PluginStorage & { keys(): string[] } {
  const inner = memoryStorage();
  const keys = new Set<string>();
  return {
    ...inner,
    async put(collection, id, value) {
      if (Buffer.byteLength(JSON.stringify(value ?? null)) > 256 * 1024) throw new Error("A stored value can be at most 256 KB");
      keys.add(`${collection}/${id}`);
      await inner.put(collection, id, value);
    },
    async delete(collection, id) {
      keys.delete(`${collection}/${id}`);
      await inner.delete(collection, id);
    },
    keys: () => [...keys],
  };
}

/** A screen of `rows` list items, about 100 bytes each. */
function bigScreen(rows: number) {
  const row = (i: number) => ({ type: "text" as const, text: `Row ${i} · a workstream title — queued`, color: "#e8eaee" });
  const lists = Math.ceil(rows / 400);
  return { type: "box" as const, children: Array.from({ length: lists }, (_, list) => ({ type: "box" as const, role: "list" as const, children: Array.from({ length: Math.min(400, rows - list * 400) }, (_, i) => row(list * 400 + i)) })) };
}

const app: CanvasOp[] = [
  { op: "room.add", id: "app", title: "Application", role: "app" },
  { op: "frame.add", id: "home", room: "app", name: "Home", heading: "Welcome", action: "Sign in", next: "signin" },
  { op: "frame.add", id: "signin", room: "app", name: "Sign in", action: "Continue" },
];

test("frames link forward within a batch and are placed in a row when no position is given", () => {
  const doc = applyOps(emptyCanvas("p1"), app, "user");
  assert.deepEqual(doc.rooms.map((room) => [room.id, room.role, room.current]), [["app", "app", true]]);
  const [home, signin] = doc.frames;
  assert.equal(home!.next, "signin");
  assert.equal(signin!.y, home!.y);
  assert.ok(signin!.x > home!.x);
  assert.equal(home!.kind, "screen");
});

test("a batch naming something missing is refused whole", () => {
  const doc = applyOps(emptyCanvas("p1"), app, "user");
  assert.throws(
    () => applyOps(doc, [{ op: "frame.update", frame: "home", heading: "Hi" }, { op: "frame.remove", frame: "nope" }], "user"),
    (err) => err instanceof CanvasError && /no frame "nope"/.test(err.message),
  );
  assert.throws(() => applyOps(doc, [{ op: "frame.update", frame: "home", next: "ghost" }], "user"), /not on the canvas/);
  assert.equal(doc.frames[0]!.heading, "Welcome", "the original is untouched");
});

test("directions for one feature are lettered, the first is current, and one can be made current", () => {
  let doc = applyOps(emptyCanvas("p1"), [
    { op: "room.add", id: "a", title: "Quick invite", feature: "Team onboarding" },
    { op: "room.add", id: "b", title: "Roles first", feature: "Team onboarding" },
  ], "agent");
  assert.deepEqual(doc.rooms.map((room) => roomStamp(doc.rooms, room)), ["A", "B"]);
  assert.deepEqual(doc.rooms.map((room) => room.current), [true, false]);
  doc = applyOps(doc, [{ op: "room.current", room: "b" }], "user");
  assert.deepEqual(doc.rooms.map((room) => room.current), [false, true]);
});

test("combining copies frames into a new direction and keeps only the links between the copies", () => {
  let doc = applyOps(emptyCanvas("p1"), [
    ...app,
    { op: "room.add", id: "b", title: "Roles first", feature: "Onboarding" },
    { op: "frame.add", id: "roles", room: "b", name: "Set access", next: "done" },
    { op: "frame.add", id: "done", room: "b", name: "Ready" },
  ], "user");
  doc = applyOps(doc, [{ op: "rooms.combine", id: "mix", title: "Best of both", frames: ["home", "signin", "roles"] }], "user");
  const copies = doc.frames.filter((frame) => frame.room === "mix");
  assert.equal(copies.length, 3);
  const home = copies.find((frame) => frame.name === "Home")!;
  const signin = copies.find((frame) => frame.name === "Sign in")!;
  assert.equal(home.next, signin.id, "the link between copied frames follows the copy");
  assert.equal(copies.find((frame) => frame.name === "Set access")!.next, null, "a link to a frame left behind is dropped");
  assert.equal(doc.rooms.find((room) => room.id === "mix")!.feature, "Best of both");
});

test("merging a direction adds its frames to the app room and makes it current", () => {
  let doc = applyOps(emptyCanvas("p1"), [
    ...app,
    { op: "room.add", id: "a", title: "Quick invite", feature: "Invites" },
    { op: "room.add", id: "b", title: "Roles first", feature: "Invites" },
    { op: "frame.add", id: "invite", room: "b", name: "Invite", next: "sent" },
    { op: "frame.add", id: "sent", room: "b", name: "Sent" },
  ], "user");
  doc = applyOps(doc, [{ op: "room.merge", room: "b" }], "user");
  const added = doc.frames.filter((frame) => frame.room === "app" && frame.name !== "Home" && frame.name !== "Sign in");
  assert.deepEqual(added.map((frame) => frame.name), ["Invite", "Sent"]);
  assert.equal(added[0]!.next, added[1]!.id);
  const b = doc.rooms.find((room) => room.id === "b")!;
  assert.equal(b.merged, true);
  assert.equal(b.current, true);
  const appTop = Math.max(...doc.frames.filter((frame) => frame.room === "app").map((frame) => frame.y));
  const bTop = Math.min(...doc.frames.filter((frame) => frame.room === "b").map((frame) => frame.y));
  assert.ok(bTop > appTop, "rooms below the app move down to make space");
});

test("removing a frame or a room unlinks what pointed at it", () => {
  let doc = applyOps(emptyCanvas("p1"), app, "user");
  doc = applyOps(doc, [{ op: "frame.remove", frame: "signin" }], "user");
  assert.equal(doc.frames[0]!.next, null);
  doc = applyOps(doc, [{ op: "room.remove", room: "app" }], "user");
  assert.deepEqual([doc.rooms.length, doc.frames.length], [0, 0]);
});

test("the agent applies directly only inside its own open proposals", () => {
  const base = applyOps(emptyCanvas("p1"), app, "user");
  const shotgun: CanvasOp[] = [
    { op: "room.add", id: "a", title: "Quick invite", feature: "Invites" },
    { op: "frame.add", id: "a1", room: "a", name: "Invite", next: "a2" },
    { op: "frame.add", id: "a2", room: "a", name: "Sent" },
  ];
  assert.equal(agentAppliesDirectly(base, shotgun), true);
  assert.equal(agentAppliesDirectly(base, [{ op: "frame.update", frame: "home", heading: "Hi" }]), false, "the app room needs review");
  assert.equal(agentAppliesDirectly(base, [{ op: "room.add", title: "No id" }]), false);
  const proposed = applyOps(base, [...shotgun, { op: "room.add", id: "b", title: "Roles first", feature: "Invites" }], "agent");
  // `a` is current (first direction), so it is the user's to change now; `b` is still the agent's.
  assert.equal(agentAppliesDirectly(proposed, [{ op: "frame.update", frame: "a1", heading: "x" }]), false);
  assert.equal(agentAppliesDirectly(proposed, [{ op: "frame.add", id: "b1", room: "b", name: "Roles" }]), true);
  assert.equal(agentAppliesDirectly(proposed, [{ op: "frame.add", id: "b1", room: "b", name: "Roles", next: "home" }]), false, "linking into the app needs review");
});

test("the frame after the last one wraps to a new row", () => {
  const frames = Array.from({ length: 4 }, (_, i) => ({ ...applyOps(emptyCanvas("p"), app, "user").frames[0]!, id: `f${i}`, x: 60 + i * 255, y: 120 }));
  const slot = nextSlot(frames, "app");
  assert.deepEqual(slot, { x: 60, y: 383 });
});

/** Whether any two frames are drawn over each other, as the Canvas view draws them. */
function overlapping(frames: CanvasFrame[]): string[] {
  const found: string[] = [];
  frames.forEach((a, i) => frames.slice(i + 1).forEach((b) => {
    const [sa, sb] = [frameSize(a), frameSize(b)];
    if (a.x < b.x + sb.width && b.x < a.x + sa.width && a.y < b.y + sb.height && b.y < a.y + sa.height) found.push(`${a.id}/${b.id}`);
  }));
  return found;
}

const page = (height = 860) => ({ type: "box" as const, width: 1320, height, children: [{ type: "text" as const, text: "Hi" }] });

test("an agent's proposals sent to one spot are set side by side, not on top of each other", () => {
  // What the design agent sent for #683: every proposal of every round at the same x,y.
  const rounds: CanvasOp[] = [1, 2, 3].flatMap((round) => [
    { op: "room.add", id: `round_${round}`, title: `Round ${round}`, feature: "Widgets" } as CanvasOp,
    ...[1, 2, 3, 4].map((n): CanvasOp => ({ op: "frame.add", id: `r${round}p${n}`, room: `round_${round}`, name: `Proposal ${n}`, x: 0, y: 0, design: page() })),
  ]);
  const doc = applyOps(emptyCanvas("p"), rounds, "agent");
  assert.deepEqual(overlapping(doc.frames), []);
  assert.ok(doc.frames.every((frame) => frame.y === 0), "each stays on the row it was put on");
});

test("the agent places frames freely; only one that would land on another moves, just clear of it", () => {
  const doc = applyOps(emptyCanvas("p"), [
    { op: "room.add", id: "round_1", title: "Round 1" },
    { op: "frame.add", id: "a", room: "round_1", name: "A", x: 900, y: 40, design: page() },
    { op: "frame.add", id: "b", room: "round_1", name: "B", x: 100, y: 700, design: page() },
    { op: "frame.add", id: "c", room: "round_1", name: "C", x: 950, y: 60, design: page() },
  ], "agent");
  const at = (id: string) => doc.frames.find((frame) => frame.id === id)!;
  assert.deepEqual([at("a").x, at("a").y], [900, 40]);
  assert.deepEqual([at("b").x, at("b").y], [100, 700]);
  assert.deepEqual([at("c").x, at("c").y], [900 + FRAME_WIDTH + FRAME_GAP, 60]);
  // Moving one onto another moves it clear too.
  const moved = applyOps(doc, [{ op: "frame.update", frame: "b", x: 900, y: 40 }], "agent");
  assert.deepEqual(overlapping(moved.frames), []);
});

test("the user's own drop is kept where they put it", () => {
  const doc = applyOps(emptyCanvas("p"), app, "user");
  const dropped = applyOps(doc, [{ op: "frame.update", frame: "signin", x: doc.frames[0]!.x, y: doc.frames[0]!.y }], "user");
  assert.deepEqual([dropped.frames[1]!.x, dropped.frames[1]!.y], [doc.frames[0]!.x, doc.frames[0]!.y]);
});

test("a frame is as tall on the canvas as its design at the view's width", () => {
  assert.deepEqual(frameSize({ kind: "design", design: designRoot(page(860)) }), { width: FRAME_WIDTH, height: FRAME_HEIGHT });
  assert.equal(frameSize({ kind: "design", design: designRoot(page(2640)) }).height, 26 + 480);
  assert.equal(frameSize({ kind: "screen", design: null }).height, FRAME_HEIGHT);
  // A long page added after a tall one in the same row does not cover the row below.
  const doc = applyOps(emptyCanvas("p"), [
    { op: "room.add", id: "r", title: "R" },
    { op: "frame.add", id: "long", room: "r", name: "Long", x: 0, y: 0, design: page(2640) },
    { op: "frame.add", id: "under", room: "r", name: "Under", x: 0, y: 263, design: page() },
  ], "agent");
  assert.deepEqual(overlapping(doc.frames), []);
});

test("a change is described in a line", () => {
  const doc = applyOps(emptyCanvas("p1"), app, "user");
  assert.equal(describeOps(doc, [{ op: "frame.update", frame: "home", heading: "x" }]), "Edited Home");
});

test("the store keeps versions, restores as a new version and announces each change", async () => {
  const changed: string[] = [];
  const store = new CanvasStore(memoryStorage(), (id) => changed.push(id), () => "2026-11-21T10:00:00.000Z");
  await store.apply("p1", app, "user", "Mapped the app");
  await store.apply("p1", [{ op: "frame.update", frame: "home", heading: "Hello" }], "user");
  assert.deepEqual((await store.history("p1")).map((version) => [version.revision, version.title]), [
    [0, "Empty canvas"],
    [1, "Mapped the app"],
    [2, "Edited Home"],
  ]);
  const restored = await store.restore("p1", 1);
  assert.equal(restored.revision, 3);
  assert.equal(restored.frames.find((frame) => frame.id === "home")!.heading, "Welcome");
  assert.equal(changed.length, 3);
  await assert.rejects(store.restore("p1", 99), /no longer kept/);
});

test("an agent change outside its proposals waits, goes stale after an edit, and applies after a refresh", async () => {
  const store = new CanvasStore(memoryStorage());
  await store.apply("p1", app, "user");
  const outcome = await store.apply("p1", [{ op: "frame.update", frame: "home", heading: "Agent heading" }], "agent", "Sharper heading");
  assert.equal(outcome.state, "pending");
  const waiting = await store.read("p1");
  assert.equal(waiting.frames[0]!.heading, "Welcome", "nothing changed yet");
  assert.equal((await store.preview(waiting))!.frames[0]!.heading, "Agent heading");

  await store.apply("p1", [{ op: "frame.update", frame: "signin", note: "Check copy" }], "user");
  await assert.rejects(store.decide("p1", "accept"), (err) => err instanceof StaleChangeError);
  await store.decide("p1", "refresh");
  const accepted = await store.decide("p1", "accept");
  assert.equal(accepted.frames[0]!.heading, "Agent heading");
  assert.equal(accepted.pending, null);
  const last = (await store.history("p1")).at(-1)!;
  assert.deepEqual([last.author, last.title], ["agent", "Sharper heading · accepted"]);
  await assert.rejects(store.decide("p1", "dismiss"), /no agent change/);
});

test("a user's draft collects direct edits, previews them, and is committed or discarded as one change", async () => {
  const store = new CanvasStore(memoryStorage());
  await store.apply("p1", app, "user");
  const before = (await store.read("p1")).revision;
  const first = await store.apply("p1", [{ op: "frame.update", frame: "home", heading: "Draft heading" }], "user", "Edited heading", true);
  assert.equal(first.state, "pending");
  await store.apply("p1", [{ op: "frame.update", frame: "signin", note: "Draft note" }], "user", "Added note", true);
  const waiting = await store.read("p1");
  assert.equal(waiting.revision, before, "a draft is not a version");
  assert.deepEqual([waiting.pending!.author, waiting.pending!.ops.length, waiting.pending!.summary], ["user", 2, "Edited heading; Added note"]);
  assert.equal((await store.preview(waiting))!.frames[0]!.heading, "Draft heading");
  await assert.rejects(store.apply("p1", [{ op: "frame.update", frame: "home", note: "x" }], "agent"), /draft is waiting/);

  const committed = await store.decide("p1", "accept");
  assert.equal(committed.frames[0]!.heading, "Draft heading");
  assert.deepEqual([(await store.history("p1")).at(-1)!.author, (await store.history("p1")).at(-1)!.title], ["user", "Edited heading; Added note · committed"]);

  await store.apply("p1", [{ op: "frame.update", frame: "home", heading: "Thrown away" }], "user", undefined, true);
  assert.equal((await store.decide("p1", "dismiss")).pending, null);
  assert.equal((await store.read("p1")).frames[0]!.heading, "Draft heading");
});

test("an agent batch that would not apply is refused rather than kept", async () => {
  const store = new CanvasStore(memoryStorage());
  await assert.rejects(store.apply("p1", [{ op: "frame.update", frame: "ghost", heading: "x" }], "agent"), /no frame "ghost"/);
  assert.equal((await store.read("p1")).pending, null);
});

test("the tools read and change the same document, answering with a state the agent can act on", async () => {
  const store = new CanvasStore(memoryStorage());
  const [read, apply] = canvasTools(() => store, noRenderer);
  const context = { projectId: "p1", role: "canvas", workstreamId: null, storage: memoryStorage(), log() {} };
  assert.deepEqual(await apply!.handler({ title: "Directions", ops: [{ op: "room.add", id: "a", title: "A", feature: "F" }, { op: "frame.add", id: "a1", room: "a", name: "One", html: "<p>x</p>".repeat(400) }] }, context), { state: "applied", revision: 1 });
  const shown = (await read!.handler({}, context)) as ReturnType<typeof readable>;
  assert.equal(shown.frames[0]!.kind, "html");
  assert.match(shown.frames[0]!.html, /characters; send the whole page/);
  const pending = (await apply!.handler({ ops: [{ op: "room.current", room: "a" }] }, context)) as { state: string };
  assert.equal(pending.state, "pending");
  assert.match(String(((await apply!.handler({ ops: [{ op: "nope" }] }, context)) as { error: string }).error), /not valid/);
  assert.match(String(((await apply!.handler({ ops: [{ op: "frame.remove", frame: "zz" }] }, context)) as { error: string }).error), /no frame/);
});

const noRenderer: ScreenRenderer = async () => {
  throw new Error("No screenshot command");
};
const toolContext = { projectId: "p1", role: "canvas", workstreamId: null, storage: memoryStorage(), log() {} };

test("the canvas tools and instructions belong to the canvas agent alone", () => {
  assert.equal(AGENT_INSTRUCTIONS.role, "canvas");
  for (const tool of canvasTools(() => new CanvasStore(memoryStorage()), noRenderer)) assert.deepEqual(tool.roles, ["canvas"], tool.id);
});

test("waiting agent changes on the same revision accumulate, so several rendered screens are applied together", async () => {
  const store = new CanvasStore(memoryStorage());
  await store.apply("p1", app, "user");
  await store.apply("p1", [{ op: "frame.update", frame: "home", heading: "One" }], "agent", "First");
  await store.apply("p1", [{ op: "frame.update", frame: "signin", heading: "Two" }], "agent", "Second");
  const waiting = await store.read("p1");
  assert.equal(waiting.pending!.ops.length, 2);
  assert.equal(waiting.pending!.summary, "First; Second");
  const accepted = await store.decide("p1", "accept");
  assert.deepEqual(accepted.frames.map((frame) => frame.heading), ["One", "Two"]);
});

test("capture renders a screen as a reference file for the agent and never changes the canvas", async () => {
  const store = new CanvasStore(memoryStorage());
  await store.apply("p1", app, "user");
  const before = await store.read("p1");
  const png = Buffer.from("89504e470d0a1a0a", "hex");
  const asked: string[] = [];
  const capture = canvasTools(() => store, async (projectId, screen) => {
    asked.push(`${projectId}:${screen}`);
    return png;
  }).find((tool) => tool.id === "capture")!;

  const result = (await capture.handler({ screen: "Engineering · All Work" }, toolContext)) as { screen: string; files: { name: string; mime: string; data: string }[] };
  assert.deepEqual(asked, ["p1:Engineering · All Work"]);
  assert.equal(result.screen, "Engineering · All Work");
  assert.deepEqual(result.files, [{ name: "engineering-all-work.png", mime: "image/png", data: png.toString("base64") }]);
  const after = await store.read("p1");
  assert.equal(after.revision, before.revision, "nothing is applied");
  assert.equal(after.pending, null, "nothing waits for review");

  assert.match(String(((await capture.handler({}, toolContext)) as { error: string }).error), /not valid/);
  const failing = canvasTools(() => store, noRenderer).find((tool) => tool.id === "capture")!;
  assert.deepEqual(await failing.handler({ screen: "x" }, toolContext), { error: "No screenshot command" });
});

test("a render that outlasts the call is collected by calling again with the same screen", async () => {
  const store = new CanvasStore(memoryStorage());
  let finish!: (png: Buffer) => void;
  let renders = 0;
  const capture = canvasTools(() => store, () => {
    renders++;
    return new Promise<Buffer>((resolve) => (finish = resolve));
  }).find((tool) => tool.id === "capture")!;
  const waiting = capture.handler({ screen: "home" }, toolContext);
  const again = capture.handler({ screen: "home" }, toolContext);
  finish(Buffer.from("png"));
  assert.deepEqual([(await waiting as { screen: string }).screen, (await again as { screen: string }).screen], ["home", "home"]);
  await capture.handler({ screen: "home" }, toolContext);
  assert.equal(renders, 1, "the kept render is reused rather than captured again");
});

test("the agent rebuilds app screens from elements: screenshots and HTML pages are refused in the app room", () => {
  const doc = applyOps(emptyCanvas("p1"), app, "user");
  assert.throws(() => applyOps(doc, [{ op: "frame.add", id: "shot", room: "app", name: "Shot", kind: "image", image: "data:image/png;base64,AA" }], "agent"), /design frame/);
  assert.throws(() => applyOps(doc, [{ op: "frame.update", frame: "home", kind: "html", html: "<p>" }], "agent"), /design frame/);
  assert.doesNotThrow(() => applyOps(doc, [{ op: "frame.update", frame: "home", kind: "design", design: { type: "box" } }], "agent"));
  const proposal = applyOps(doc, [{ op: "room.add", id: "dir", title: "Direction" }], "agent");
  assert.doesNotThrow(() => applyOps(proposal, [{ op: "frame.add", room: "dir", name: "Mood", kind: "image", image: "https://example.com/a.png" }], "agent"), "proposals may hold images");
  assert.doesNotThrow(() => applyOps(doc, [{ op: "frame.add", room: "app", name: "Mine", kind: "image", image: "https://example.com/a.png" }], "user"), "the user's own edits are theirs");
});

test("the instructions finish the whole job before handing back", () => {
  assert.match(AGENT_INSTRUCTIONS.instructions, /Finish what was asked: map every screen/);
  assert.match(AGENT_INSTRUCTIONS.instructions, /never stop after the first screen/);
});

test("the instructions rebuild the app from elements and report gaps rather than placing screenshots", () => {
  assert.match(AGENT_INSTRUCTIONS.instructions, /never put a screenshot or HTML page in it/);
  assert.match(AGENT_INSTRUCTIONS.instructions, /Gap:/);
  assert.match(AGENT_INSTRUCTIONS.instructions, /next to the frame it opens/);
  assert.ok(AGENT_INSTRUCTIONS.instructions.length <= AGENT_INSTRUCTIONS_MAX, `the host refuses instructions over ${AGENT_INSTRUCTIONS_MAX} characters`);
});

const screen = {
  type: "box",
  layout: "column",
  padding: 24,
  gap: 16,
  fill: "background",
  children: [
    { id: "title", type: "text", text: "Sign in", textStyle: "title" },
    { type: "box", role: "button", padding: [12, 20], fill: "primary", radius: 8, children: [{ type: "text", text: "Continue", color: "onPrimary" }] },
  ],
};

test("a design frame keeps its screen as elements, each with an id, at the screen size", () => {
  const doc = applyOps(emptyCanvas("p1"), [...app.slice(0, 1), { op: "frame.add", id: "d", room: "app", name: "Sign in", design: screen as never }], "user");
  const frame = doc.frames[0]!;
  assert.equal(frame.kind, "design");
  assert.equal(frame.design!.width, 1280);
  assert.equal(frame.design!.height, 960);
  const button = frame.design!.children![1]!;
  assert.equal(button.id, "button_1");
  assert.equal(button.children![0]!.id, "text_1");
  assert.equal(frame.design!.id, "box_1");
});

test("elements are added, changed, moved and removed one at a time", () => {
  let doc = applyOps(emptyCanvas("p1"), [app[0]!, { op: "frame.add", id: "d", room: "app", name: "Sign in", design: screen as never }], "user");
  doc = applyOps(doc, [
    { op: "node.add", frame: "d", parent: "box_1", index: 1, node: { type: "box", role: "input", stroke: "border", children: [{ type: "text", text: "Email", color: "muted" }] } },
    { op: "node.update", frame: "d", node: "title", set: { text: "Welcome back", textStyle: null, fontSize: 32 } },
    { op: "node.move", frame: "d", node: "button_1", parent: "box_1", index: 0 },
  ], "user");
  const root = doc.frames[0]!.design!;
  assert.deepEqual(root.children!.map((node) => node.id), ["button_1", "title", "input_1"]);
  const title = root.children![1]!;
  assert.equal(title.text, "Welcome back");
  assert.equal(title.fontSize, 32);
  assert.equal("textStyle" in title, false, "null clears a property");
  assert.equal(root.children![2]!.children![0]!.id, "text_2", "added ids do not collide");
  doc = applyOps(doc, [{ op: "node.remove", frame: "d", node: "input_1" }], "user");
  assert.equal(doc.frames[0]!.design!.children!.length, 2);
  assert.match(describeOps(doc, [{ op: "node.update", frame: "d", node: "title", set: { text: "x" } }]), /Edited title on Sign in/);
});

test("element changes that make no sense are refused with a sentence", () => {
  const doc = applyOps(emptyCanvas("p1"), [app[0]!, { op: "frame.add", id: "d", room: "app", name: "Sign in", design: screen as never }, app[2]!], "user");
  assert.throws(() => applyOps(doc, [{ op: "node.add", frame: "d", parent: "title", node: { type: "text", text: "x" } }], "user"), /go into a box; "title" is a text/);
  assert.throws(() => applyOps(doc, [{ op: "node.move", frame: "d", node: "box_1", parent: "button_1" }], "user"), /cannot be moved/);
  assert.throws(() => applyOps(doc, [{ op: "node.move", frame: "d", node: "button_1", parent: "title" }], "user"), /go into a box/);
  assert.throws(() => applyOps(doc, [{ op: "node.remove", frame: "d", node: "box_1" }], "user"), /cannot be removed/);
  assert.throws(() => applyOps(doc, [{ op: "node.update", frame: "d", node: "ghost", set: { text: "x" } }], "user"), /no element "ghost"/);
  assert.throws(() => applyOps(doc, [{ op: "node.update", frame: "signin", node: "x", set: {} }], "user"), /not a design frame/);
  assert.throws(() => applyOps(doc, [{ op: "node.add", frame: "d", parent: "box_1", node: { id: "title", type: "text" } }], "user"), /used twice/);
  assert.throws(() => CanvasOp.parse({ op: "node.update", frame: "d", node: "title", set: { fill: "url(x)" } }), /token name or a hex/);
  assert.throws(() => CanvasOp.parse({ op: "node.update", frame: "d", node: "title", set: { bogus: 1 } }));
});

test("an agent edits elements of its own proposals at once and waits on anything else", () => {
  const doc = applyOps(emptyCanvas("p1"), [
    app[0]!,
    { op: "frame.add", id: "d", room: "app", name: "Sign in", design: screen as never },
    { op: "room.add", id: "a", title: "A", feature: "F" },
    { op: "room.add", id: "b", title: "B", feature: "F" },
    { op: "frame.add", id: "b1", room: "b", name: "One", design: screen as never },
  ], "agent");
  assert.equal(agentAppliesDirectly(doc, [{ op: "node.update", frame: "b1", node: "title", set: { text: "x" } }]), true);
  assert.equal(agentAppliesDirectly(doc, [{ op: "node.update", frame: "d", node: "title", set: { text: "x" } }]), false);
});

test("the read tool tells the agent the design tokens", () => {
  const shown = readable(emptyCanvas("p1"));
  assert.equal(shown.tokens.colors.primary.startsWith("#"), true);
  assert.equal(shown.tokens.grid, 4);
});

test("a canvas of rebuilt screens larger than one stored value is kept in parts, with every version", async () => {
  const storage = limitedStorage();
  const store = new CanvasStore(storage);
  await store.apply("p1", [{ op: "room.add", id: "app", title: "App", role: "app" }], "user");
  for (let i = 0; i < 4; i++) {
    await store.apply("p1", [{ op: "frame.add", id: `s${i}`, room: "app", name: `Screen ${i}`, kind: "design", design: bigScreen(1200) }], "user");
  }
  const doc = await store.read("p1");
  assert.equal(doc.frames.length, 4);
  assert.ok(JSON.stringify(doc).length > 256 * 1024, "the canvas is larger than one stored value");
  const history = await store.history("p1");
  assert.deepEqual(history.map((entry) => Object.keys(entry).sort()), history.map(() => ["at", "author", "revision", "title"]));
  const second = await store.version("p1", history.at(-2)!.revision);
  assert.equal(second!.frames.length, 3);
  await store.apply("p1", [{ op: "frame.remove", frame: "s0" }, { op: "frame.remove", frame: "s1" }, { op: "frame.remove", frame: "s2" }], "user");
  assert.equal((await store.read("p1")).frames.length, 1);
  assert.ok(!storage.keys().includes("canvas/p1.part3"), "parts a smaller document no longer needs are removed");
  const restored = await store.restore("p1", second!.revision);
  assert.equal(restored.frames.length, 3);
});

test("history kept as one list of whole versions still reads, and moves to one value per version on the next change", async () => {
  const storage = memoryStorage();
  const doc = applyOps(emptyCanvas("p1"), app, "user");
  await storage.put("canvas", "p1", { ...doc, revision: 1 });
  await storage.put("history", "p1", [{ revision: 1, title: "Old", author: "user", at: "2026-01-01T00:00:00.000Z", rooms: doc.rooms, frames: doc.frames }]);
  const store = new CanvasStore(storage);
  assert.equal((await store.version("p1", 1))!.frames.length, 2);
  await store.apply("p1", [{ op: "frame.remove", frame: "signin" }], "user");
  assert.deepEqual((await store.history("p1")).map((entry) => entry.title), ["Old", 'Removed Sign in']);
  assert.equal((await storage.get("history", "p1") as object[]).some((entry) => "frames" in entry), false);
  assert.equal((await store.version("p1", 1))!.frames.length, 2);
});

test("the canvas opens only the project's canvas-kind agent conversation, never the breakout it once ran in", async (t) => {
  const db = await openMemoryDb();
  const app = Fastify({ logger: false });
  const store = new CanvasStore(memoryStorage());
  registerCanvasRoutes(app, db, () => store);
  t.after(async () => { await app.close(); await db.close(); });
  await db.rows(`insert into projects (id, name, slug) values ('p1', 'One', 'one')`);
  const linked = async () => (await app.inject({ method: "GET", url: "/api/canvas/p1" })).json().links.conversationId;

  // The design agent began as a PM breakout. Opened as the canvas chat, its
  // history 404s and a harness choice is refused, so it is not offered.
  await db.rows(`insert into planning_conversations (id, project_id, title, kind) values ('pconv_breakout', 'p1', 'Design canvas', 'breakout')`);
  assert.equal(await linked(), null, "the client starts the canvas conversation instead");

  await db.rows(`insert into planning_conversations (id, project_id, title, kind) values ('pconv_canvas', 'p1', 'Design canvas', 'canvas')`);
  assert.equal(await linked(), "pconv_canvas");
});

test("a design ticket's isolated canvas takes the agent's rounds at once and never holds or merges into the app", async () => {
  const store = new CanvasStore(memoryStorage());
  const key = ticketCanvasKey("p1", "task_d");
  const round = (n: number): CanvasOp[] => [
    { op: "room.add", id: `round_${n}`, title: `Round ${n}`, feature: "Ticket detail" },
    { op: "frame.add", id: `r${n}p1`, room: `round_${n}`, name: "Split" },
    { op: "frame.add", id: `r${n}p2`, room: `round_${n}`, name: "Tabs" },
  ];
  assert.equal((await store.apply(key, round(1), "agent", "Round 1", false, true)).state, "applied");
  // Round 1 is current (the first of its feature), yet the agent's edits still apply.
  assert.equal((await store.apply(key, [{ op: "frame.update", frame: "r1p1", detail: "Two panes" }], "agent", undefined, false, true)).state, "applied");
  assert.equal((await store.apply(key, round(2), "agent", "Round 2", false, true)).state, "applied");
  const rounds = roundsOf(await store.read(key));
  assert.deepEqual(rounds.map((r) => [r.number, r.proposals.map((u) => u.key)]), [[1, ["r1p1", "r1p2"]], [2, ["r2p1", "r2p2"]]]);
  await assert.rejects(store.apply(key, [{ op: "room.add", id: "app", title: "Application", role: "app" }], "agent", undefined, false, true), /no app room/);
  await assert.rejects(store.apply(key, [{ op: "room.merge", room: "round_1" }], "user", undefined, false, true), /design gate/);
  assert.equal((await store.read("p1")).revision, 0, "the application canvas is unchanged");
  assert.equal(canvasProject(key), "p1");
});

test("a ticket's view is the one it was picked up for, else the app frame its design context names", () => {
  const doc = applyOps(emptyCanvas("p1"), [...app, { op: "frame.add", id: "detail", room: "app", name: "Ticket detail" }], "user");
  const frames = doc.frames;
  assert.equal(ticketView(frames, { view: "signin", chosen: null, approved: null, pickedAt: "" }, ["Ticket detail"])?.id, "signin");
  assert.equal(ticketView(frames, { view: "gone", chosen: null, approved: null, pickedAt: "" }, ["/ticket-detail"])?.id, "detail");
  assert.equal(ticketView(frames, null, ["Redesign the ticket detail page"])?.id, "detail");
  assert.equal(ticketView(frames, null, ["Billing"]), null);
});

test("a design ticket's sub-agent reads and changes its isolated canvas through the same tools", async () => {
  const store = new CanvasStore(memoryStorage());
  await store.apply("p1", app, "user");
  const target = async (context: { projectId: string; conversationId?: string | null }) =>
    context.conversationId === "pconv_t"
      ? { key: ticketCanvasKey(context.projectId, "task_d"), ticket: { id: "task_d", title: "Redesign ticket detail" } }
      : { key: context.projectId, ticket: null };
  const [read, apply] = canvasTools(() => store, noRenderer, () => {}, Date.now, target);
  const context = { ...toolContext, conversationId: "pconv_t" };
  assert.deepEqual(
    await apply!.handler({ ops: [{ op: "room.add", id: "round_1", title: "Round 1" }, { op: "frame.add", id: "p1", room: "round_1", name: "Split" }] }, context),
    { state: "applied", revision: 1 },
  );
  const shown = (await read!.handler({}, context)) as ReturnType<typeof readable>;
  assert.equal(shown.ticket?.id, "task_d");
  assert.deepEqual(shown.rounds, [{ room: "round_1", number: 1, proposals: [{ proposal: "p1", frames: ["p1"] }] }]);
  assert.match(String(((await apply!.handler({ ops: [{ op: "room.merge", room: "round_1" }] }, context)) as { error: string }).error), /design gate/);
  const project = (await read!.handler({}, toolContext)) as ReturnType<typeof readable>;
  assert.equal(project.ticket, undefined);
  assert.deepEqual(project.frames.map((f) => f.id), ["home", "signin"], "the project's canvas is untouched");
  assert.match(String(shown.ticket?.note), /Round N/);
});

test("design tickets are listed on the canvas, picked up for a view, and a proposal is chosen", async (t) => {
  const db = await openMemoryDb();
  const server = Fastify({ logger: false });
  const store = new CanvasStore(memoryStorage());
  registerCanvasRoutes(server, db, () => store);
  // The core's planning route, as the canvas calls it.
  const opened: unknown[] = [];
  server.post("/api/projects/:projectId/planning/canvas", async (req) => {
    opened.push(req.body);
    return { ok: true, conversation: { id: "pconv_t" } };
  });
  t.after(async () => { await server.close(); await db.close(); });
  await db.rows(`insert into projects (id, name, slug) values ('p1', 'One', 'one')`);
  await db.rows(`insert into project_tasks (id, project_id, title, kind, status) values ('task_f', 'p1', 'Ticket detail v2', 'feature', 'backlog')`);
  await db.rows(`insert into project_tasks (id, project_id, title, kind, status, design_for_task_id) values ('task_d', 'p1', 'Redesign ticket detail', 'design', 'backlog', 'task_f')`);
  await db.rows(`insert into project_tasks (id, project_id, title, kind, status) values ('task_old', 'p1', 'Old design', 'design', 'done')`);
  await store.apply("p1", [...app, { op: "frame.add", id: "detail", room: "app", name: "Inbox" }], "user");
  const list = async () => (await server.inject({ method: "GET", url: "/api/canvas/p1" })).json().tickets;

  const [listed] = await list();
  assert.equal((await list()).length, 1, "done tickets are not offered");
  assert.equal(listed.title, "Redesign ticket detail");
  assert.equal(listed.feature, "Ticket detail v2");
  assert.equal(listed.picked, false);
  assert.equal(listed.view, null);

  const refused = await server.inject({ method: "POST", url: "/api/canvas/p1/tickets/task_d/pickup", payload: { view: "nope" } });
  assert.equal(refused.statusCode, 400);
  const picked = await server.inject({ method: "POST", url: "/api/canvas/p1/tickets/task_d/pickup", payload: { view: "detail" } });
  assert.deepEqual(picked.json(), { ok: true, conversationId: "pconv_t", firstPickup: true });
  assert.deepEqual(opened, [{ title: "Design: Redesign ticket detail", designTaskId: "task_d" }]);

  const edited = await server.inject({ method: "POST", url: "/api/canvas/p1/tickets/task_d/ops", payload: { ops: [{ op: "room.add", id: "round_1", title: "Round 1" }, { op: "frame.add", id: "r1p1", room: "round_1", name: "Split" }, { op: "frame.add", id: "r1p2", room: "round_1", name: "Tabs" }] } });
  assert.equal(edited.statusCode, 200);
  assert.equal((await server.inject({ method: "POST", url: "/api/canvas/p1/tickets/task_d/ops", payload: { ops: [{ op: "room.merge", room: "round_1" }] } })).statusCode, 400);
  const [after] = await list();
  assert.deepEqual([after.picked, after.view, after.viewName, after.rounds, after.proposals], [true, "detail", "Inbox", 1, 2]);

  const page = (await server.inject({ method: "GET", url: "/api/canvas/p1/tickets/task_d" })).json();
  assert.deepEqual(page.canvas.frames.map((f: { id: string }) => f.id), ["r1p1", "r1p2"]);
  assert.equal(page.ticket.id, "task_d");

  assert.equal((await server.inject({ method: "POST", url: "/api/canvas/p1/tickets/task_d/choose", payload: { frame: "zz" } })).statusCode, 400);
  const chosen = await server.inject({ method: "POST", url: "/api/canvas/p1/tickets/task_d/choose", payload: { frame: "r1p2" } });
  assert.equal(chosen.json().link.chosen, "r1p2");
  assert.equal((await list())[0].chosen, "r1p2");
  assert.equal((await server.inject({ method: "GET", url: "/api/canvas/p1/tickets/task_old_missing" })).statusCode, 404);
});

test("a design ticket's sub-agent is grounded in the app screens the ticket affects and can read any other", async (t) => {
  const db = await openMemoryDb();
  const server = Fastify({ logger: false });
  const store = new CanvasStore(memoryStorage());
  registerCanvasRoutes(server, db, () => store);
  server.post("/api/projects/:projectId/planning/canvas", async () => ({ ok: true, conversation: { id: "pconv_t" } }));
  t.after(async () => { await server.close(); await db.close(); });
  await db.rows(`insert into projects (id, name, slug) values ('p1', 'One', 'one')`);
  await db.rows(`insert into project_tasks (id, project_id, title, kind, status) values ('task_d', 'p1', 'Redesign ticket detail', 'design', 'backlog')`);
  await db.rows(`insert into planning_conversations (id, project_id, title, kind, design_task_id) values ('pconv_t', 'p1', 'Design: Redesign ticket detail', 'canvas', 'task_d')`);
  // The planner named a second screen the ticket touches in its design context.
  await db.rows(`insert into design_reviews (id, project_id, project_task_id, context, title, brief, mode) values ('dr1', 'p1', 'task_d', '{"screens":["Sign in"]}', 'Ticket detail', 'b', 'm')`);
  await store.apply("p1", [...app, { op: "frame.add", id: "detail", room: "app", name: "Inbox", design: { type: "box", children: [{ type: "text", text: "Inbox" }] } }], "user");
  assert.equal((await server.inject({ method: "POST", url: "/api/canvas/p1/tickets/task_d/pickup", payload: { view: "detail" } })).statusCode, 200);

  const [read] = canvasTools(() => store, noRenderer, () => {}, Date.now, canvasTarget(db));
  const context = { ...toolContext, conversationId: "pconv_t" };
  const shown = (await read!.handler({}, context)) as ReturnType<typeof readable>;
  assert.deepEqual(shown.app?.grounding, ["detail", "signin"], "the picked view first, then the screens its design context names");
  assert.deepEqual(shown.app?.screens.map((f) => f.id), ["detail", "signin"]);
  assert.equal(shown.app?.screens[0]?.design?.children?.[0]?.text, "Inbox", "grounding screens come whole, with their elements");
  assert.deepEqual(shown.app?.more, [{ id: "home", name: "Home" }], "every other app screen is listed to read on request");
  assert.deepEqual(shown.frames, [], "the isolated canvas itself holds no app screens");

  const more = (await read!.handler({ screens: ["home"] }, context)) as ReturnType<typeof readable>;
  assert.deepEqual(more.app?.screens.map((f) => f.id), ["detail", "signin", "home"]);
  assert.deepEqual(more.app?.more, []);
  assert.match(String(shown.ticket?.note), /grounding/);
  assert.equal(((await read!.handler({}, toolContext)) as ReturnType<typeof readable>).app, undefined, "the project's canvas agent reads the app room itself");
});

test("a design ticket's proposals are reset to zero and its agent starts over in a fresh conversation, leaving other canvases alone", async (t) => {
  const db = await openMemoryDb();
  const server = Fastify({ logger: false });
  const storage = memoryStorage();
  const store = new CanvasStore(storage);
  registerCanvasRoutes(server, db, () => store);
  // The core's routes, as the canvas calls them.
  const calls: string[] = [];
  server.post<{ Params: { id: string } }>("/api/planning/conversations/:id/stop", async (req) => {
    calls.push(`stop ${req.params.id}`);
    return { ok: true };
  });
  server.post<{ Body: { designTaskId: string; fresh?: boolean } }>("/api/projects/:projectId/planning/canvas", async (req) => {
    calls.push(`open ${req.body.designTaskId}${req.body.fresh ? " fresh" : ""}`);
    if (req.body.fresh) await db.rows(`update planning_conversations set id='pconv_new' where design_task_id=$1`, [req.body.designTaskId]);
    return { ok: true, conversation: { id: req.body.fresh ? "pconv_new" : "pconv_t" } };
  });
  t.after(async () => { await server.close(); await db.close(); });
  await db.rows(`insert into projects (id, name, slug) values ('p1', 'One', 'one')`);
  for (const id of ["task_d", "task_e"]) await db.rows(`insert into project_tasks (id, project_id, title, kind, status) values ($1, 'p1', $1, 'design', 'backlog')`, [id]);
  await db.rows(`insert into planning_conversations (id, project_id, title, kind, design_task_id) values ('pconv_t', 'p1', 'Design: task_d', 'canvas', 'task_d')`);
  await store.apply("p1", app, "user");
  const reset = (ticket: string) => server.inject({ method: "POST", url: `/api/canvas/p1/tickets/${ticket}/reset` });

  assert.equal((await reset("task_d")).statusCode, 400, "a ticket not picked up has nothing to reset");
  for (const id of ["task_d", "task_e"]) await server.inject({ method: "POST", url: `/api/canvas/p1/tickets/${id}/pickup`, payload: {} });
  const round: CanvasOp[] = [{ op: "room.add", id: "round_1", title: "Round 1" }, { op: "frame.add", id: "r1p1", room: "round_1", name: "Split" }];
  for (const id of ["task_d", "task_e"]) await store.apply(ticketCanvasKey("p1", id), round, "agent", "Round 1", false, true);
  await server.inject({ method: "POST", url: "/api/canvas/p1/tickets/task_d/choose", payload: { frame: "r1p1" } });
  calls.length = 0;

  const done = await reset("task_d");
  assert.equal(done.statusCode, 200);
  assert.equal(done.json().conversationId, "pconv_new");
  assert.deepEqual(calls, ["stop pconv_t", "open task_d fresh"], "the running turn is stopped before the conversation is replaced");
  const page = (await server.inject({ method: "GET", url: "/api/canvas/p1/tickets/task_d" })).json();
  assert.deepEqual([page.canvas.rooms, page.canvas.frames, page.ticket.rounds, page.ticket.proposals, page.ticket.chosen], [[], [], 0, 0, null]);
  assert.equal(page.ticket.picked, true, "the ticket stays picked up, ready for a fresh round");
  assert.equal((await store.history(ticketCanvasKey("p1", "task_d"))).at(-1)?.title, "Reset the proposals to start over", "history keeps what was there");

  assert.equal(roundsOf(await store.read(ticketCanvasKey("p1", "task_e"))).length, 1, "another ticket's canvas is not affected");
  assert.deepEqual((await store.read("p1")).frames.map((f) => f.id), ["home", "signin"], "the application canvas is not affected");

  // A canvas whose stored parts are broken is recovered by a reset too.
  const key = ticketCanvasKey("p1", "task_e");
  await storage.put("canvas", key, { parts: 2 });
  await assert.rejects(store.read(key));
  assert.equal((await reset("task_e")).statusCode, 200);
  assert.deepEqual((await store.read(key)).rooms, []);
});

test("an approved proposal has somewhere to go, or the user is told what to connect", () => {
  const nodes = [
    { id: "planning", plugin: "autopilot.planning", title: "Planning" },
    { id: "canvas", plugin: "autopilot.canvas", title: "Canvas" },
  ];
  assert.equal(handoffBlocked(nodes, "autopilot.canvas", () => true), null);
  assert.match(String(handoffBlocked(nodes, "autopilot.canvas", () => false)), /Canvas node .* not connected to Engineering.*connect Canvas's Approved designs \(design\.approved\) to Engineering, then approve again/);
  assert.match(String(handoffBlocked(nodes.slice(0, 1), "autopilot.canvas", () => true)), /has no Canvas node.*then approve again/);
});

test("a proposal becomes the spec engineering builds from: its page, or its elements written out", () => {
  const frame = (over: Partial<CanvasFrame>) => applyOps(emptyCanvas("k"), [{ op: "room.add", id: "r", title: "Round 1", role: "proposal" }, { op: "frame.add", id: "f", room: "r", name: "Split", heading: "Inbox", ...over } as CanvasOp], "agent").frames[0]!;
  const html = proposalSpec(frame({ kind: "html", html: "<h1>Split</h1>" }), "Design: Inbox", "P1 · r2");
  assert.deepEqual([html.kind, html.format, html.body, html.title], ["spec", "html", "<h1>Split</h1>", "Design: Inbox · P1 · r2 Split"]);
  assert.deepEqual(html.annotations, [{ id: "a1", target: "Heading", note: "Inbox" }]);
  const design = proposalSpec(frame({ kind: "design", design: { type: "box", children: [{ type: "text", text: "Rows" }] } }), "Design: Inbox", "P2 · r1");
  assert.equal(design.format, "markdown");
  assert.match(design.body, /^# Split/);
  assert.match(design.body, /- \*\*Heading:\*\* Inbox/);
  assert.match(design.body, /"text": "Rows"/);
});

test("frames sharing a proposal id are one proposal, and its spec carries every screen", () => {
  const doc = applyOps(emptyCanvas("k"), [
    { op: "room.add", id: "r", title: "Round 1", role: "proposal" },
    { op: "frame.add", id: "a1", room: "r", name: "List", proposal: "a", next: "a2" },
    { op: "frame.add", id: "b", room: "r", name: "Solo" },
    { op: "frame.add", id: "a2", room: "r", name: "Detail", proposal: "a" },
  ] as CanvasOp[], "agent");
  const [round] = roundsOf(doc);
  assert.deepEqual(round!.proposals.map((u) => [u.key, u.frames.map((f) => f.id)]), [["a", ["a1", "a2"]], ["b", ["b"]]]);
  assert.equal(proposalKey(doc.frames[1]!), "b");
  const spec = proposalSpec(round!.proposals[0]!.frames, "Inbox", "P1 · r1");
  assert.match(spec.body, /2 screens/);
  assert.match(spec.body, /## Screen: List/);
  assert.match(spec.body, /## Screen: Detail/);
  assert.match(spec.body, /Leads to:\*\* Detail/);
});

test("approving the chosen proposal pins it for engineering, and a workflow that cannot carry it is refused until fixed", async (t) => {
  const db = await openMemoryDb();
  const server = Fastify({ logger: false });
  const store = new CanvasStore(memoryStorage());
  let announced = 0;
  registerCanvasRoutes(server, db, () => store, () => announced++);
  server.post("/api/projects/:projectId/planning/canvas", async () => ({ ok: true, conversation: { id: "pconv_t" } }));
  t.after(async () => { await server.close(); await db.close(); });
  await db.rows(`insert into projects (id, name, slug) values ('p1', 'One', 'one')`);
  await db.rows(`insert into project_tasks (id, project_id, title, kind, status) values ('task_f', 'p1', 'Ticket detail v2', 'feature', 'backlog')`);
  await db.rows(`insert into project_tasks (id, project_id, title, kind, status, design_for_task_id) values ('task_d', 'p1', 'Redesign ticket detail', 'design', 'backlog', 'task_f')`);
  await db.rows(`insert into design_reviews (id, project_id, project_task_id, design_for_task_id, context, title, brief, mode) values ('dr1', 'p1', 'task_d', 'task_f', '{}', 'Ticket detail', 'b', 'annotated-spec')`);
  await store.apply("p1", app, "user");
  const post = (action: string, payload: unknown = {}) => server.inject({ method: "POST", url: `/api/canvas/p1/tickets/task_d/${action}`, payload: payload as object });
  await post("pickup");
  await store.apply(ticketCanvasKey("p1", "task_d"), [{ op: "room.add", id: "round_1", title: "Round 1", role: "proposal" }, { op: "frame.add", id: "r1p1", room: "round_1", name: "Split", kind: "html", html: "<h1>Split</h1>" }], "agent", "Round 1", false, true);

  assert.match((await post("approve")).json().error, /Choose a proposal before approving it/);
  await post("choose", { frame: "r1p1" });

  // The project saved a workflow whose Canvas node sends nothing on: refused, nothing written.
  const unlinked = {
    version: 1, name: "Mine", entry: "planning",
    nodes: [
      { id: "planning", title: "Planning", plugin: "autopilot.planning", view: "autopilot.planning/view", agent: "autopilot.planning/pm", order: 0, lead: true },
      { id: "engineering", title: "Engineering", plugin: "autopilot.engineering", view: "autopilot.engineering/view", agent: "autopilot.engineering/agent", order: 1 },
      { id: "canvas", title: "Canvas", plugin: "autopilot.canvas", view: "autopilot.canvas/view", agent: "autopilot.canvas/agent", order: 2 },
    ],
    links: [{ from: "planning", to: "engineering", trigger: "ticket.ready" }, { from: "planning", to: "canvas", trigger: "design.requested" }],
  };
  await db.rows(`update projects set configuration = $1::jsonb where id = 'p1'`, [JSON.stringify({ workflow: unlinked })]);
  const refused = await post("approve");
  assert.equal(refused.statusCode, 400);
  assert.match(refused.json().error, /Canvas node in this project's workflow is not connected to Engineering.*then approve again/);
  assert.equal((await db.one<{ status: string }>(`select status from design_reviews where id = 'dr1'`))?.status !== "handed_off", true);
  assert.equal((await db.one<{ design_spec_version_id: string | null }>(`select design_spec_version_id from project_tasks where id = 'task_f'`))?.design_spec_version_id, null);
  const waiting = (await server.inject({ method: "GET", url: "/api/canvas/p1/tickets/task_d" })).json().ticket;
  assert.deepEqual([waiting.chosen, waiting.approved], ["r1p1", null], "the choice stays, ready to approve again");

  // Connected, the same approval goes through.
  unlinked.links.push({ from: "canvas", to: "engineering", trigger: "design.approved" });
  await db.rows(`update projects set configuration = $1::jsonb where id = 'p1'`, [JSON.stringify({ workflow: unlinked })]);
  const approved = await post("approve");
  assert.equal(approved.statusCode, 200, approved.body);
  assert.equal(approved.json().ticket.approved, "r1p1");
  assert.equal(announced, 1, "the board is told the tickets changed");
  const feature = await db.one<{ design_spec_version_id: string; objective: string }>(`select design_spec_version_id, objective from project_tasks where id = 'task_f'`);
  const pinned = await db.one<{ stage: string; status: string; artifact: { format: string; body: string } }>(`select stage, status, artifact from design_versions where id = $1`, [feature!.design_spec_version_id]);
  assert.deepEqual([pinned?.stage, pinned?.status, pinned?.artifact.format, pinned?.artifact.body], ["spec", "approved", "html", "<h1>Split</h1>"]);
  assert.match(feature!.objective, /Pinned design spec/);
  assert.equal((await db.one<{ status: string }>(`select status from design_reviews where id = 'dr1'`))?.status, "handed_off");
  assert.equal((await db.one<{ status: string }>(`select status from project_tasks where id = 'task_d'`))?.status, "done");

  // Approved, the choice is closed.
  for (const action of ["choose", "approve", "reset"]) assert.equal((await post(action, { frame: "r1p1" })).json().error, APPROVED_CLOSED);
});

test("a project can hold several applications: one app room each, proposals merge into their own", () => {
  let doc = applyOps(emptyCanvas("p1"), [
    { op: "room.add", id: "web", title: "Web", role: "app", application: "Web" },
    { op: "room.add", id: "ios", title: "iOS", role: "app", application: "iOS" },
    { op: "frame.add", id: "w1", room: "web", name: "Web home" },
    { op: "room.add", id: "pa", title: "Search A", feature: "Search", application: "iOS" },
    { op: "room.add", id: "pb", title: "Search B", feature: "Search", application: "Web" },
    { op: "frame.add", id: "f1", room: "pa", name: "Search results" },
  ], "user");
  assert.deepEqual(doc.rooms.map((room) => [room.id, room.current]), [["web", true], ["ios", true], ["pa", true], ["pb", true]], "the same feature in two applications is not one set of alternatives");
  assert.throws(() => applyOps(doc, [{ op: "room.add", title: "Again", role: "app", application: "Web" }], "user"), /already has an app room for "Web"/);
  doc = applyOps(doc, [{ op: "room.merge", room: "pa" }], "user");
  assert.equal(doc.frames.filter((frame) => frame.room === "ios").length, 1);
  assert.equal(doc.frames.filter((frame) => frame.room === "web").length, 1);
});

test("a single-application project keeps working without naming an application", () => {
  const doc = applyOps(emptyCanvas("p1"), [{ op: "room.add", id: "app", title: "App", role: "app" }, { op: "room.add", id: "p", title: "Idea" }, { op: "frame.add", room: "p", name: "X" }, { op: "room.merge", room: "p" }], "user");
  assert.equal(doc.frames.filter((frame) => frame.room === "app").length, 1);
  assert.equal(doc.rooms.length, 2);
  assert.equal(readCanvas("p1", { rooms: [{ id: "old", role: "app" }] }).rooms[0]!.application, "");
});
