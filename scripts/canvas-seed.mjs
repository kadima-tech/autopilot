#!/usr/bin/env node
// Seed a canvas shaped like the Autopilot app room, for checking the canvas's
// zoom, pan and frame previews against a realistic document: an app room of
// ten design screens (a sidebar, a header and a few hundred elements each),
// and a proposal room with two older HTML screens and a written one.
//
//   node scripts/canvas-seed.mjs http://127.0.0.1:3471 proj_…
//
// Run it against a preview stack (`PORT=… DATA_DIR=.data-preview/… pnpm dev`),
// never against real data: it adds rooms to the project's canvas.

const [api, project] = process.argv.slice(2);
if (!api || !project) {
  console.error("usage: node scripts/canvas-seed.mjs <api url> <project id>");
  process.exit(2);
}

const text = (value, textStyle = "body", extra = {}) => ({ type: "text", text: value, textStyle, ...extra });
const box = (props, children = []) => ({ type: "box", ...props, children });

const NAV = ["Projects", "Planning", "Engineering", "Canvas", "Design", "Workspace", "Settings"];

function sidebar(active) {
  return box({ role: "sidebar", width: 220, height: "fill", layout: "column", gap: 4, padding: [16, 12], fill: "surfaceAlt", stroke: "border", strokeWidth: 1, strokeSides: "right" }, [
    text("Autopilot", "subheading"),
    box({ height: 12 }),
    ...NAV.map((item) =>
      box({ role: "listItem", width: "fill", layout: "row", gap: 8, padding: [6, 8], radius: 6, align: "center", fill: item === active ? "surface" : undefined }, [
        { type: "icon", icon: "circle", width: 14, height: 14, color: item === active ? "primary" : "muted" },
        text(item, "label", { color: item === active ? "text" : "muted" }),
      ]),
    ),
  ]);
}

function header(title, action) {
  return box({ role: "header", width: "fill", layout: "row", justify: "between", align: "center", padding: [14, 24], stroke: "border", strokeWidth: 1, strokeSides: "bottom" }, [
    box({ layout: "column", gap: 2 }, [text(title, "title"), text("Updated a minute ago · 3 people here", "caption", { color: "muted" })]),
    box({ role: "button", layout: "row", padding: [8, 14], radius: 8, fill: "primary" }, [text(action, "label", { color: "onPrimary" })]),
  ]);
}

function rows(prefix, count) {
  return box({ role: "list", width: "fill", layout: "column", gap: 0, fill: "surface", radius: 10, stroke: "border", strokeWidth: 1, clip: true }, Array.from({ length: count }, (_, i) =>
    box({ role: "row", width: "fill", layout: "row", justify: "between", align: "center", padding: [10, 16], stroke: "border", strokeWidth: i ? 1 : 0, strokeSides: "top" }, [
      box({ layout: "column", gap: 2 }, [
        text(`${prefix} ${i + 1}: keep the canvas locked to its frames`, "body"),
        text(`ws_${(4096 + i * 37).toString(16)} · opened by Ada · ${i + 2} comments`, "caption", { color: "muted" }),
      ]),
      box({ layout: "row", gap: 8, align: "center" }, [
        box({ role: "badge", padding: [2, 8], radius: 999, fill: i % 3 ? "surfaceAlt" : "success" }, [text(i % 3 ? "Queued" : "Running", "caption", { color: i % 3 ? "muted" : "onPrimary" })]),
        { type: "icon", icon: "chevron-right", width: 14, height: 14, color: "muted" },
      ]),
    ]),
  ));
}

function cards(prefix, count) {
  return box({ role: "grid", width: "fill", layout: "row", gap: 12 }, Array.from({ length: count }, (_, i) =>
    box({ role: "card", width: "fill", layout: "column", gap: 6, padding: 16, radius: 12, fill: "surface", stroke: "border", strokeWidth: 1, shadow: "sm" }, [
      text(`${prefix} ${i + 1}`, "subheading"),
      text("Three runs this week, one waiting for review.", "caption", { color: "muted" }),
      box({ role: "progress", width: "fill", height: 6, radius: 3, fill: "surfaceAlt" }, [box({ width: 40 + i * 30, height: 6, radius: 3, fill: "primary" })]),
    ]),
  ));
}

function screen(name, active, action, list) {
  return box({ role: "screen", width: 1280, height: 960, layout: "row", fill: "background" }, [
    sidebar(active),
    box({ width: "fill", height: "fill", layout: "column" }, [
      header(name, action),
      box({ width: "fill", height: "fill", layout: "column", gap: 16, padding: 24 }, [cards(name, 4), rows(list, 12)]),
    ]),
  ]);
}

const SCREENS = [
  ["Projects", "Projects", "New project", "Project"],
  ["Planning", "Planning", "New plan", "Plan"],
  ["Engineering", "Engineering", "New task", "Task"],
  ["Run", "Engineering", "Stop run", "Step"],
  ["Canvas", "Canvas", "Add frame", "Frame"],
  ["Design", "Design", "New design", "Design"],
  ["Workspace", "Workspace", "Open terminal", "File"],
  ["Settings", "Settings", "Save", "Setting"],
  ["Machines", "Settings", "Add machine", "Machine"],
  ["Usage", "Settings", "Export", "Day"],
];

const html = (title, colour) => `<!doctype html><html><head><style>
body{margin:0;font:15px system-ui;background:${colour};color:#141a24}
header{padding:20px 28px;background:#fff;border-bottom:1px solid #d9dee6;font-size:26px;font-weight:700}
main{padding:28px;display:grid;grid-template-columns:repeat(3,1fr);gap:16px}
section{background:#fff;border:1px solid #d9dee6;border-radius:12px;padding:18px;height:220px}
</style></head><body><header>${title}</header><main>${Array.from({ length: 6 }, (_, i) => `<section><b>Card ${i + 1}</b><p>An older HTML screen, drawn from its still.</p></section>`).join("")}</main></body></html>`;

const ops = [
  { op: "room.add", id: "app", title: "The app", role: "app" },
  ...SCREENS.map(([name, active, action, list], i) => ({
    op: "frame.add",
    id: `app_${i}`,
    room: "app",
    name,
    kind: "design",
    design: screen(name, active, action, list),
    action: action,
    next: i + 1 < SCREENS.length ? `app_${i + 1}` : undefined,
  })),
  { op: "room.add", id: "zoom", title: "Smoother canvas", role: "proposal", feature: "Canvas zoom" },
  { op: "frame.add", id: "html_a", room: "zoom", name: "Board (HTML)", kind: "html", html: html("Board", "#eef1f5"), action: "Open", next: "html_b" },
  { op: "frame.add", id: "html_b", room: "zoom", name: "Detail (HTML)", kind: "html", html: html("Detail", "#f6f7f9"), action: "Back", next: "written" },
  { op: "frame.add", id: "written", room: "zoom", name: "Summary", heading: "All screens fit", detail: "Every preview fills its frame at any zoom.", action: "Done" },
];

const response = await fetch(`${api}/api/canvas/${encodeURIComponent(project)}/ops`, {
  method: "POST",
  headers: { "content-type": "application/json" },
  body: JSON.stringify({ title: "Seeded canvas", ops }),
});
const body = await response.json();
if (!response.ok || body.ok === false) {
  console.error(JSON.stringify(body).slice(0, 2000));
  process.exit(1);
}
console.log(`seeded ${body.canvas.rooms.length} rooms, ${body.canvas.frames.length} frames`);
