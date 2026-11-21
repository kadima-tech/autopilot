import assert from "node:assert/strict";
import test from "node:test";
import type { PluginStorage } from "@autopilot/plugin-api";
import { AGENT_INSTRUCTIONS, canvasTools, readable, type ScreenRenderer } from "./agent";
import { agentAppliesDirectly, applyOps, CanvasError, describeOps, emptyCanvas, nextSlot, roomStamp, type CanvasOp } from "./canvas";
import { CanvasStore, StaleChangeError } from "./store";

function memoryStorage(): PluginStorage {
  const data = new Map<string, unknown>();
  const key = (collection: string, id: string) => `${collection}/${id}`;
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

test("capture renders a screen into an image frame, reviewed like any agent change", async () => {
  const store = new CanvasStore(memoryStorage());
  await store.apply("p1", app, "user");
  const png = Buffer.from("89504e470d0a1a0a", "hex");
  const asked: string[] = [];
  const capture = canvasTools(() => store, async (projectId, screen) => {
    asked.push(`${projectId}:${screen}`);
    return png;
  }).find((tool) => tool.id === "capture")!;

  const added = (await capture.handler({ screen: "settings", frame: { id: "settings", room: "app", name: "Settings" } }, toolContext)) as { state: string };
  assert.equal(added.state, "pending", "the app room is the user's to apply");
  assert.deepEqual(asked, ["p1:settings"]);
  const preview = (await store.preview(await store.read("p1")))!;
  const frame = preview.frames.find((candidate) => candidate.id === "settings")!;
  assert.deepEqual([frame.kind, frame.name, frame.image], ["image", "Settings", `data:image/png;base64,${png.toString("base64")}`]);

  await store.decide("p1", "accept");
  await capture.handler({ screen: "home", frame: { id: "home" } }, toolContext);
  const updated = (await store.preview(await store.read("p1")))!.frames.find((candidate) => candidate.id === "home")!;
  assert.equal(updated.kind, "image", "an existing frame is updated in place");

  assert.match(String(((await capture.handler({ screen: "x", frame: { id: "new" } }, toolContext)) as { error: string }).error), /name the room/);
  assert.match(String(((await capture.handler({ frame: { id: "a" } }, toolContext)) as { error: string }).error), /not valid/);
  const failing = canvasTools(() => store, noRenderer).find((tool) => tool.id === "capture")!;
  assert.deepEqual(await failing.handler({ screen: "x", frame: { id: "home" } }, toolContext), { error: "No screenshot command" });
});
