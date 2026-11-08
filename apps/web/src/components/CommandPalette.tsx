import { useEffect, useMemo, useState } from "react";
import { store, type UiState } from "../lib/store";
import * as I from "./icons";

interface Item {
  id: string;
  label: string;
  type: string;
  run: () => void;
}

export function CommandPalette({ state }: { state: UiState }) {
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);

  const close = () => store.set({ paletteOpen: false });

  const items = useMemo<Item[]>(() => {
    const actions: Item[] = [
      {
        id: "new-task",
        label: "New task",
        type: "Action",
        run: () => store.set({ paletteOpen: false, composerOpen: true }),
      },
      {
        id: "toggle-mode",
        label: state.mode === "focus" ? "Switch to Monitor" : "Switch to Focus",
        type: "Action",
        run: () => store.set({ paletteOpen: false, mode: state.mode === "focus" ? "monitor" : "focus" }),
      },
      {
        id: "all-work",
        label: "All Work",
        type: "Project",
        run: () => store.set({ paletteOpen: false, projectId: "all" }),
      },
    ];

    const projects: Item[] = state.projects.map((p) => ({
      id: `project-${p.id}`,
      label: p.name,
      type: "Project",
      run: () => store.set({ paletteOpen: false, projectId: p.id }),
    }));

    const workstreams: Item[] = state.workstreams.map((w) => ({
      id: `ws-${w.id}`,
      label: w.title,
      type: "Workstream",
      run: () => {
        store.set({ paletteOpen: false, selectedId: w.id });
        if (state.mode === "monitor") store.set({ mode: "focus" });
      },
    }));

    return [...actions, ...projects, ...workstreams];
  }, [state.projects, state.workstreams, state.mode]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return items.slice(0, 12);
    return items.filter((i) => i.label.toLowerCase().includes(q)).slice(0, 12);
  }, [items, query]);

  useEffect(() => {
    setActive(0);
  }, [query]);

  const choose = (item: Item | undefined) => {
    if (!item) return;
    item.run();
  };

  return (
    <div className="overlay" onMouseDown={(e) => e.target === e.currentTarget && close()}>
      <div className="modal palette" role="dialog" aria-label="Command palette">
        <div className="modal-head" style={{ padding: "12px 16px" }}>
          <I.IconSearch size={15} />
          <input
            autoFocus
            value={query}
            placeholder="Search workstreams, projects, actions…"
            style={{ flex: 1, border: "none", background: "none" }}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Escape") close();
              if (e.key === "ArrowDown") {
                e.preventDefault();
                setActive((a) => Math.min(a + 1, filtered.length - 1));
              }
              if (e.key === "ArrowUp") {
                e.preventDefault();
                setActive((a) => Math.max(a - 1, 0));
              }
              if (e.key === "Enter") {
                e.preventDefault();
                choose(filtered[active]);
              }
            }}
          />
          <span className="kbd">esc</span>
        </div>
        <div className="palette-list">
          {filtered.length === 0 && <div className="empty-note">No matches.</div>}
          {filtered.map((item, index) => (
            <button
              key={item.id}
              className="palette-item"
              data-active={index === active}
              onMouseEnter={() => setActive(index)}
              onClick={() => choose(item)}
            >
              <span>{item.label}</span>
              <span className="type">{item.type}</span>
            </button>
          ))}
        </div>
      </div>
    </div>
  );
}
