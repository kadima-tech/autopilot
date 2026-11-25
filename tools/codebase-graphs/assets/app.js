/* Offline explorer for the structure graph and the hotspot graph.
   The page sets window.MODEL and document.body.dataset.view. */
(function () {
  const MODEL = window.MODEL;
  const VIEW = document.body.dataset.view || "hotspots";
  const CATEGORY = {
    forge: "#5dcaa5",
    tracker: "#b9a3f5",
    llm: "#f0a35e",
    database: "#6fd3e0",
    transport: "#8eb6f0",
    platform: "#f0a0c8",
    toolkit: "#e6d18a",
    secret: "#d0b48a",
  };

  const hotByPath = new Map((MODEL.files || []).map((file) => [file.path, file]));
  const moduleByPath = new Map((MODEL.modules || []).map((mod) => [mod.path, mod]));
  const unitById = new Map((MODEL.units || []).map((unit) => [unit.id, unit]));
  const integrationById = new Map((MODEL.integrations || []).map((item) => [item.id, item]));
  const itemsByFile = new Map();
  const itemById = [];
  (MODEL.items || []).forEach((item, index) => {
    item.id = index;
    itemById.push(item);
    if (!itemsByFile.has(item.file)) itemsByFile.set(item.file, []);
    itemsByFile.get(item.file).push(item);
  });
  const callersOf = new Map();
  itemById.forEach((item) => {
    (item.calls || []).forEach((target) => {
      if (!callersOf.has(target)) callersOf.set(target, []);
      callersOf.get(target).push(item.id);
    });
  });

  const state = {
    query: "",
    stack: [{ type: "system", label: "System" }],
    selected: null,
    color: "rev",
    size: "loc",
    hideTests: false,
    showDeps: false,
    showExternal: false,
    sub: "map",
    sortKey: "ccn",
    sortDir: -1,
  };

  const app = document.getElementById("app");
  app.innerHTML = "";
  const header = el("header", {}, app);
  const title = el("h1", {}, header);
  title.textContent = VIEW === "structure" ? "Structure" : "Hotspots";
  const sub = el("div", { class: "sub" }, header);
  sub.textContent = MODEL.meta
    ? `${MODEL.meta.commit} · ${MODEL.meta.historyStart} → ${MODEL.meta.historyEnd}`
    : "";
  const nav = el("nav", {}, header);
  if (VIEW === "hotspots") {
    navButton("Map", "map");
    navButton("Coupling", "coupling");
    navButton("Functions", "functions");
  }
  const search = el("input", { id: "search", type: "search", placeholder: "Filter files, crates, functions" }, header);
  const main = el("main", {}, app);
  const tree = el("div", { id: "tree" }, main);
  const stage = el("div", { id: "stage" }, main);
  const side = el("div", { id: "side" }, main);
  const crumb = el("div", { id: "crumb" }, stage);
  const note = el("div", { id: "note" }, stage);
  let svg = null;
  let simulation = null;

  search.addEventListener("input", () => {
    state.query = search.value.trim().toLowerCase();
    render();
  });
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && VIEW === "structure" && state.stack.length > 1) {
      state.stack.pop();
      state.selected = null;
      writeHash();
      render();
    }
  });

  function navButton(label, id) {
    const button = el("button", { type: "button" }, nav);
    button.textContent = label;
    button.dataset.sub = id;
    button.addEventListener("click", () => {
      state.sub = id;
      writeHash();
      render();
    });
  }

  function el(name, attrs, parent) {
    const node = document.createElementNS(name === "svg" || svgParent(name) ? "http://www.w3.org/2000/svg" : "http://www.w3.org/1999/xhtml", name);
    for (const [key, value] of Object.entries(attrs || {})) {
      if (value != null) node.setAttribute(key, value);
    }
    if (parent) parent.appendChild(node);
    return node;
  }
  function svgParent(name) {
    return ["g", "rect", "text", "path", "circle", "line"].includes(name);
  }

  function heatScale(values) {
    const sorted = values.filter((value) => value > 0).sort((a, b) => a - b);
    const pick = (p) => (sorted.length ? sorted[Math.min(sorted.length - 1, Math.floor(p * (sorted.length - 1)))] : 1);
    const cuts = [pick(0.5), pick(0.75), pick(0.9), pick(0.97)];
    return (value) => {
      if (!value) return "#243140";
      if (value <= cuts[0]) return "#1d4e89";
      if (value <= cuts[1]) return "#3d7ea6";
      if (value <= cuts[2]) return "#e09f3e";
      if (value <= cuts[3]) return "#f25c54";
      return "#d00000";
    };
  }

  function fileColor(file) {
    if (!file) return "#243140";
    if (state.color === "age") {
      if (file.age == null) return "#243140";
      if (file.age <= 1) return "#d00000";
      if (file.age <= 3) return "#f25c54";
      if (file.age <= 7) return "#e09f3e";
      return "#1d4e89";
    }
    if (state.color === "own") {
      const share = file.ownership || 0;
      if (!file.rev) return "#243140";
      if (share >= 0.85) return "#b45ad0";
      if (share >= 0.6) return "#e09f3e";
      return "#1d4e89";
    }
    return null;
  }

  function matches(text) {
    if (!state.query) return true;
    return String(text || "").toLowerCase().includes(state.query);
  }

  function render() {
    if (simulation) {
      simulation.stop();
      simulation = null;
    }
    if (VIEW === "structure") renderStructure();
    else renderHotspots();
  }

  function renderStructure() {
    drawTree();
    drawCrumb();
    const here = state.stack[state.stack.length - 1];
    if (here.type === "system") drawSystem();
    else if (here.type === "file") drawFile(here.path);
    else drawChildren(here);
    paintSelection();
  }

  function paintSelection() {
    const selected = state.selected;
    const here = state.stack[state.stack.length - 1];
    if (!selected) {
      if (here.type === "file") fillFileInspector(here.path);
      else fillBlurb();
      return;
    }
    if (selected.kind === "unit") fillUnitInspector(unitById.get(selected.id));
    else if (selected.kind === "integration") fillIntegrationInspector(integrationById.get(selected.id));
    else if (selected.kind === "item") fillItemInspector(itemById[selected.id]);
    else if (selected.mod) fillFileInspector(selected.mod.path);
    else if (selected.dir) fillDirInspector(selected.dir);
  }

  function drawTree() {
    tree.innerHTML = "";
    const query = state.query;
    for (const group of MODEL.groups || []) {
      const units = (MODEL.units || []).filter((unit) => unit.group === group.id && unit.files > 0);
      if (!units.length) continue;
      const visible = units.filter((unit) => !query || matches(unit.name) || matches(unit.path) || unitHasMatch(unit));
      if (!visible.length) continue;
      const block = el("div", { class: "tree-group" }, tree);
      const head = el("button", { type: "button" }, block);
      head.textContent = group.name;
      head.addEventListener("click", () => {});
      const kids = el("div", { class: "tree-children" }, block);
      for (const unit of visible) {
        const row = el("button", { type: "button", class: "tree-row" }, kids);
        row.textContent = unit.name;
        if (state.stack.some((frame) => frame.id === unit.id)) row.classList.add("selected");
        row.addEventListener("click", () => openUnit(unit.id));
        if (query) {
          for (const mod of MODEL.modules) {
            if (mod.unit !== unit.id) continue;
            if (!matches(mod.path)) continue;
            const fileRow = el("button", { type: "button", class: "tree-row" }, kids);
            fileRow.textContent = mod.path.slice(unit.path.length + 1);
            fileRow.addEventListener("click", () => openFile(mod.path));
          }
        }
      }
    }
  }

  function unitHasMatch(unit) {
    if (!state.query) return false;
    return (MODEL.modules || []).some((mod) => mod.unit === unit.id && matches(mod.path));
  }

  function drawCrumb() {
    crumb.innerHTML = "";
    state.stack.forEach((frame, index) => {
      if (index) {
        const sep = el("span", { class: "muted" }, crumb);
        sep.textContent = "/";
      }
      const button = el("button", { type: "button" }, crumb);
      button.textContent = frame.label;
      button.addEventListener("click", () => {
        state.stack = state.stack.slice(0, index + 1);
        state.selected = null;
        writeHash();
        render();
      });
    });
  }

  function openUnit(id) {
    const unit = unitById.get(id);
    if (!unit) return;
    state.stack = [
      { type: "system", label: "System" },
      { type: "unit", id, path: unit.path, label: unit.name },
    ];
    state.selected = { kind: "unit", id };
    writeHash();
    render();
    fillUnitInspector(unit);
  }

  function openDir(path, label) {
    const here = state.stack[state.stack.length - 1];
    const next = state.stack.slice();
    if (here.type === "dir" && here.path === path) return;
    next.push({ type: "dir", path, label });
    state.stack = next;
    state.selected = null;
    writeHash();
    render();
  }

  function openFile(path) {
    const mod = moduleByPath.get(path);
    if (!mod) return;
    const unit = unitById.get(mod.unit);
    const stack = [{ type: "system", label: "System" }];
    if (unit) stack.push({ type: "unit", id: unit.id, path: unit.path, label: unit.name });
    const prefix = unit ? unit.path : "";
    const rest = path.slice(prefix.length).split("/").filter(Boolean);
    rest.pop();
    let dir = prefix;
    for (const part of rest) {
      dir = dir ? `${dir}/${part}` : part;
      stack.push({ type: "dir", path: dir, label: part });
    }
    stack.push({ type: "file", path, label: path.split("/").pop() });
    state.stack = stack;
    state.selected = null;
    writeHash();
    render();
  }

  function unitsIn(ids) {
    const units = (MODEL.units || []).filter((unit) => ids.includes(unit.group) && unit.files > 0);
    units.sort((a, b) => b.scoreSum() - a.scoreSum() || b.loc - a.loc);
    return units;
  }

  function drawSystem() {
    const nodeH = 34;
    const gap = 5;
    const colW = 158;
    // The breadcrumb sits over the top of the stage, so the titles start below it.
    const top = 64;
    const nodes = [];
    const headers = [];
    const columns = [
      ["Core", ["shared", "control", "scripts"]],
      ["Plugins", ["plugins"]],
      ["Worker", ["worker", "harness"]],
      ["Native", ["native", "examples"]],
      ["Views", ["native-views"]],
    ];
    let x = 12;
    for (const [title, ids] of columns) {
      const units = unitsIn(ids);
      if (!units.length) continue;
      headers.push({ x, y: 50, title });
      units.forEach((unit, index) => {
        nodes.push({
          kind: "unit", id: unit.id, x, y: top + index * (nodeH + gap),
          w: colW - 10, h: nodeH, unit,
        });
      });
      x += colW;
    }
    const services = (MODEL.integrations || []).filter((item) =>
      ["forge", "tracker", "llm", "database"].includes(item.category));
    const platform = (MODEL.integrations || []).filter((item) => !services.includes(item));
    for (const [title, list] of [["Services", services], ["Platform", platform]]) {
      if (!list.length) continue;
      headers.push({ x, y: 50, title });
      list.forEach((integration, index) => {
        nodes.push({
          kind: "integration", id: integration.id, x, y: top + index * (nodeH + gap),
          w: colW - 4, h: nodeH, integration,
        });
      });
      x += colW;
    }
    const width = x + 8;
    const height = Math.max(480, ...nodes.map((node) => node.y + node.h + 24));
    const scores = (MODEL.units || []).map((unit) => unit.scoreSum());
    const color = heatScale(scores);
    const selectedId = state.selected && state.selected.id;
    svg = mountSvg(width, height, false);
    const edges = [];
    for (const unit of MODEL.units || []) {
      const from = nodes.find((node) => node.kind === "unit" && node.id === unit.id);
      if (!from) continue;
      for (const dep of unit.deps || []) {
        const to = nodes.find((node) => node.kind === "unit" && node.id === dep);
        if (to) edges.push({ from, to, kind: "dep" });
      }
      for (const integrationId of unit.integrations || []) {
        const to = nodes.find((node) => node.kind === "integration" && node.id === integrationId);
        if (to) edges.push({ from, to, kind: "int", category: integrationById.get(integrationId)?.category });
      }
    }
    for (const edge of edges) {
      const involved = state.selected && (edge.from.id === selectedId || edge.to.id === selectedId);
      const toolkit = edge.category === "toolkit";
      if (edge.kind === "dep" && !state.showDeps && !involved) continue;
      if (edge.kind === "int" && !involved && (!state.showExternal || toolkit)) continue;
      const opacity = involved ? 0.95 : 0.35;
      linkPath(edge.from, edge.to, edge.kind === "int" ? CATEGORY[edge.category] || "#8eb6f0" : "#8aa0b8", opacity, edge.kind === "int");
    }
    for (const header of headers) {
      const text = el("text", { x: header.x, y: header.y || 50, fill: "#93a0b2", "font-size": 12 }, svg);
      text.textContent = header.title;
    }
    for (const node of nodes) {
      drawBox(node, color);
    }
    const deps = el("button", { type: "button" }, crumb);
    deps.textContent = state.showDeps ? "Hide dependency edges" : "Show dependency edges";
    deps.setAttribute("aria-pressed", state.showDeps ? "true" : "false");
    deps.addEventListener("click", () => {
      state.showDeps = !state.showDeps;
      render();
    });
    const external = el("button", { type: "button" }, crumb);
    external.textContent = state.showExternal ? "Hide external edges" : "Show external edges";
    external.setAttribute("aria-pressed", state.showExternal ? "true" : "false");
    external.addEventListener("click", () => {
      state.showExternal = !state.showExternal;
      render();
    });
    note.textContent = "Color is the hotspot score. Click a box to see its dependencies and external systems. Double-click to open it.";
  }

  function unitScore(unit) {
    let score = 0;
    for (const mod of MODEL.modules || []) if (mod.unit === unit.id) score += mod.score || 0;
    return score;
  }

  function drawChildren(frame) {
    const root = frame.path || "";
    const dirs = new Map();
    const files = [];
    for (const mod of MODEL.modules || []) {
      if (frame.type === "unit" && mod.unit !== frame.id) continue;
      if (frame.type === "dir" && !(mod.path === root || mod.path.startsWith(root + "/"))) continue;
      if (frame.type === "dir" && mod.path === root) continue;
      const rest = frame.type === "unit" ? mod.path.slice(root.length).replace(/^\//, "") : mod.path.slice(root.length + 1);
      if (!rest) continue;
      const slash = rest.indexOf("/");
      if (slash === -1) {
        if (matches(mod.path)) files.push(mod);
      } else {
        const name = rest.slice(0, slash);
        const path = root ? `${root}/${name}` : name;
        if (!dirs.has(path)) dirs.set(path, { path, name, loc: 0, ccn: 0, score: 0, files: 0, rev: 0 });
        const bucket = dirs.get(path);
        bucket.loc += mod.loc;
        bucket.ccn += mod.ccn;
        bucket.score += mod.score || 0;
        bucket.rev += mod.rev || 0;
        bucket.files += 1;
      }
    }
    let dirNodes = [...dirs.values()].filter((dir) => !state.query || matches(dir.path) || dir.files);
    dirNodes.sort((a, b) => b.score - a.score || b.loc - a.loc);
    files.sort((a, b) => (b.score || 0) - (a.score || 0) || b.loc - a.loc);
    const capped = !state.query && files.length > 48;
    const shown = capped ? files.slice(0, 48) : files;
    const nodes = [];
    for (const dir of dirNodes) {
      nodes.push({ kind: "dir", id: dir.path, label: dir.name, sub: `${dir.files} files · ${dir.loc} lines`, score: dir.score, dir });
    }
    for (const mod of shown) {
      const hot = hotByPath.get(mod.path);
      nodes.push({
        kind: "file",
        id: mod.path,
        label: mod.path.split("/").pop(),
        sub: `${mod.loc} lines · ${mod.rev || 0} revisions`,
        score: mod.score || 0,
        mod,
        flags: hot ? hot.flags : [],
      });
    }
    layoutAndDraw(nodes, (node) => {
      if (node.kind === "dir") openDir(node.dir.path, node.dir.name);
      else openFile(node.mod.path);
    });
    note.textContent = capped
      ? `Showing the 48 hottest files of ${files.length}. Search to find the others. Double-click a folder to open it.`
      : "Double-click a folder or file to open it. Color is the hotspot score (revisions × complexity).";
  }

  function drawFile(path) {
    const items = (itemsByFile.get(path) || []).slice();
    const functions = items.filter((item) => item.kind === "fn");
    const types = items.filter((item) => item.kind !== "fn");
    functions.sort((a, b) => b.ccn - a.ccn || a.line - b.line);
    types.sort((a, b) => a.line - b.line);
    const shownFns = functions.slice(0, 42);
    if (!state.selected || state.selected.kind !== "item" || state.selected.file !== path) {
      state.selected = shownFns[0] ? { kind: "item", id: shownFns[0].id, file: path } : null;
    }
    const nodes = [];
    types.slice(0, 30).forEach((item) => nodes.push(itemNode(item, "type")));
    shownFns.forEach((item) => nodes.push(itemNode(item, "fn")));
    const selected = state.selected && itemById[state.selected.id];
    layoutColumns(nodes);
    const width = Math.max(860, ...nodes.map((node) => node.x + node.w + 40));
    const height = Math.max(480, ...nodes.map((node) => node.y + node.h + 30));
    svg = mountSvg(width, height, false);
    if (selected) {
      const visible = new Map(nodes.map((node) => [node.item.id, node]));
      const from = visible.get(selected.id);
      if (from) {
        for (const target of selected.calls || []) {
          const to = visible.get(target);
          if (to) linkPath(from, to, "#f0a35e", 0.85, false);
        }
        for (const callerId of callersOf.get(selected.id) || []) {
          const to = visible.get(callerId);
          if (to) linkPath(to, from, "#8ec8ff", 0.7, false);
        }
      }
    }
    const color = heatScale(shownFns.map((item) => item.ccn));
    for (const node of nodes) {
      const hot = node.item.kind === "fn" ? color(node.item.ccn) : "#2c3a4d";
      const on = state.selected && state.selected.id === node.item.id;
      rectNode(node, hot, on, () => {
        state.selected = { kind: "item", id: node.item.id, file: path };
        render();
      });
    }
    note.textContent = functions.length > shownFns.length
      ? `Showing the ${shownFns.length} most complex functions of ${functions.length}. Orange edges are calls, blue edges are callers.`
      : "Orange edges are calls from the selected function. Blue edges are callers. Color is cyclomatic complexity.";
  }

  function itemNode(item, column) {
    return {
      kind: "item",
      column,
      item,
      label: item.name,
      sub: `${item.kind} · ccn ${item.ccn} · line ${item.line}`,
      w: 250,
      h: 46,
    };
  }

  function layoutColumns(nodes) {
    const left = nodes.filter((node) => node.column === "type");
    const right = nodes.filter((node) => node.column === "fn");
    left.forEach((node, index) => {
      node.x = 16;
      node.y = 16 + index * 54;
    });
    right.forEach((node, index) => {
      node.x = 320;
      node.y = 16 + index * 54;
    });
  }

  function layoutAndDraw(nodes, onOpen) {
    const cols = Math.max(1, Math.min(4, nodes.length || 1));
    nodes.forEach((node, index) => {
      node.x = 16 + (index % cols) * 230;
      node.y = 16 + Math.floor(index / cols) * 62;
      node.w = 214;
      node.h = 52;
    });
    const width = Math.max(700, cols * 230 + 20);
    const height = Math.max(420, Math.ceil(nodes.length / cols) * 62 + 30);
    const color = heatScale(nodes.map((node) => node.score || 0));
    svg = mountSvg(width, height, false);
    for (const node of nodes) {
      rectNode(node, color(node.score || 0), state.selected && state.selected.id === node.id, () => {
        state.selected = node;
        render();
      }, () => onOpen(node));
    }
  }

  function shortName(name) {
    return String(name || "").replace(/^@autopilot\//, "").replace(/^autopilot-/, "");
  }

  function mountSvg(width, height, fit) {
    const previous = document.getElementById("canvas");
    if (previous) previous.remove();
    const table = document.getElementById("table-wrap");
    if (table) table.remove();
    const canvas = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    canvas.setAttribute("id", "canvas");
    canvas.setAttribute("viewBox", `0 0 ${width} ${height}`);
    if (fit) canvas.setAttribute("class", "fit");
    else {
      canvas.setAttribute("width", String(width));
      canvas.setAttribute("height", String(height));
    }
    stage.insertBefore(canvas, note);
    enablePan(canvas);
    return canvas;
  }

  function enablePan(canvas) {
    let drag = null;
    canvas.addEventListener("pointerdown", (event) => {
      if (event.target !== canvas) return;
      drag = { x: event.clientX, y: event.clientY, vb: canvas.viewBox.baseVal };
      canvas.setPointerCapture(event.pointerId);
    });
    canvas.addEventListener("pointermove", (event) => {
      if (!drag) return;
      const box = canvas.getBoundingClientRect();
      const scale = drag.vb.width / box.width;
      const next = {
        x: drag.vb.x - (event.clientX - drag.x) * scale,
        y: drag.vb.y - (event.clientY - drag.y) * scale,
        w: drag.vb.width,
        h: drag.vb.height,
      };
      canvas.setAttribute("viewBox", `${next.x} ${next.y} ${next.w} ${next.h}`);
    });
    canvas.addEventListener("pointerup", () => {
      drag = null;
    });
    canvas.addEventListener("wheel", (event) => {
      event.preventDefault();
      const vb = canvas.viewBox.baseVal;
      const factor = event.deltaY > 0 ? 1.08 : 0.92;
      const box = canvas.getBoundingClientRect();
      const px = (event.clientX - box.left) / box.width;
      const py = (event.clientY - box.top) / box.height;
      const width = vb.width * factor;
      const height = vb.height * factor;
      const x = vb.x + (vb.width - width) * px;
      const y = vb.y + (vb.height - height) * py;
      canvas.setAttribute("viewBox", `${x} ${y} ${width} ${height}`);
    }, { passive: false });
  }

  function rectNode(node, fill, selected, onClick, onOpen) {
    const group = el("g", {}, svg);
    const rect = el("rect", {
      x: node.x, y: node.y, width: node.w, height: node.h, rx: 8,
      fill, stroke: selected ? "#ffffff" : "#0e141b", "stroke-width": selected ? 2 : 1,
    }, group);
    const label = el("text", { x: node.x + 8, y: node.y + 20, fill: "#f4f7fb", "font-size": 12 }, group);
    label.textContent = trim(node.label, 32);
    const detail = el("text", { x: node.x + 8, y: node.y + 38, fill: "#d5deea", "font-size": 11 }, group);
    detail.textContent = trim(node.sub || "", 36);
    group.style.cursor = "pointer";
    group.addEventListener("click", (event) => {
      event.stopPropagation();
      onClick();
    });
    if (onOpen) {
      group.addEventListener("dblclick", (event) => {
        event.stopPropagation();
        onOpen();
      });
    }
    return rect;
  }

  function drawBox(node, color) {
    if (node.kind === "unit") {
      rectNode(
        {
          x: node.x, y: node.y, w: node.w, h: node.h,
          label: shortName(node.unit.name),
          sub: `${node.unit.files} files · ${node.unit.loc} lines`,
        },
        color(unitScore(node.unit)),
        state.selected && state.selected.id === node.id,
        () => {
          state.selected = { kind: "unit", id: node.id };
          render();
        },
        () => openUnit(node.id),
      );
    } else {
      rectNode(
        {
          x: node.x, y: node.y, w: node.w, h: node.h,
          label: node.integration.name,
          sub: node.integration.category,
        },
        CATEGORY[node.integration.category] || "#3d4a5c",
        state.selected && state.selected.id === node.id,
        () => {
          state.selected = { kind: "integration", id: node.id };
          render();
        },
      );
    }
  }

  function linkPath(from, to, stroke, opacity, dashed) {
    const x1 = from.x + from.w;
    const y1 = from.y + from.h / 2;
    const x2 = to.x;
    const y2 = to.y + to.h / 2;
    const mid = (x1 + x2) / 2;
    const path = el("path", {
      d: `M ${x1} ${y1} C ${mid} ${y1}, ${mid} ${y2}, ${x2} ${y2}`,
      fill: "none",
      stroke,
      "stroke-width": 1.4,
      "stroke-opacity": opacity,
      "stroke-dasharray": dashed ? "4 3" : "none",
    }, svg);
    return path;
  }

  function renderHotspots() {
    markSubnav();
    tree.innerHTML = "";
    const heading = el("div", { class: "about" }, tree);
    heading.style.padding = "8px 10px";
    heading.textContent = "Worst first. Score = revisions × complexity. Area on the map is size; color is how often the file changes.";
    const ranked = visibleFiles().slice().sort((a, b) => b.score - a.score).slice(0, 40);
    const max = ranked[0] ? Math.sqrt(ranked[0].score) : 1;
    ranked.forEach((file, index) => {
      const row = el("div", { class: "rank" }, tree);
      if (state.selected && state.selected.path === file.path) row.classList.add("selected");
      const n = el("div", { class: "meta" }, row);
      n.textContent = String(index + 1);
      const body = el("div", {}, row);
      const name = el("div", { class: "name" }, body);
      name.textContent = file.path;
      const bar = el("div", { class: "bar" }, body);
      const fill = el("span", {}, bar);
      fill.style.width = `${Math.max(6, (Math.sqrt(file.score) / max) * 100)}%`;
      const meta = el("div", { class: "meta" }, body);
      meta.textContent = `${file.score} · ${file.rev} revisions · ccn ${file.ccn}`;
      row.addEventListener("click", () => selectFile(file.path));
    });
    drawCrumbHot();
    if (state.sub === "coupling") drawCoupling();
    else if (state.sub === "functions") drawFunctions();
    else drawPack();
    if (state.selected && state.selected.path) fillHotInspector(hotByPath.get(state.selected.path) || state.selected);
    else fillBlurb();
  }

  function visibleFiles() {
    return (MODEL.files || []).filter((file) => {
      if (state.hideTests && file.test) return false;
      if (state.query && !matches(file.path) && !matches(file.owner)) return false;
      return true;
    });
  }

  function markSubnav() {
    nav.querySelectorAll("button").forEach((button) => {
      button.classList.toggle("active", button.dataset.sub === state.sub);
    });
  }

  function drawCrumbHot() {
    crumb.innerHTML = "";
    const legend = el("div", { class: "legend" }, crumb);
    const swatch = el("span", { class: "swatch" }, legend);
    const label = el("span", {}, legend);
    label.textContent = state.color === "age"
      ? "Recent change is red · quiet files are blue"
      : state.color === "own"
        ? "Purple means one author owns the added lines"
        : "Blue changes rarely · red changes the most";
    void swatch;
    toggle("Color: change frequency", "rev");
    toggle("Color: age", "age");
    toggle("Color: ownership", "own");
    const tests = el("button", { type: "button" }, crumb);
    tests.textContent = state.hideTests ? "Show tests" : "Hide tests";
    tests.addEventListener("click", () => {
      state.hideTests = !state.hideTests;
      render();
    });
    const sizing = el("button", { type: "button" }, crumb);
    sizing.textContent = state.size === "loc" ? "Size: lines" : "Size: complexity";
    sizing.addEventListener("click", () => {
      state.size = state.size === "loc" ? "ccn" : "loc";
      render();
    });
  }

  function toggle(label, mode) {
    const button = el("button", { type: "button" }, crumb);
    button.textContent = label;
    if (state.color === mode) button.classList.add("active");
    button.addEventListener("click", () => {
      state.color = mode;
      render();
    });
  }

  function selectFile(path) {
    const file = hotByPath.get(path);
    state.selected = file || { path };
    if (state.sub !== "map") {
      state.sub = "map";
      writeHash();
    }
    writeHash(path);
    render();
  }

  function drawPack() {
    const files = visibleFiles();
    const width = stage.clientWidth || 960;
    const height = stage.clientHeight || 720;
    const data = packData(files);
    const root = d3.pack().size([width, height]).padding(3)(
      d3.hierarchy(data).sum((node) => node.size || 0).sort((a, b) => b.value - a.value),
    );
    const values = files.map((file) => (state.color === "own" ? file.ownership : state.color === "age" ? file.age : file.rev));
    const scale = heatScale(values.map((value) => value || 0));
    svg = mountSvg(width, height, true);
    const focus = { node: root };
    const colorOf = (node) => {
      if (node.data.file) {
        const chosen = fileColor(node.data.file);
        if (chosen) return chosen;
        return scale(node.data.file.rev || 0);
      }
      let loc = 0;
      let weighted = 0;
      node.leaves().forEach((leaf) => {
        const file = leaf.data.file;
        if (!file) return;
        loc += file.loc || 1;
        weighted += (file.rev || 0) * (file.loc || 1);
      });
      const average = loc ? weighted / loc : 0;
      return scale(average);
    };
    const nodes = svg.append ? null : null;
    void nodes;
    const group = document.createElementNS("http://www.w3.org/2000/svg", "g");
    svg.appendChild(group);
    root.each((node) => {
      const circle = el("circle", {
        r: node.r,
        fill: colorOf(node),
        "fill-opacity": node.children ? 0.35 : 0.95,
        stroke: node.data.file && state.selected && state.selected.path === node.data.path ? "#ffffff" : "#0e141b",
        "stroke-width": node.children ? 2 : 1,
      }, group);
      circle.setAttribute("transform", `translate(${node.x},${node.y})`);
      circle.style.cursor = "pointer";
      circle.addEventListener("click", (event) => {
        event.stopPropagation();
        if (node.data.file) {
          state.selected = node.data.file;
          fillHotInspector(node.data.file);
          zoomTo(node.parent || node);
          highlight();
        } else {
          zoomTo(node);
        }
      });
      node.circle = circle;
    });
    root.each((node) => {
      if (!node.parent) return;
      const text = el("text", { class: "pack-label", "text-anchor": "middle" }, group);
      text.textContent = node.data.name;
      text.setAttribute("transform", `translate(${node.x},${node.y})`);
      text.style.display = node.parent === root ? "block" : "none";
      node.label = text;
    });
    function highlight() {
      root.each((node) => {
        if (!node.circle || !node.data.file) return;
        const on = state.selected && state.selected.path === node.data.path;
        node.circle.setAttribute("stroke", on ? "#ffffff" : "#0e141b");
        node.circle.setAttribute("stroke-width", on ? 3 : 1);
      });
    }
    function zoomTo(target) {
      const k = Math.min(width, height) / (target.r * 2 || 1);
      const tx = width / 2 - target.x * k;
      const ty = height / 2 - target.y * k;
      group.setAttribute("transform", `translate(${tx},${ty}) scale(${k})`);
      root.each((node) => {
        if (!node.label) return;
        const show = node.parent === target || (target.data.file && node === target);
        node.label.style.display = show ? "block" : "none";
      });
      focus.node = target;
    }
    svg.addEventListener("click", () => {
      if (focus.node && focus.node.parent) zoomTo(focus.node.parent);
    });
    if (state.selected && state.selected.path) {
      let found = null;
      root.each((node) => {
        if (node.data.path === state.selected.path) found = node;
      });
      if (found) zoomTo(found.parent || found);
    }
    note.textContent = "Click a circle to open it. Click the background to go up. The list on the left is ranked by hotspot score.";
    highlight();
  }

  function packData(files) {
    const root = { name: "autopilot", children: [] };
    const dirs = new Map([["", root]]);
    function ensure(path) {
      if (dirs.has(path)) return dirs.get(path);
      const parentPath = path.split("/").slice(0, -1).join("/");
      const node = { name: path.split("/").pop(), path, children: [] };
      ensure(parentPath).children.push(node);
      dirs.set(path, node);
      return node;
    }
    for (const file of files) {
      const parts = file.path.split("/");
      const dir = parts.slice(0, -1).join("/");
      ensure(dir).children.push({
        name: parts[parts.length - 1],
        path: file.path,
        file,
        size: Math.max(state.size === "ccn" ? file.ccn : file.loc, 1),
      });
    }
    return root;
  }

  function drawCoupling() {
    const pairs = (MODEL.couples || []).slice(0, 70);
    note.textContent = pairs.length
      ? "Files that change in the same commits. Line thickness is the coupling degree. Bulk commits (more than 30 files) are ignored."
      : "No file pairs passed the coupling threshold.";
    const ids = [];
    pairs.forEach((pair) => {
      if (!ids.includes(pair.a)) ids.push(pair.a);
      if (!ids.includes(pair.b)) ids.push(pair.b);
    });
    const width = stage.clientWidth || 960;
    const height = stage.clientHeight || 720;
    svg = mountSvg(width, height, true);
    const color = heatScale(ids.map((id) => (hotByPath.get(id) || {}).rev || 0));
    const nodes = ids.map((id) => ({ id, file: hotByPath.get(id) }));
    const links = pairs.map((pair) => ({ source: pair.a, target: pair.b, degree: pair.degree, shared: pair.shared }));
    simulation = d3.forceSimulation(nodes)
      .force("link", d3.forceLink(links).id((node) => node.id).distance(90).strength((link) => Math.min(1, link.degree)))
      .force("charge", d3.forceManyBody().strength(-220))
      .force("center", d3.forceCenter(width / 2, height / 2))
      .force("collide", d3.forceCollide(36));
    const linkEls = links.map((link) => el("line", {
      stroke: "#8aa0b8",
      "stroke-width": 1 + link.degree * 3,
      "stroke-opacity": 0.7,
    }, svg));
    const groups = nodes.map((node) => {
      const group = el("g", {}, svg);
      el("circle", { r: 16, fill: color((node.file && node.file.rev) || 0), stroke: "#0e141b" }, group);
      const text = el("text", { y: 28, "text-anchor": "middle", fill: "#e8eef6", "font-size": 10 }, group);
      text.textContent = trim((node.id.split("/").pop() || ""), 22);
      group.style.cursor = "pointer";
      group.addEventListener("click", (event) => {
        event.stopPropagation();
        state.selected = node.file || { path: node.id };
        fillHotInspector(state.selected);
      });
      return group;
    });
    simulation.on("tick", () => {
      links.forEach((link, index) => {
        linkEls[index].setAttribute("x1", link.source.x);
        linkEls[index].setAttribute("y1", link.source.y);
        linkEls[index].setAttribute("x2", link.target.x);
        linkEls[index].setAttribute("y2", link.target.y);
      });
      nodes.forEach((node, index) => {
        groups[index].setAttribute("transform", `translate(${node.x},${node.y})`);
      });
    });
  }

  function drawFunctions() {
    const previous = document.getElementById("canvas");
    if (previous) previous.remove();
    note.textContent = "Functions with cyclomatic complexity ≥ 10 or at least 80 lines. Click a header to sort.";
    let wrap = document.getElementById("table-wrap");
    if (wrap) wrap.remove();
    wrap = el("div", { id: "table-wrap" }, stage);
    const table = el("table", {}, wrap);
    const head = el("tr", {}, el("thead", {}, table));
    const columns = [
      ["ccn", "Complexity"],
      ["nloc", "Lines"],
      ["params", "Params"],
      ["nesting", "Nesting"],
      ["name", "Function"],
      ["path", "File"],
    ];
    for (const [key, label] of columns) {
      const cell = el("th", {}, head);
      cell.textContent = label + (state.sortKey === key ? (state.sortDir < 0 ? " ↓" : " ↑") : "");
      cell.addEventListener("click", () => {
        if (state.sortKey === key) state.sortDir *= -1;
        else {
          state.sortKey = key;
          state.sortDir = key === "name" || key === "path" ? 1 : -1;
        }
        drawFunctions();
      });
    }
    const body = el("tbody", {}, table);
    const rows = (MODEL.functions || []).filter((row) => !state.query || matches(row.path) || matches(row.name));
    rows.sort((a, b) => {
      const left = a[state.sortKey];
      const right = b[state.sortKey];
      if (left < right) return -1 * state.sortDir;
      if (left > right) return 1 * state.sortDir;
      return 0;
    });
    for (const row of rows) {
      const tr = el("tr", {}, body);
      tr.style.cursor = "pointer";
      for (const key of ["ccn", "nloc", "params", "nesting", "name", "path"]) {
        const cell = el("td", {}, tr);
        cell.textContent = key === "name" ? `${row.name}:${row.line}` : String(row[key]);
      }
      tr.addEventListener("click", () => {
        state.selected = hotByPath.get(row.path) || { path: row.path };
        fillHotInspector(state.selected, row);
      });
    }
  }

  function fillBlurb() {
    side.innerHTML = "";
    el("h2", {}, side).textContent = VIEW === "structure" ? "How to read this" : "How to read the hotspots";
    const text = el("p", { class: "about" }, side);
    if (VIEW === "structure") {
      text.textContent = "Crates and packages are grouped the way the repo is built. Dashed lines run to an external system (GitHub, a model harness, a database). Solid lines are in-repo dependencies; turn them all on if you want the full web, or click one crate to see its own. Double-click to go from the system to a folder to a file, then to the functions in that file.";
    } else {
      text.textContent = MODEL.meta.formula + ". " + MODEL.meta.coupling + ". The history of this checkout is short, so “old” means the first days of the repository, not years.";
    }
    authorBlock();
  }

  function authorBlock() {
    if (!MODEL.authors) return;
    el("h3", {}, side).textContent = "Who has changed it";
    for (const author of MODEL.authors) {
      const line = el("div", {}, side);
      const alias = author.aliases && author.aliases.length ? ` (also ${author.aliases.join(", ")})` : "";
      line.textContent = `${author.name}${alias} — ${author.commits} commits, ${author.added} lines added${author.bot ? " · bot" : ""}`;
    }
  }

  function fillUnitInspector(unit) {
    side.innerHTML = "";
    el("h2", {}, side).textContent = unit.name;
    const kv = el("div", { class: "kv" }, side);
    pair(kv, "Kind", unit.kind);
    pair(kv, "Path", unit.path);
    pair(kv, "Files", String(unit.files));
    pair(kv, "Lines", String(unit.loc));
    pair(kv, "Complexity", String(unit.ccn));
    if (unit.deps && unit.deps.length) {
      el("h3", {}, side).textContent = "Depends on";
      const list = el("ul", { class: "plain" }, side);
      unit.deps.forEach((id) => {
        const item = el("li", {}, list);
        const button = el("button", { type: "button" }, item);
        button.textContent = id;
        button.addEventListener("click", () => openUnit(id));
      });
    }
    integrationList(unit.integrations || []);
    if (unit.externals && unit.externals.length) {
      el("h3", {}, side).textContent = "External libraries";
      const line = el("div", { class: "about" }, side);
      const extra = unit.externalCount > unit.externals.length ? ` (+${unit.externalCount - unit.externals.length} more)` : "";
      line.textContent = unit.externals.join(", ") + extra;
    }
  }

  function fillIntegrationInspector(integration) {
    side.innerHTML = "";
    el("h2", {}, side).textContent = integration.name;
    const chip = el("div", { class: "flags" }, side);
    const flag = el("span", { class: "flag" }, chip);
    flag.textContent = integration.category;
    flag.style.background = CATEGORY[integration.category] || "#243041";
    flag.style.color = "#1a1208";
    el("p", {}, side).textContent = integration.blurb;
    const units = (MODEL.units || []).filter((unit) => (unit.integrations || []).includes(integration.id));
    el("h3", {}, side).textContent = "Crates and packages";
    const list = el("ul", { class: "plain" }, side);
    units.forEach((unit) => {
      const item = el("li", {}, list);
      const button = el("button", { type: "button" }, item);
      button.textContent = `${unit.name} (${unit.path})`;
      button.addEventListener("click", () => openUnit(unit.id));
    });
    const files = (MODEL.modules || []).filter((mod) => (mod.integrations || []).includes(integration.id));
    el("h3", {}, side).textContent = `${files.length} files`;
    const fileList = el("ul", { class: "plain" }, side);
    files.slice(0, 30).forEach((mod) => {
      const item = el("li", {}, fileList);
      const button = el("button", { type: "button" }, item);
      button.textContent = mod.path;
      button.addEventListener("click", () => openFile(mod.path));
    });
    if (files.length > 30) {
      const more = el("div", { class: "about" }, side);
      more.textContent = `And ${files.length - 30} more. Search for the path.`;
    }
  }

  function fillDirInspector(dir) {
    side.innerHTML = "";
    el("h2", {}, side).textContent = dir.name;
    const kv = el("div", { class: "kv" }, side);
    pair(kv, "Path", dir.path);
    pair(kv, "Files", String(dir.files));
    pair(kv, "Lines", String(dir.loc));
    pair(kv, "Complexity", String(dir.ccn));
    pair(kv, "Hotspot score", String(dir.score));
  }

  function fillFileInspector(path) {
    const mod = moduleByPath.get(path);
    const hot = hotByPath.get(path);
    side.innerHTML = "";
    el("h2", {}, side).textContent = path.split("/").pop();
    const pathLine = el("div", { class: "about" }, side);
    pathLine.textContent = path;
    if (hot) flagRow(hot.flags);
    const kv = el("div", { class: "kv" }, side);
    if (mod) {
      pair(kv, "Lines", String(mod.loc));
      pair(kv, "Complexity", String(mod.ccn));
      pair(kv, "Revisions", String(mod.rev || 0));
      if (mod.owner) pair(kv, "Main author", `${mod.owner} (${Math.round((mod.ownership || 0) * 100)}%)`);
    }
    integrationList((mod && mod.integrations) || []);
    const link = el("p", {}, side);
    const anchor = el("a", { href: `hotspots.html#file/${encodeURI(path)}` }, link);
    anchor.textContent = "Open in the hotspot graph";
    const fns = (itemsByFile.get(path) || []).filter((item) => item.kind === "fn").sort((a, b) => b.ccn - a.ccn).slice(0, 8);
    if (fns.length) {
      el("h3", {}, side).textContent = "Most complex functions";
      const list = el("ul", { class: "plain" }, side);
      fns.forEach((item) => {
        const li = el("li", {}, list);
        li.textContent = `${item.name} · ccn ${item.ccn} · line ${item.line}`;
      });
    }
  }

  function fillItemInspector(item) {
    side.innerHTML = "";
    el("h2", {}, side).textContent = item.name;
    const kv = el("div", { class: "kv" }, side);
    pair(kv, "Kind", item.kind + (item.pub ? " · pub" : ""));
    pair(kv, "Line", String(item.line));
    pair(kv, "Lines", String(item.nloc));
    pair(kv, "Complexity", String(item.ccn));
    pair(kv, "File", item.file);
    if (item.signature) {
      el("h3", {}, side).textContent = "Signature";
      el("code", {}, side).textContent = item.signature;
    }
    const calls = (item.calls || []).map((id) => itemById[id]).filter(Boolean);
    if (calls.length) {
      el("h3", {}, side).textContent = "Calls";
      const list = el("ul", { class: "plain" }, side);
      calls.forEach((target) => addItemLink(list, target));
    }
    const callers = (callersOf.get(item.id) || []).map((id) => itemById[id]).filter(Boolean).slice(0, 16);
    if (callers.length) {
      el("h3", {}, side).textContent = "Called by";
      const list = el("ul", { class: "plain" }, side);
      callers.forEach((target) => addItemLink(list, target));
    }
  }

  function addItemLink(list, target) {
    const li = el("li", {}, list);
    const button = el("button", { type: "button" }, li);
    button.textContent = `${target.name} (${target.file.split("/").pop()}:${target.line})`;
    button.addEventListener("click", () => openFile(target.file));
  }

  function fillHotInspector(file, fn) {
    if (!file) return;
    side.innerHTML = "";
    el("h2", {}, side).textContent = (file.path || "").split("/").pop() || "File";
    el("div", { class: "about" }, side).textContent = file.path || "";
    flagRow(file.flags || []);
    const kv = el("div", { class: "kv" }, side);
    pair(kv, "Hotspot score", String(file.score || 0));
    pair(kv, "Revisions", String(file.rev || 0));
    pair(kv, "Complexity", String(file.ccn || 0));
    pair(kv, "Worst function", String(file.maxCcn || 0));
    pair(kv, "Lines", String(file.loc || 0));
    pair(kv, "Added / deleted", `${file.added || 0} / ${file.deleted || 0}`);
    pair(kv, "Last change", file.last || "—");
    pair(kv, "Age", file.age == null ? "—" : `${file.age} days`);
    pair(kv, "First seen", file.first || "—");
    if (file.authors && file.authors.length) {
      el("h3", {}, side).textContent = "Added lines";
      const bar = el("div", { class: "owner" }, side);
      const total = file.authors.reduce((sum, author) => sum + author.added, 0) || 1;
      const palette = ["#f0a35e", "#8ec8ff", "#5dcaa5", "#b9a3f5"];
      file.authors.forEach((author, index) => {
        const span = el("span", {}, bar);
        span.style.width = `${(author.added / total) * 100}%`;
        span.style.background = palette[index % palette.length];
        span.title = `${author.name} ${author.added}`;
      });
      file.authors.forEach((author) => {
        const line = el("div", {}, side);
        line.textContent = `${author.name} · ${author.added} lines (${Math.round((author.added / total) * 100)}%)`;
      });
    }
    if (file.coupled && file.coupled.length) {
      el("h3", {}, side).textContent = "Changes with";
      const list = el("ul", { class: "plain" }, side);
      file.coupled.forEach((link) => {
        const li = el("li", {}, list);
        const button = el("button", { type: "button" }, li);
        button.textContent = `${link.path} · ${Math.round(link.degree * 100)}% (${link.shared})`;
        button.addEventListener("click", () => selectFile(link.path));
      });
    }
    const fns = (MODEL.functions || []).filter((row) => row.path === file.path).slice(0, 8);
    if (fns.length) {
      el("h3", {}, side).textContent = "Complex functions here";
      const list = el("ul", { class: "plain" }, side);
      fns.forEach((row) => {
        const li = el("li", {}, list);
        li.textContent = `${row.name}:${row.line} · ccn ${row.ccn} · ${row.nloc} lines`;
      });
    }
    if (fn) {
      el("h3", {}, side).textContent = "Selected function";
      el("div", {}, side).textContent = `${fn.name} line ${fn.line}, complexity ${fn.ccn}, ${fn.nloc} lines, nesting ${fn.nesting}`;
    }
    const link = el("p", {}, side);
    const anchor = el("a", { href: `structure.html#file/${encodeURI(file.path || "")}` }, link);
    anchor.textContent = "Open in the structure graph";
  }

  function integrationList(ids) {
    if (!ids.length) return;
    el("h3", {}, side).textContent = "Integrations";
    const row = el("div", { class: "flags" }, side);
    ids.forEach((id) => {
      const integration = integrationById.get(id);
      const chip = el("span", { class: "flag" }, row);
      chip.textContent = integration ? integration.name : id;
    });
  }

  function flagRow(flags) {
    if (!flags || !flags.length) return;
    const row = el("div", { class: "flags" }, side);
    flags.forEach((flag) => {
      const chip = el("span", { class: `flag ${flag}` }, row);
      chip.textContent = flag;
    });
  }

  function pair(parent, key, value) {
    const k = el("span", {}, parent);
    k.textContent = key;
    const v = el("div", {}, parent);
    v.textContent = value;
  }

  function trim(text, max) {
    text = String(text || "");
    return text.length > max ? text.slice(0, max - 1) + "…" : text;
  }

  function writeHash(path) {
    if (VIEW === "hotspots") {
      if (path) history.replaceState(null, "", `#file/${encodeURI(path)}`);
      else if (state.sub && state.sub !== "map") history.replaceState(null, "", `#${state.sub}`);
      else history.replaceState(null, "", "#map");
      return;
    }
    const here = state.stack[state.stack.length - 1];
    if (here.type === "file") history.replaceState(null, "", `#file/${encodeURI(here.path)}`);
    else if (here.type === "unit") history.replaceState(null, "", `#unit/${encodeURIComponent(here.id)}`);
    else if (here.type === "dir") history.replaceState(null, "", `#dir/${encodeURI(here.path)}`);
    else history.replaceState(null, "", "#system");
  }

  function readHash() {
    const hash = decodeURI(location.hash.replace(/^#/, ""));
    if (VIEW === "hotspots") {
      if (hash === "coupling" || hash === "functions" || hash === "map") state.sub = hash;
      if (hash.startsWith("file/")) {
        state.sub = "map";
        const path = hash.slice(5);
        state.selected = hotByPath.get(path) || { path };
      }
      return;
    }
    if (hash.startsWith("file/")) openFile(hash.slice(5));
    else if (hash.startsWith("unit/")) openUnit(decodeURIComponent(hash.slice(5)));
    else if (hash.startsWith("dir/")) {
      const path = hash.slice(4);
      state.stack = [{ type: "system", label: "System" }, { type: "dir", path, label: path.split("/").pop() }];
    }
  }

  // scoreSum is used while sorting units before the helper exists as a method.
  for (const unit of MODEL.units || []) {
    unit.scoreSum = () => unitScore(unit);
  }

  readHash();
  const hash = location.hash;
  const already = VIEW === "structure" && (hash.startsWith("#file/") || hash.startsWith("#unit/"));
  if (!already) render();
})();
