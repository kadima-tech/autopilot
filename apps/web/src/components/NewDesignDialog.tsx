import { useState } from "react";
import { postCommand } from "../lib/api";
import { store, type UiState } from "../lib/store";

/** Capture intent first. The agent formalizes the brief; workflow choices stay in Design. */
export function NewDesignDialog({ state }: { state: UiState }) {
  const [projectId, setProjectId] = useState(state.projectId === "all" ? state.projects[0]?.id ?? "" : state.projectId);
  const [title, setTitle] = useState("");
  const [objective, setObjective] = useState("");
  const [entryRoute, setEntryRoute] = useState("");
  const [screens, setScreens] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const close = () => { if (!busy) store.set({ designNew: false }); };
  const submit = async () => {
    if (!title.trim() || !projectId) { setError("Choose a project and give the design a title."); return; }
    setBusy(true); setError(null);
    try {
      const screenList = screens.split(/[\n,]+/).map(value => value.trim()).filter(Boolean);
      const designContext = entryRoute.trim() || screenList.length > 0
        ? { route: entryRoute.trim(), screens: screenList, components: [], patterns: [], evidence: "" }
        : undefined;
      const result = await postCommand("projectTask.create", { projectId, title: title.trim(), objective,
        needsDesign: true, designMode: "html-prototype", ...(designContext ? { designContext } : {}) });
      if (!result.ok) throw new Error(result.error ?? "Could not create the design.");
      await store.refreshProjectTasks();
      const design = store.state.projectTasks.find(task => task.kind === "design" && task.designForTaskId === result.result?.taskId);
      store.set({ designNew: false, projectId });
      if (design) store.openDesignTask(design.id);
    } catch (err) { setError(err instanceof Error ? err.message : "Could not create the design."); }
    finally { setBusy(false); }
  };
  return <div className="overlay" onMouseDown={event => { if (event.currentTarget === event.target) close(); }}>
    <form className="modal new-design-modal" role="dialog" aria-modal="true" aria-label="New design"
      onSubmit={event => { event.preventDefault(); if (!busy) void submit(); }}>
      <div className="modal-head"><span>New design</span><button type="button" className="icon-btn" aria-label="Close" disabled={busy} onClick={close}>×</button></div>
      <div className="modal-body">
        <p className="hint">Start with the idea. Your design agent will work out the brief with you, draw four visual designs, and hand the one you pick to engineering.</p>
        <label className="field"><span>Project</span><select value={projectId} onChange={e => setProjectId(e.target.value)} required>
          {state.projects.map(project => <option key={project.id} value={project.id}>{project.name}</option>)}
        </select></label>
        <label className="field"><span>Title</span><input autoFocus value={title} onChange={e => setTitle(e.target.value)} maxLength={300} placeholder="A clearer checkout experience" required /></label>
        <label className="field"><span>What would you like to design?</span><textarea rows={5} value={objective} onChange={e => setObjective(e.target.value)} placeholder="Describe the problem, who it affects, and what you want to improve. Rough notes are fine." /></label>
        <div className="field-row">
          <label className="field"><span>Entry route (optional)</span><input value={entryRoute} onChange={e => setEntryRoute(e.target.value)} placeholder="/projects" /></label>
          <label className="field"><span>Screens in scope (optional)</span><textarea rows={3} value={screens} onChange={e => setScreens(e.target.value)} placeholder={"Design studio -> / [Design]\nempty board -> /board"} /></label>
        </div>
        <p className="hint">Name the existing screens this feature touches or sits between. Use "name &gt; /route [Click]" when a screen is reached by clicking rather than a URL. The design pass screenshots them at the current merged commit and inventories the components, tokens and conventions they use. If they cannot be captured, the artifact says what is missing and stays provisional.</p>
        <p className="hint">You’ll land in the Design studio. Use Start discovery there when you’re ready; the agent asks questions in the conversation.</p>
        {error ? <p className="banner" role="alert">{error}</p> : null}
      </div>
      <div className="modal-foot"><button type="button" className="btn" disabled={busy} onClick={close}>Cancel</button><button className="btn primary" disabled={busy || !projectId}>{busy ? "Creating…" : "Create design"}</button></div>
    </form>
  </div>;
}
