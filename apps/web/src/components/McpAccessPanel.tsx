import { useCallback, useEffect, useState } from "react";
import {
  MCP_DEFAULT_SCOPES,
  MCP_SCOPES,
  MCP_SCOPE_LABELS,
  type McpClientView,
  type McpGrantView,
  type McpScope,
  type ProjectView,
} from "@autopilot/contracts";
import { relativeTime } from "../lib/api";
import * as I from "./icons";

interface McpCallRow {
  id: string;
  client_name: string;
  tool: string;
  outcome: string;
  created_at: string;
}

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
            : `The MCP settings request failed (HTTP ${response.status}).`,
      };
    }
    return { ok: true, value: json as T };
  } catch {
    return { ok: false, error: "Autopilot's control plane is not responding." };
  }
}

/**
 * The small client access/grant surface for external MCP agents.
 *
 * It is deliberately a project settings tab, not a second admin console:
 * clients are named and token-scoped, grants are four checkboxes per project,
 * and revocation is one button. A freshly minted token is shown once and held
 * only in component state; it is never written to local storage or the URL.
 */
export function McpAccessPanel({ project }: { project: ProjectView }) {
  const [clients, setClients] = useState<McpClientView[]>([]);
  const [calls, setCalls] = useState<McpCallRow[]>([]);
  const [name, setName] = useState("");
  const [created, setCreated] = useState<{ clientId: string; token: string } | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [loaded, setLoaded] = useState(false);

  const load = useCallback(async () => {
    const [clientResult, callResult] = await Promise.all([
      jsonRequest<{ clients: McpClientView[] }>("/api/mcp/clients"),
      jsonRequest<{ calls: McpCallRow[] }>(
        `/api/mcp/calls?projectId=${encodeURIComponent(project.id)}&limit=12`,
      ),
    ]);
    if (!clientResult.ok) {
      setError(clientResult.error);
      return;
    }
    setClients(clientResult.value.clients ?? []);
    if (callResult.ok) setCalls(callResult.value.calls ?? []);
    setLoaded(true);
  }, [project.id]);

  useEffect(() => {
    setError(null);
    setNote(null);
    setCreated(null);
    setLoaded(false);
    void load();
  }, [load]);

  const grantFor = (client: McpClientView): McpGrantView | null =>
    client.grants.find((grant) => grant.projectId === project.id && !grant.revokedAt) ?? null;

  const perform = async (key: string, action: () => Promise<void>) => {
    setBusy(key);
    setError(null);
    setNote(null);
    try {
      await action();
    } finally {
      setBusy(null);
    }
  };

  const createClient = () =>
    perform("create", async () => {
      const trimmed = name.trim();
      if (!trimmed) {
        setError("Give the external client a name so its actions are attributable.");
        return;
      }
      const result = await jsonRequest<{
        ok: true;
        token: string;
        client: McpClientView;
      }>("/api/mcp/clients", {
        method: "POST",
        body: JSON.stringify({
          name: trimmed,
          projectId: project.id,
          scopes: MCP_DEFAULT_SCOPES,
        }),
      });
      if (!result.ok) {
        setError(result.error);
        return;
      }
      setCreated({ clientId: result.value.client.id, token: result.value.token });
      setName("");
      setNote("Client created. Copy the token now; it is not shown again.");
      await load();
    });

  const saveScopes = (client: McpClientView, scopes: McpScope[]) =>
    perform(`scopes:${client.id}`, async () => {
      const result = await jsonRequest<{ ok: true; grant: McpGrantView }>(
        `/api/mcp/clients/${encodeURIComponent(client.id)}/grants/${encodeURIComponent(project.id)}`,
        { method: "PUT", body: JSON.stringify({ scopes }) },
      );
      if (!result.ok) {
        setError(result.error);
        return;
      }
      setNote(`Updated ${client.name}'s access to ${project.name}.`);
      await load();
    });

  const toggleScope = (client: McpClientView, scope: McpScope, checked: boolean) => {
    const grant = grantFor(client);
    const current = grant?.scopes ?? [];
    const next = checked
      ? MCP_SCOPES.filter((entry) => entry === scope || current.includes(entry))
      : current.filter((entry) => entry !== scope);
    void saveScopes(client, next);
  };

  const grantAll = (client: McpClientView) => void saveScopes(client, MCP_DEFAULT_SCOPES);

  const revokeGrant = (client: McpClientView) =>
    perform(`grant:${client.id}`, async () => {
      const result = await jsonRequest(
        `/api/mcp/clients/${encodeURIComponent(client.id)}/grants/${encodeURIComponent(project.id)}`,
        { method: "DELETE" },
      );
      if (!result.ok) {
        setError(result.error);
        return;
      }
      setNote(`Revoked ${client.name}'s access to ${project.name}. Later calls fail with a readable reason.`);
      await load();
    });

  const revokeClient = (client: McpClientView) =>
    perform(`client:${client.id}`, async () => {
      const result = await jsonRequest(
        `/api/mcp/clients/${encodeURIComponent(client.id)}/revoke`,
        { method: "POST", body: "{}" },
      );
      if (!result.ok) {
        setError(result.error);
        return;
      }
      if (created?.clientId === client.id) setCreated(null);
      setNote(`Revoked ${client.name}. Its bearer token no longer authenticates.`);
      await load();
    });

  const rotateClient = (client: McpClientView) =>
    perform(`rotate:${client.id}`, async () => {
      const result = await jsonRequest<{ ok: true; token: string }>(
        `/api/mcp/clients/${encodeURIComponent(client.id)}/rotate`,
        { method: "POST", body: "{}" },
      );
      if (!result.ok) {
        setError(result.error);
        return;
      }
      setCreated({ clientId: client.id, token: result.value.token });
      setNote("Token rotated. The previous token stopped working immediately.");
      await load();
    });

  const copyToken = async (token: string) => {
    try {
      await navigator.clipboard.writeText(token);
      setNote("Token copied. Store it in the client's own secret store.");
    } catch {
      setError("Could not copy the token. Select it and copy it manually.");
    }
  };

  const activeClients = clients.filter((client) => !client.revokedAt);
  const revokedClients = clients.filter((client) => client.revokedAt);

  return (
    <div className="project-detail-columns">
      <section className="project-detail-panel project-detail-panel-wide">
        <div className="project-detail-panel-head">
          <span>External MCP clients</span>
          <span className="count">{activeClients.filter((client) => grantFor(client)).length}</span>
          <span className="grow" />
          <span className="hint">Scoped to this project · revocable</span>
        </div>
        <p className="hint">
          External agents authenticate with a bearer token and only see the projects and scopes you
          grant. They read the same project and ticket state as the PM, file notes under their own
          name, and propose work through the project&apos;s existing autonomy — nothing here gives
          raw database access or a new start path.
        </p>
        {error ? <p className="error-text" role="alert">{error}</p> : null}
        {note ? <p className="hint" role="status">{note}</p> : null}

        {created ? (
          <div className="project-integration" role="status">
            <strong>Copy this token now</strong>
            <p className="hint">
              This is the only time Autopilot will show it. Put it in the client&apos;s secret store,
              never in a note, prompt or tool description.
            </p>
            <div className="row">
              <input
                aria-label="New MCP client token"
                className="mono"
                readOnly
                value={created.token}
                onFocus={(event) => event.currentTarget.select()}
                style={{ flex: 1, minWidth: 0 }}
              />
              <button className="btn tiny primary" onClick={() => void copyToken(created.token)}>
                Copy
              </button>
              <button className="btn tiny" onClick={() => setCreated(null)}>
                Done
              </button>
            </div>
          </div>
        ) : null}

        <form
          className="row"
          onSubmit={(event) => {
            event.preventDefault();
            void createClient();
          }}
        >
          <input
            aria-label="New external client name"
            placeholder="Client name, e.g. Claude Code on my laptop"
            maxLength={120}
            value={name}
            onChange={(event) => setName(event.target.value)}
            disabled={busy !== null}
            style={{ flex: 1, minWidth: 0 }}
          />
          <button className="btn tiny primary" disabled={busy !== null || !name.trim()}>
            {busy === "create" ? "Creating…" : "Create client"}
          </button>
        </form>
        <p className="hint">
          Create a separate client for each agent or machine. A client&apos;s token is independent of
          every other client&apos;s, so one can be revoked without disturbing the rest.
        </p>

        {!loaded ? (
          <div className="empty-note">Loading MCP clients…</div>
        ) : activeClients.length === 0 ? (
          <div className="project-detail-empty">
            No external client yet. Create one above to connect an MCP-compatible agent.
          </div>
        ) : (
          <div className="project-facet-grid">
            {activeClients.map((client) => {
              const grant = grantFor(client);
              const scopes = grant?.scopes ?? [];
              const rowBusy = busy === `scopes:${client.id}` || busy === `grant:${client.id}`;
              return (
                <div className="project-facet-card" key={client.id}>
                  <span className="project-facet-title">
                    <I.IconShield size={13} />
                    <span>{client.name}</span>
                    {grant ? <span className="tag">granted</span> : <span className="tag">no access</span>}
                  </span>
                  <span className="project-facet-sub">
                    token {client.tokenPrefix}… · {client.lastUsedAt ? `used ${relativeTime(client.lastUsedAt)}` : "never used"}
                  </span>
                  <div className="project-integration-toggles">
                    {MCP_SCOPES.map((scope) => (
                      <label className="filter-toggle" key={scope}>
                        <input
                          type="checkbox"
                          checked={scopes.includes(scope)}
                          disabled={rowBusy}
                          onChange={(event) => toggleScope(client, scope, event.target.checked)}
                        />
                        <span>{MCP_SCOPE_LABELS[scope]}</span>
                      </label>
                    ))}
                  </div>
                  <div className="project-integration-foot" style={{ flexWrap: "wrap" }}>
                    {!grant ? (
                      <button className="btn tiny" disabled={rowBusy} onClick={() => grantAll(client)}>
                        Grant to this project
                      </button>
                    ) : (
                      <button className="btn tiny danger" disabled={rowBusy} onClick={() => void revokeGrant(client)}>
                        Revoke project access
                      </button>
                    )}
                    <span className="grow" />
                    <button className="btn tiny" disabled={rowBusy} onClick={() => void rotateClient(client)}>
                      Rotate token
                    </button>
                    <button className="btn tiny danger" disabled={rowBusy} onClick={() => void revokeClient(client)}>
                      Revoke client
                    </button>
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </section>

      <section className="project-detail-panel project-detail-panel-wide">
        <div className="project-detail-panel-head">
          <span>Recent MCP activity</span>
          <span className="count">{calls.length}</span>
          <span className="grow" />
          <span className="hint">Every call is recorded with the client name</span>
        </div>
        {calls.length === 0 ? (
          <div className="project-detail-empty">No MCP call has been made for this project yet.</div>
        ) : (
          <div className="project-detail-rows">
            {calls.map((call) => (
              <div className="project-detail-row" key={call.id}>
                <span className={`status-dot ${call.outcome === "ok" ? "green" : call.outcome === "refused" ? "amber" : "red"}`} />
                <span className="project-detail-row-title">{call.tool}</span>
                <span className="project-detail-row-meta">{call.client_name}</span>
                <span className="project-detail-row-meta">{call.outcome}</span>
                <span className="project-detail-row-meta">{relativeTime(call.created_at)}</span>
              </div>
            ))}
          </div>
        )}
      </section>

      {revokedClients.length > 0 ? (
        <section className="project-detail-panel project-detail-panel-wide">
          <div className="project-detail-panel-head">
            <span>Revoked clients</span>
            <span className="count">{revokedClients.length}</span>
          </div>
          <p className="hint">
            These clients no longer authenticate. Their names stay visible so past audit rows remain
            readable.
          </p>
          <div className="project-detail-rows">
            {revokedClients.map((client) => (
              <div className="project-detail-row" key={client.id}>
                <span className="status-dot red" />
                <span className="project-detail-row-title">{client.name}</span>
                <span className="project-detail-row-meta">token {client.tokenPrefix}…</span>
                <span className="project-detail-row-meta">revoked {client.revokedAt ? relativeTime(client.revokedAt) : ""}</span>
              </div>
            ))}
          </div>
        </section>
      ) : null}
    </div>
  );
}
