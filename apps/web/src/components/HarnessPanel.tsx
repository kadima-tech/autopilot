import { useState } from "react";
import type { HarnessProfile, HarnessSettingField, HarnessView } from "@autopilot/contracts";
import { postCommand, relativeTime } from "../lib/api";
import { store } from "../lib/store";
import { allowanceLabel, UsageDetails, UsageMeter, usageSummary } from "./HarnessUsage";
import * as I from "./icons";

/**
 * Harness settings.
 *
 * Importing is discovery-led: anything already on disk that looks like a config
 * for this harness is offered as one click, because that is how people actually
 * keep several identities (one config dir per account). A manual path stays
 * available for anything detection cannot guess.
 */
export function HarnessPanel({ harness }: { harness: HarnessView }) {
  const [path, setPath] = useState("");
  const [name, setName] = useState("");
  const [newName, setNewName] = useState("");
  const [editing, setEditing] = useState<string | null>(null);
  const [draft, setDraft] = useState<Record<string, unknown>>({});
  const [busy, setBusy] = useState<string | null>(null);
  const [installing, setInstalling] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const close = () => store.set({ harnessOpen: null });

  const importFrom = async (source: string, label?: string) => {
    if (!source.trim()) {
      setError("A path is required.");
      return;
    }
    setBusy(source);
    setError(null);
    setNotice(null);
    const res = await postCommand("harness.profile.import", {
      harnessId: harness.id,
      path: source.trim(),
      name: label,
    });
    setBusy(null);
    if (!res.ok) {
      setError(res.error ?? "Import failed");
      return;
    }
    const skipped = Number(res.result?.skipped ?? 0);
    setNotice(
      `Imported ${res.result?.profile?.name ?? label ?? source} · ${res.result?.profile?.fileCount ?? 0} files` +
        (skipped ? ` · ${skipped} skipped` : "") +
        (res.result?.truncated ? " · truncated by size limits" : ""),
    );
    await store.refreshHarnesses();
  };

  const startEdit = (profile: HarnessProfile) => {
    setEditing(profile.id);
    setDraft({ ...profile.settings });
    setError(null);
    setNotice(null);
  };

  const saveSettings = async (profile: HarnessProfile) => {
    setBusy(profile.id);
    setError(null);
    const res = await postCommand("harness.profile.update", { profileId: profile.id, settings: draft });
    setBusy(null);
    if (!res.ok) {
      setError(res.error ?? "Could not save settings");
      return;
    }
    setEditing(null);
    setNotice(`Saved settings for ${profile.name}`);
    await store.refreshHarnesses();
  };

  const createBare = async () => {
    if (!newName.trim()) {
      setError("A name is required for a settings-only configuration.");
      return;
    }
    setBusy("new");
    setError(null);
    const res = await postCommand("harness.profile.create", { harnessId: harness.id, name: newName.trim() });
    setBusy(null);
    if (!res.ok) {
      setError(res.error ?? "Could not create the configuration");
      return;
    }
    setNewName("");
    setNotice(`Created ${res.result?.profile?.name} — edit it to set options.`);
    await store.refreshHarnesses();
  };

  const remove = async (profile: HarnessProfile) => {
    setBusy(profile.id);
    setError(null);
    const res = await postCommand("harness.profile.delete", { profileId: profile.id });
    setBusy(null);
    if (!res.ok) {
      setError(res.error ?? "Could not remove the profile");
      return;
    }
    await store.refreshHarnesses();
  };

  const available = harness.configCandidates.filter((c) => !c.alreadyImported);
  const sandbox = harness.sandbox;
  const accounts = harness.instances ?? [];

  /**
   * Installing is a runtime action, not a browser one: the runtime owns the
   * machine that reported the missing sandbox. The control plane waits for its
   * result, so the button can show the real outcome instead of a hopeful toast.
   */
  const installSandbox = async () => {
    if (!sandbox || installing) return;
    setInstalling(true);
    setError(null);
    setNotice(null);
    try {
      const res = await postCommand("sandbox.install", { runtimeId: harness.runtimeId ?? undefined });
      if (!res.ok) {
        setError(res.error ?? "OpenShell could not be installed");
        return;
      }
      setNotice(res.result?.message ?? "OpenShell installed.");
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setInstalling(false);
      await store.refreshHarnesses();
    }
  };

  const field = (f: HarnessSettingField, value: unknown, onChange: (v: unknown) => void) => {
    if (f.type === "boolean") {
      return (
        <label className="setting-row" key={f.key} title={f.help}>
          <input type="checkbox" checked={Boolean(value)} onChange={(e) => onChange(e.target.checked)} />
          <span>
            <span className="setting-label">{f.label}</span>
            {f.help && <span className="hint">{f.help}</span>}
          </span>
        </label>
      );
    }
    if (f.type === "select") {
      return (
        <div className="setting-row" key={f.key} title={f.help}>
          <span className="setting-label">{f.label}</span>
          <select value={String(value ?? "")} onChange={(e) => onChange(e.target.value)}>
            <option value="">(default)</option>
            {(f.options ?? []).map((option) => (
              <option key={option} value={option}>
                {option}
              </option>
            ))}
          </select>
        </div>
      );
    }
    return (
      <div className="setting-row" key={f.key} title={f.help}>
        <span className="setting-label">{f.label}</span>
        <input
          type={f.type === "number" ? "number" : "text"}
          value={String(value ?? "")}
          placeholder={f.placeholder ?? ""}
          onChange={(e) => onChange(f.type === "number" ? Number(e.target.value) : e.target.value)}
        />
      </div>
    );
  };

  return (
    <div className="overlay" onMouseDown={(e) => e.target === e.currentTarget && close()}>
      <div className="modal wide" role="dialog" aria-label={`${harness.name} settings`}>
        <div className="modal-head">
          <span>{harness.name} — harness settings</span>
          <button className="icon-btn" onClick={close} aria-label="Close">
            ×
          </button>
        </div>

        <div className="modal-body">
          <div className="harness-meta">
            <span className={`status-dot ${harness.status === "ready" ? "green" : harness.status === "broken" ? "amber" : "dim"}`} style={{ marginTop: 0 }} />
            <span>
              {harness.status}
              {harness.version ? ` · v${harness.version}` : ""}
              {harness.adapter ? ` · adapter: ${harness.adapter}` : " · no adapter yet"}
            </span>
          </div>
          {harness.path && <div className="hint mono-small">{harness.path}</div>}

          {sandbox && (
            <div className="harness-meta" style={{ flexWrap: "wrap" }}>
              <span
                className={`status-dot ${
                  sandbox.status === "ready" ? "green" : sandbox.status === "broken" ? "amber" : "dim"
                }`}
                style={{ marginTop: 0 }}
              />
              <span>
                OpenShell {sandbox.status}
                {sandbox.version ? ` · v${sandbox.version}` : ""}
                {sandbox.status !== "ready" && sandbox.detail ? ` — ${sandbox.detail}` : ""}
              </span>
              {sandbox.status !== "ready" && harness.runtimeId && (
                <button
                  className="btn small"
                  disabled={installing}
                  onClick={() => void installSandbox()}
                  title="Run NVIDIA's official OpenShell installer on the runtime host. It installs the CLI and starts a local gateway."
                >
                  {installing ? "Installing…" : "Install OpenShell"}
                </button>
              )}
            </div>
          )}
          {sandbox && sandbox.status !== "ready" && (
            <div className="hint">
              Installing downloads and runs NVIDIA's official installer
              (<span className="mono-small">raw.githubusercontent.com/NVIDIA/OpenShell/main/install.sh</span>) on the
              runtime host and starts its local gateway. It needs Docker or Podman; macOS additionally needs
              Homebrew, and a Linux package install needs root or passwordless sudo because the runtime has no
              terminal. Then set <strong>OpenShell image</strong> on the profile before enabling{" "}
              <strong>Run inside OpenShell</strong>.
            </div>
          )}

          <h3 className="section-title">Accounts & allowances</h3>
          {accounts.length === 0 ? (
            <div className="empty-note">No accounts reported by the runtime yet.</div>
          ) : (
            <div className="instance-list">
              {accounts.map((instance) => {
                const plan = instance.usage.plan ?? instance.usage.subscription;
                return (
                  <div className="instance-card" key={instance.id}>
                    <div className="instance-head">
                      <span className="row-title">{instance.name}</span>
                      {plan && <span className="plan-badge">{plan}</span>}
                      <span className="instance-tag">{allowanceLabel(instance.usage)}</span>
                      {instance.profileId ? (
                        <span className="instance-tag">imported</span>
                      ) : instance.configPath ? (
                        <span className="instance-tag">not imported</span>
                      ) : null}
                      <span className="instance-spacer" />
                      {instance.account && <span className="hint">{instance.account}</span>}
                    </div>
                    <div className="hint mono-small">{instance.configPath ?? "Ambient configuration"}</div>
                    <UsageDetails usage={instance.usage} />
                  </div>
                );
              })}
            </div>
          )}
          <div className="hint" style={{ marginTop: 8 }}>
            Usage is read from the harness's own local sign-in (Claude OAuth, Codex ChatGPT, API keys) and
            refreshed with the runtime. Tokens stay on this machine; only the allowance numbers are reported
            to the control plane.
          </div>

          <h3 className="section-title">Configurations</h3>
          {harness.profiles.length === 0 ? (
            <div className="empty-note">None imported yet.</div>
          ) : (
            <div className="profile-list">
              {harness.profiles.map((profile) => {
                const usageInstance = accounts.find((instance) => instance.profileId === profile.id);
                const summary = usageInstance ? usageSummary(usageInstance.usage) : "";
                return (
                <div className="profile-row" key={profile.id}>
                  <span className="row-body">
                    <span className="row-title">{profile.name}</span>
                    <span className="row-sub">
                      {profile.fileCount} files
                      {profile.configDirEnv ? ` · sets ${profile.configDirEnv}` : " · no config env"}
                      {profile.sourcePath ? ` · ${profile.sourcePath}` : ""}
                      {summary ? ` · ${summary}` : ""}
                    </span>
                    {usageInstance && <UsageMeter usage={usageInstance.usage} compact />}
                  </span>
                  <span className="hint">{relativeTime(profile.createdAt)}</span>
                  <button className="btn small" onClick={() => (editing === profile.id ? setEditing(null) : startEdit(profile))}>
                    {editing === profile.id ? "Close" : "Settings"}
                  </button>
                  <button className="icon-btn" disabled={busy === profile.id} onClick={() => void remove(profile)} title="Remove">
                    <I.IconX size={13} />
                  </button>
                  {editing === profile.id && (
                    <div className="settings-form">
                      {harness.settingsFields.map((f) =>
                        field(f, draft[f.key] ?? f.default ?? "", (v) => setDraft({ ...draft, [f.key]: v })),
                      )}
                      <div className="settings-actions">
                        <button className="btn primary" disabled={busy === profile.id} onClick={() => void saveSettings(profile)}>
                          Save
                        </button>
                        <span className="hint">Options are passed to the harness on every run using this configuration.</span>
                      </div>
                    </div>
                  )}
                </div>
                );
              })}
            </div>
          )}

          <h3 className="section-title">Found on this machine</h3>
          {available.length === 0 ? (
            <div className="empty-note">
              {harness.configCandidates.length > 0 ? "All discovered configs are already imported." : "No configs discovered."}
            </div>
          ) : (
            <div className="profile-list">
              {available.map((candidate) => (
                <div className="profile-row" key={candidate.path}>
                  <span className="row-body">
                    <span className="row-title">{candidate.label}</span>
                    <span className="row-sub mono-small">
                      {candidate.path} · {candidate.files} entries
                    </span>
                  </span>
                  <button className="btn" disabled={busy === candidate.path} onClick={() => void importFrom(candidate.path, candidate.label)}>
                    {busy === candidate.path ? "Importing…" : "Import"}
                  </button>
                </div>
              ))}
            </div>
          )}

          <h3 className="section-title">New configuration (settings only)</h3>
          <div className="field-row">
            <input
              value={newName}
              placeholder="e.g. bypass-permissions"
              onChange={(e) => setNewName(e.target.value)}
              onKeyDown={(e) => e.key === "Enter" && void createBare()}
            />
            <button className="btn" disabled={busy === "new"} onClick={() => void createBare()}>
              Create
            </button>
          </div>
          <div className="hint" style={{ marginTop: 6 }}>
            Uses the machine's ambient config; only the options below differ. Then set its options.
          </div>

          <h3 className="section-title">Import another path</h3>
          <div className="field-row">
            <input
              value={path}
              placeholder="/Users/you/.claude-other"
              onChange={(e) => setPath(e.target.value)}
              onKeyDown={(e) => e.key === "Enter" && void importFrom(path, name || undefined)}
            />
            <input
              value={name}
              placeholder="Name (optional)"
              style={{ maxWidth: 180 }}
              onChange={(e) => setName(e.target.value)}
            />
            <button className="btn primary" disabled={busy === path} onClick={() => void importFrom(path, name || undefined)}>
              Import
            </button>
          </div>

          <div className="hint" style={{ marginTop: 10 }}>
            Only configuration is captured (settings, memory files, agent/skill definitions) — never session
            data or credential files. A profile is a snapshot: files are copied at import time and delivered per run
            {harness.profiles[0]?.configDirEnv ? `, with ${harness.profiles[0].configDirEnv} pointed at them` : ""}.
            Re-importing the same name refreshes it.
          </div>

          {notice && <div className="notice-text">{notice}</div>}
          {error && <div className="error-text">{error}</div>}
        </div>
      </div>
    </div>
  );
}
