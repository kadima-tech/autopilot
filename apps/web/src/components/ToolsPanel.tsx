import { useCallback, useEffect, useMemo, useState } from "react";
import {
  TOOL_ROLES,
  TOOL_ROLE_LABELS,
  type ProjectView,
  type ToolDefinitionView,
  type ToolGrantView,
  type ToolParameter,
  type ToolRole,
  type ToolScopeKind,
  type ToolSecretRefView,
} from "@autopilot/contracts";

async function jsonRequest<T>(
  path: string,
  init?: RequestInit,
): Promise<{ ok: true; value: T } | { ok: false; error: string }> {
  try {
    const response = await fetch(path, {
      ...init,
      headers: { "content-type": "application/json", ...(init?.headers ?? {}) },
    });
    const json = await response.json().catch(() => ({}));
    if (!response.ok) {
      return {
        ok: false,
        error:
          typeof json.error === "string"
            ? json.error
            : `The tool request failed (HTTP ${response.status}).`,
      };
    }
    return { ok: true, value: json as T };
  } catch {
    return { ok: false, error: "Autopilot's control plane is not responding." };
  }
}

function activeGrants(tool: ToolDefinitionView): ToolGrantView[] {
  return tool.grants.filter((grant) => !grant.revokedAt);
}

function scopeLabel(grant: ToolGrantView, project: ProjectView): string {
  if (grant.scopeKind === "project") return grant.scopeId === project.id ? "This project" : grant.scopeLabel;
  return TOOL_ROLE_LABELS[grant.scopeId as ToolRole] ?? grant.scopeLabel;
}

function parameterSummary(parameters: ToolParameter[]): string {
  if (parameters.length === 0) return "No parameters";
  return parameters
    .map((entry) => `${entry.name}${entry.required ? "" : "?"}:${entry.type}${entry.secret ? " (secret)" : ""}`)
    .join(", ");
}

/**
 * The project's agent toolbox.
 *
 * The library is install-wide, the grants are not. A role grant follows that
 * role into every project; a project grant applies to every agent in this one.
 * The panel deliberately shows the call contract and the secret *reference*,
 * never a value.
 */
export function ToolsPanel({ project }: { project: ProjectView }) {
  const [tools, setTools] = useState<ToolDefinitionView[]>([]);
  const [refs, setRefs] = useState<ToolSecretRefView[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [editor, setEditor] = useState<{ tool: ToolDefinitionView | null } | null>(null);
  const [granting, setGranting] = useState<{ toolId: string | null } | null>(null);

  const load = useCallback(async () => {
    setError(null);
    const [toolResult, secretResult] = await Promise.all([
      jsonRequest<{ tools: ToolDefinitionView[] }>(
        `/api/tools?projectId=${encodeURIComponent(project.id)}`,
      ),
      jsonRequest<{ refs: ToolSecretRefView[] }>(
        `/api/tools/secrets?projectId=${encodeURIComponent(project.id)}`,
      ),
    ]);
    if (!toolResult.ok) {
      setError(toolResult.error);
      return;
    }
    setTools(toolResult.value.tools ?? []);
    if (secretResult.ok) setRefs(secretResult.value.refs ?? []);
    setLoaded(true);
  }, [project.id]);

  useEffect(() => {
    setLoaded(false);
    setNote(null);
    void load();
  }, [load]);

  const visibleGrants = useMemo(
    () =>
      tools.flatMap((tool) =>
        activeGrants(tool)
          .filter(
            (grant) =>
              grant.scopeKind === "role" ||
              (grant.scopeKind === "project" && grant.scopeId === project.id),
          )
          .map((grant) => ({ tool, grant })),
      ),
    [project.id, tools],
  );

  const toolboxKeys = new Set(visibleGrants.map(({ tool }) => tool.key));
  const toolbox = tools.filter((tool) => toolboxKeys.has(tool.key));
  const pinnedBehind = visibleGrants.filter(({ tool, grant }) => grant.version < tool.currentVersion);

  const perform = async (key: string, action: () => Promise<{ ok: true } | { ok: false; error: string }>) => {
    setBusy(key);
    setError(null);
    setNote(null);
    try {
      const result = await action();
      if (!result.ok) {
        setError(result.error);
        return false;
      }
      await load();
      return true;
    } finally {
      setBusy(null);
    }
  };

  const revoke = (tool: ToolDefinitionView, grant: ToolGrantView) =>
    perform(`revoke:${grant.id}`, async () => {
      const result = await jsonRequest<{ ok: true }>(
        `/api/tools/${encodeURIComponent(tool.id)}/grants/${encodeURIComponent(grant.id)}`,
        { method: "DELETE" },
      );
      if (result.ok) setNote(`${tool.name} is no longer granted to ${scopeLabel(grant, project)}.`);
      return result;
    });

  const moveGrant = (tool: ToolDefinitionView, grant: ToolGrantView) =>
    perform(`move:${grant.id}`, async () => {
      const result = await jsonRequest<{ ok: true }>(
        `/api/tools/${encodeURIComponent(tool.id)}/grants`,
        {
          method: "POST",
          body: JSON.stringify({
            scopeKind: grant.scopeKind,
            scopeId: grant.scopeId,
            version: tool.currentVersion,
          }),
        },
      );
      if (result.ok) setNote(`${tool.name} moved to v${tool.currentVersion} for ${scopeLabel(grant, project)}.`);
      return result;
    });

  return (
    <div className="tool-surface">
      <section className="project-detail-panel project-detail-panel-wide">
        <div className="project-detail-panel-head">
          <span>Project toolbox</span>
          <span className="count">{toolbox.length}</span>
          <span className="grow" />
          <button className="btn" onClick={() => setGranting({ toolId: null })} disabled={busy !== null}>
            Add tool
          </button>
        </div>
        <p className="hint">
          Agents only see the tools granted here. A role grant follows that role into every project; a
          project grant applies to every agent in this project. Revoking takes effect on the next use.
        </p>
        {error ? <div className="banner" role="alert">{error}</div> : null}
        {note ? <div className="banner neutral">{note}</div> : null}
        {!loaded ? (
          <div className="project-detail-empty">Reading the shared tool library…</div>
        ) : toolbox.length === 0 ? (
          <div className="project-detail-empty">
            No tools are granted yet. Add one from the shared library — it stays unassigned until you do.
          </div>
        ) : (
          <div className="tool-list">
            {toolbox.map((tool) => {
              const grants = visibleGrants.filter((entry) => entry.tool.id === tool.id);
              return (
                <div className="tool-row" key={tool.id}>
                  <div className="tool-row-main">
                    <div className="tool-title">
                      <strong>{tool.name}</strong>
                      <span className="tag mono">{tool.key}</span>
                      <span className="tag muted">v{tool.currentVersion}</span>
                      {!tool.executable ? <span className="tag amber">management only</span> : null}
                    </div>
                    <div className="tool-meta">
                      <span className="mono">{tool.permission}</span>
                      <span>·</span>
                      <span>{parameterSummary(tool.parameters)}</span>
                    </div>
                    <div className="tool-chips">
                      {grants.map(({ grant }) => (
                        <span className="tool-chip" key={grant.id}>
                          {scopeLabel(grant, project)} · v{grant.version}
                          {grant.version < tool.currentVersion ? (
                            <button
                              className="tool-chip-action"
                              onClick={() => void moveGrant(tool, grant)}
                              disabled={busy !== null}
                              title={`Move this grant to v${tool.currentVersion}`}
                            >
                              use v{tool.currentVersion}
                            </button>
                          ) : null}
                          <button
                            className="tool-chip-remove"
                            onClick={() => void revoke(tool, grant)}
                            disabled={busy !== null}
                            aria-label={`Revoke ${tool.name} from ${scopeLabel(grant, project)}`}
                          >
                            ×
                          </button>
                        </span>
                      ))}
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
        )}
        {pinnedBehind.length > 0 ? (
          <p className="hint">
            {pinnedBehind.length} grant{pinnedBehind.length === 1 ? "" : "s"} still use an older definition.
            Moving a grant is explicit; a running worker keeps the version it started with.
          </p>
        ) : null}
      </section>

      <section className="project-detail-panel project-detail-panel-wide">
        <div className="project-detail-panel-head">
          <span>Shared tool library</span>
          <span className="count">{tools.length}</span>
          <span className="grow" />
          <button className="btn" onClick={() => setEditor({ tool: null })} disabled={busy !== null}>
            New tool
          </button>
        </div>
        <p className="hint">
          Defined once for every project. Editing appends an immutable version; existing grants stay on
          the version they pinned until you move them.
        </p>
        <div className="tool-list">
          {tools.map((tool) => (
            <details className="tool-card" key={tool.id}>
              <summary>
                <span className="tool-summary-main">
                  <strong>{tool.name}</strong>
                  <span className="mono faint">{tool.key}</span>
                </span>
                <span className="tool-summary-meta">
                  <span className="tag muted">v{tool.currentVersion}</span>
                  <span className="tag">{activeGrants(tool).length} grant{activeGrants(tool).length === 1 ? "" : "s"}</span>
                  {tool.secretRef ? <span className="tag">secret ref</span> : null}
                </span>
              </summary>
              <div className="tool-detail">
                <p>{tool.description || "No description yet."}</p>
                <div className="tool-meta">
                  <span className="mono">{tool.permission}</span>
                  <span>·</span>
                  <span>{parameterSummary(tool.parameters)}</span>
                </div>
                <div className="tool-meta">
                  <span>Versions:</span>
                  {tool.versions.map((version) => (
                    <span className="tag" key={version.version}>
                      v{version.version}
                      {version.version === tool.currentVersion ? " current" : ""}
                    </span>
                  ))}
                </div>
                <div className="tool-meta">
                  <span>Secret:</span>
                  {tool.secretRef ? (
                    <span className={tool.secretAvailable ? "green" : "faint"}>
                      {tool.secretRef} {tool.secretAvailable ? "(available)" : "(missing for this project)"}
                    </span>
                  ) : (
                    <span className="faint">none</span>
                  )}
                </div>
                <div className="tool-chips">
                  {activeGrants(tool).length === 0 ? (
                    <span className="hint">Not granted to any role or project.</span>
                  ) : (
                    activeGrants(tool).map((grant) => (
                      <span className="tool-chip" key={grant.id}>
                        {scopeLabel(grant, project)} · v{grant.version}
                        <button
                          className="tool-chip-remove"
                          onClick={() => void revoke(tool, grant)}
                          disabled={busy !== null}
                          aria-label={`Revoke ${tool.name} from ${scopeLabel(grant, project)}`}
                        >
                          ×
                        </button>
                      </span>
                    ))
                  )}
                </div>
                <div className="tool-actions">
                  <button
                    className="btn"
                    onClick={() => setGranting({ toolId: tool.id })}
                    disabled={busy !== null}
                  >
                    Grant tool
                  </button>
                  <button className="btn" onClick={() => setEditor({ tool })} disabled={busy !== null}>
                    Edit definition
                  </button>
                </div>
              </div>
            </details>
          ))}
        </div>
      </section>

      <section className="project-detail-panel project-detail-panel-wide">
        <div className="project-detail-panel-head">
          <span>Secret references</span>
          <span className="count">{refs.filter((ref) => ref.available).length}</span>
        </div>
        <p className="hint">
          Credentials stay in the existing secret store. A tool definition names one of these references;
          its value is never stored in a definition, shown in this panel, or written to a log.
        </p>
        <div className="tool-secret-list">
          {refs.map((ref) => (
            <span className={`tool-secret ${ref.available ? "" : "missing"}`} key={ref.ref}>
              <span className="mono">{ref.ref}</span>
              <span className="faint">{ref.label}</span>
              <span className={ref.available ? "green" : "faint"}>
                {ref.available ? "available" : "not configured"}
              </span>
            </span>
          ))}
        </div>
      </section>

      {editor ? (
        <ToolEditorDialog
          tool={editor.tool}
          project={project}
          refs={refs}
          onClose={() => setEditor(null)}
          onSaved={async (message) => {
            setEditor(null);
            setNote(message);
            await load();
          }}
        />
      ) : null}

      {granting ? (
        <GrantDialog
          tools={tools}
          project={project}
          initialToolId={granting.toolId}
          onClose={() => setGranting(null)}
          onSaved={async (message) => {
            setGranting(null);
            setNote(message);
            await load();
          }}
        />
      ) : null}
    </div>
  );
}

function ToolEditorDialog({
  tool,
  project,
  refs,
  onClose,
  onSaved,
}: {
  tool: ToolDefinitionView | null;
  project: ProjectView;
  refs: ToolSecretRefView[];
  onClose: () => void;
  onSaved: (message: string) => Promise<void>;
}) {
  const editing = Boolean(tool);
  const [name, setName] = useState(tool?.name ?? "");
  const [key, setKey] = useState(tool?.key ?? "");
  const [permission, setPermission] = useState(tool?.permission ?? "");
  const [description, setDescription] = useState(tool?.description ?? "");
  const [secretRef, setSecretRef] = useState(tool?.secretRef ?? "");
  const [parameters, setParameters] = useState(JSON.stringify(tool?.parameters ?? [], null, 2));
  const [moveGrants, setMoveGrants] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const save = async () => {
    let parsed: unknown;
    try {
      parsed = JSON.parse(parameters || "[]");
    } catch {
      setError("Parameters must be valid JSON.");
      return;
    }
    if (!Array.isArray(parsed)) {
      setError("Parameters must be a JSON array of parameter objects.");
      return;
    }
    setBusy(true);
    setError(null);
    const body = {
      ...(editing ? {} : { key: key.trim() }),
      name: name.trim(),
      permission: permission.trim(),
      description: description.trim(),
      parameters: parsed,
      secretRef: secretRef.trim() || null,
    };
    if (!editing) {
      const result = await jsonRequest<{ ok: true; tool: ToolDefinitionView }>("/api/tools", {
        method: "POST",
        body: JSON.stringify(body),
      });
      setBusy(false);
      if (!result.ok) {
        setError(result.error);
        return;
      }
      await onSaved(
        `Created ${name.trim()}. It is unassigned until you grant it to a role or to ${project.name}.`,
      );
      return;
    }
    const result = await jsonRequest<{ ok: true; currentVersion: number; affectedGrants: number }>(
      `/api/tools/${encodeURIComponent(tool!.id)}`,
      { method: "PUT", body: JSON.stringify(body) },
    );
    if (!result.ok) {
      setBusy(false);
      setError(result.error);
      return;
    }
    if (moveGrants) {
      const version = result.value.currentVersion;
      const liveGrants = tool!.grants.filter((entry) => !entry.revokedAt);
      for (const grant of liveGrants) {
        await jsonRequest(`/api/tools/${encodeURIComponent(tool!.id)}/grants`, {
          method: "POST",
          body: JSON.stringify({ scopeKind: grant.scopeKind, scopeId: grant.scopeId, version }),
        });
      }
      setBusy(false);
      await onSaved(`Saved v${version} for ${tool!.name} and moved ${liveGrants.length} grant(s).`);
      return;
    }
    setBusy(false);
    await onSaved(
      `Saved ${tool!.name} as v${result.value.currentVersion}; ${result.value.affectedGrants} grant(s) remain on their pinned version.`,
    );
  };

  return (
    <div className="overlay" onClick={onClose}>
      <div className="modal tool-modal" onClick={(event) => event.stopPropagation()}>
        <div className="modal-head">
          <span>{editing ? `Edit ${tool!.name}` : "New tool"}</span>
          <button className="btn ghost" onClick={onClose} disabled={busy}>
            Close
          </button>
        </div>
        <div className="modal-body">
          {error ? <div className="banner" role="alert">{error}</div> : null}
          <div className="field-row">
            <div className="field">
              <label htmlFor="tool-name">Name</label>
              <input id="tool-name" value={name} onChange={(event) => setName(event.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="tool-key">Key</label>
              <input
                id="tool-key"
                value={key}
                onChange={(event) => setKey(event.target.value)}
                placeholder="team.tool"
                disabled={editing}
              />
            </div>
          </div>
          <div className="field">
            <label htmlFor="tool-permission">Required permission</label>
            <input
              id="tool-permission"
              value={permission}
              onChange={(event) => setPermission(event.target.value)}
              placeholder="change_request:write"
            />
          </div>
          <div className="field">
            <label htmlFor="tool-description">Description</label>
            <textarea
              id="tool-description"
              rows={3}
              value={description}
              onChange={(event) => setDescription(event.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="tool-secret">Secret reference</label>
            <select id="tool-secret" value={secretRef} onChange={(event) => setSecretRef(event.target.value)}>
              <option value="">No secret</option>
              {refs.map((ref) => (
                <option value={ref.ref} key={ref.ref}>
                  {ref.ref} — {ref.label} {ref.available ? "" : "(not configured)"}
                </option>
              ))}
            </select>
            <span className="hint">
              The definition stores only this reference. Read it from the existing secret store at use
              time; never paste a value here.
            </span>
          </div>
          <div className="field">
            <label htmlFor="tool-parameters">Parameters (JSON)</label>
            <textarea
              id="tool-parameters"
              className="mono"
              rows={7}
              value={parameters}
              onChange={(event) => setParameters(event.target.value)}
            />
            <span className="hint">
              An array of {`{ name, type, description, required, secret? }`} entries. Marking a parameter
              secret requires a secret reference.
            </span>
          </div>
          {editing ? (
            <>
              <div className="banner neutral">
                Saving creates v{tool!.currentVersion + 1}. {tool!.grants.filter((grant) => !grant.revokedAt).length}{" "}
                live grant(s) currently use pinned versions.
              </div>
              <label className="check">
                <input
                  type="checkbox"
                  checked={moveGrants}
                  onChange={(event) => setMoveGrants(event.target.checked)}
                />
                Move those grants to the new version now
              </label>
            </>
          ) : null}
        </div>
        <div className="modal-foot">
          <button className="btn" onClick={onClose} disabled={busy}>
            Cancel
          </button>
          <button className="btn primary" onClick={() => void save()} disabled={busy || !name.trim() || !permission.trim()}>
            {busy ? "Saving…" : editing ? "Save as new version" : "Create tool"}
          </button>
        </div>
      </div>
    </div>
  );
}

function GrantDialog({
  tools,
  project,
  initialToolId,
  onClose,
  onSaved,
}: {
  tools: ToolDefinitionView[];
  project: ProjectView;
  initialToolId: string | null;
  onClose: () => void;
  onSaved: (message: string) => Promise<void>;
}) {
  const [toolId, setToolId] = useState(initialToolId ?? tools[0]?.id ?? "");
  const [scopeKind, setScopeKind] = useState<ToolScopeKind>("role");
  const [role, setRole] = useState<ToolRole>("engineering");
  const [version, setVersion] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const tool = tools.find((entry) => entry.id === toolId) ?? null;

  useEffect(() => {
    setVersion(tool ? String(tool.currentVersion) : "");
  }, [tool]);

  const save = async () => {
    if (!tool) return;
    setBusy(true);
    setError(null);
    const scopeId = scopeKind === "project" ? project.id : role;
    const result = await jsonRequest<{ ok: true; grant: ToolGrantView }>(
      `/api/tools/${encodeURIComponent(tool.id)}/grants`,
      {
        method: "POST",
        body: JSON.stringify({
          scopeKind,
          scopeId,
          version: version ? Number(version) : undefined,
        }),
      },
    );
    setBusy(false);
    if (!result.ok) {
      setError(result.error);
      return;
    }
    await onSaved(
      `${tool.name} granted to ${scopeKind === "project" ? project.name : TOOL_ROLE_LABELS[role]} at v${result.value.grant.version}.`,
    );
  };

  return (
    <div className="overlay" onClick={onClose}>
      <div className="modal tool-modal" onClick={(event) => event.stopPropagation()}>
        <div className="modal-head">
          <span>Grant a tool</span>
          <button className="btn ghost" onClick={onClose} disabled={busy}>
            Close
          </button>
        </div>
        <div className="modal-body">
          {error ? <div className="banner" role="alert">{error}</div> : null}
          <div className="field">
            <label htmlFor="grant-tool">Tool</label>
            <select id="grant-tool" value={toolId} onChange={(event) => setToolId(event.target.value)}>
              {tools.map((entry) => (
                <option value={entry.id} key={entry.id}>
                  {entry.name} — {entry.key} (v{entry.currentVersion})
                </option>
              ))}
            </select>
          </div>
          {tool && !tool.executable ? (
            <div className="banner neutral">
              This key has no runtime handler yet. The grant is recorded for the agent toolbox and will
              become callable when a runtime ships that handler.
            </div>
          ) : null}
          <div className="field">
            <label>Scope</label>
            <div className="tool-scope-row">
              <label className="check">
                <input
                  type="radio"
                  name="scope"
                  checked={scopeKind === "role"}
                  onChange={() => setScopeKind("role")}
                />
                Agent role
              </label>
              <label className="check">
                <input
                  type="radio"
                  name="scope"
                  checked={scopeKind === "project"}
                  onChange={() => setScopeKind("project")}
                />
                This project
              </label>
            </div>
            {scopeKind === "role" ? (
              <select value={role} onChange={(event) => setRole(event.target.value as ToolRole)}>
                {TOOL_ROLES.map((entry) => (
                  <option value={entry} key={entry}>
                    {TOOL_ROLE_LABELS[entry]}
                  </option>
                ))}
              </select>
            ) : (
              <span className="hint">
                Applies to every agent working in {project.name}. Project grants win over a role grant for
                the same tool.
              </span>
            )}
          </div>
          <div className="field">
            <label htmlFor="grant-version">Version</label>
            <select id="grant-version" value={version} onChange={(event) => setVersion(event.target.value)}>
              {(tool?.versions ?? []).map((entry) => (
                <option value={entry.version} key={entry.version}>
                  v{entry.version}
                  {entry.version === tool?.currentVersion ? " (current)" : ""}
                </option>
              ))}
            </select>
            <span className="hint">A grant pins this version. Editing the tool later does not move it.</span>
          </div>
        </div>
        <div className="modal-foot">
          <button className="btn" onClick={onClose} disabled={busy}>
            Cancel
          </button>
          <button className="btn primary" onClick={() => void save()} disabled={busy || !tool}>
            {busy ? "Granting…" : "Grant tool"}
          </button>
        </div>
      </div>
    </div>
  );
}
