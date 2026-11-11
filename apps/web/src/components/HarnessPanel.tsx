import { useState } from "react";
import { emptyHarnessModelCatalog } from "@autopilot/contracts";
import type { HarnessInstance, HarnessProfile, HarnessSettingField, HarnessView } from "@autopilot/contracts";
import { postCommand, relativeTime } from "../lib/api";
import { modelSupport } from "../lib/models";
import { copyText } from "../lib/clipboard";
import { harnessLoginCommand, instanceKind, needsSignIn } from "../lib/harness";
import { store } from "../lib/store";
import { allowanceLabel, UsageDetails } from "./HarnessUsage";
import { ModelCatalogPanel, ModelPicker } from "./ModelPicker";

/**
 * Harness settings.
 *
 * An instance is the row the user actually runs: a config directory that has
 * been imported, or the machine's ambient config when nothing was imported yet.
 * Discovered-but-unimported directories are not shown as instances; they live
 * in the "Add an instance" list so the enabled set stays unambiguous and every
 * row can be edited or removed.
 */
export function HarnessPanel({ harness }: { harness: HarnessView }) {
  const [path, setPath] = useState("");
  const [name, setName] = useState("");
  const [newName, setNewName] = useState("");
  const [editing, setEditing] = useState<string | null>(null);
  const [draft, setDraft] = useState<Record<string, unknown>>({});
  const [touched, setTouched] = useState<Set<string>>(new Set());
  const [showAllFields, setShowAllFields] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [copied, setCopied] = useState<string | null>(null);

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
    if (editing === profile.id) {
      setEditing(null);
      return;
    }
    setEditing(profile.id);
    // Only current catalog fields: a profile imported before a field was
    // removed must not resend the stale key on save.
    const known = new Set(harness.settingsFields.map((field) => field.key));
    setDraft(Object.fromEntries(Object.entries(profile.settings).filter(([key]) => known.has(key))));
    setTouched(new Set());
    setShowAllFields(false);
    setError(null);
    setNotice(null);
  };

  const saveSettings = async (profile: HarnessProfile) => {
    if (profileModelBlocked) {
      setError(profileModelSupport.message ?? "Choose a model this harness currently reports.");
      return;
    }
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
    if (
      typeof window !== "undefined" &&
      !window.confirm(`Remove "${profile.name}" from Autopilot? The original config directory is not touched.`)
    ) {
      return;
    }
    setBusy(profile.id);
    setError(null);
    const res = await postCommand("harness.profile.delete", { profileId: profile.id });
    setBusy(null);
    if (!res.ok) {
      setError(res.error ?? "Could not remove the profile");
      return;
    }
    if (editing === profile.id) setEditing(null);
    setNotice(`Removed ${profile.name}`);
    await store.refreshHarnesses();
  };

  const copy = async (command: string) => {
    if (await copyText(command)) {
      setCopied(command);
      setError(null);
    } else {
      setCopied(null);
      setError("Could not copy the command. Select it and copy manually.");
    }
  };

  const recheck = async () => {
    setBusy("refresh");
    setError(null);
    await store.refreshHarnesses();
    setBusy(null);
    setNotice("Refreshed harness data.");
  };

  const available = harness.configCandidates.filter((candidate) => !candidate.alreadyImported);
  const sandbox = harness.sandbox;
  // Only show sandbox health when some configuration actually asks for it.
  const usesSandbox = harness.profiles.some(
    (profile) => profile.settings.openshell === true || String(profile.settings.openshell ?? "") === "true",
  );
  const accounts = harness.instances ?? [];
  const profilesById = new Map(harness.profiles.map((profile) => [profile.id, profile]));

  const configured = (field: HarnessSettingField, value: unknown) => {
    if (value === undefined || value === null || value === "") return false;
    if (field.type === "boolean") return value !== (field.default ?? false);
    return field.default === undefined || value !== field.default;
  };

  const profileModelSupport = modelSupport(
    harness.adapter ?? harness.id,
    typeof draft.model === "string" ? draft.model : "",
    harness.models ?? emptyHarnessModelCatalog(`${harness.name} has not reported a live model list yet.`),
  );
  const profileModelBlocked = profileModelSupport.state === "unsupported";

  const field = (f: HarnessSettingField, value: unknown, onChange: (v: unknown) => void) => {
    // The model is a live choice, not free text: list what the harness reports
    // now and keep the explicit harness-default sentinel separate from unset.
    if (f.key === "model") {
      return (
        <div className="setting-row setting-row-model" key={f.key} title={f.help}>
          <ModelPicker
            adapter={harness.adapter ?? harness.id}
            catalog={harness.models ?? emptyHarnessModelCatalog(`${harness.name} has not reported a live model list yet.`)}
            value={String(value ?? "")}
            label={f.label}
            allowNotSet
            notSetLabel="Not set — use the run's model"
            onChange={onChange}
            onRefresh={() => store.refreshHarnessModels(harness.adapter ?? harness.id)}
            compact
          />
        </div>
      );
    }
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

  const instanceCard = (instance: HarnessInstance) => {
    const profile = instance.profileId ? profilesById.get(instance.profileId) : undefined;
    const candidate = instance.configPath
      ? harness.configCandidates.find((row) => row.path === instance.configPath)
      : undefined;
    const plan = instance.usage.plan ?? instance.usage.subscription;
    const loginCommand = harnessLoginCommand(harness.id, instance.configPath);
    const signIn = needsSignIn(instance.usage);
    // Every usage failure should offer the one action that can clear it: the
    // harness's login command for a sign-in problem, and a re-read otherwise.
    const usageProblem = signIn || instance.usage.status === "error";
    const kind = instanceKind(instance);

    return (
      <div className="instance-card" key={instance.id}>
        <div className="instance-head">
          <span className="row-title">{instance.name}</span>
          {plan && <span className="plan-badge">{plan}</span>}
          <span className="instance-tag">{kind}</span>
          <span className="instance-tag">{allowanceLabel(instance.usage)}</span>
          <span className="instance-spacer" />
          {instance.account && <span className="hint">{instance.account}</span>}
        </div>
        <div className="hint mono-small">{instance.configPath ?? "Ambient configuration"}</div>
        {profile && (
          <div className="hint">
            {profile.fileCount} files
            {profile.configDirEnv ? ` · sets ${profile.configDirEnv}` : " · no config env"}
            {` · added ${relativeTime(profile.createdAt)}`}
          </div>
        )}
        <UsageDetails usage={instance.usage} />

        {usageProblem && (
          <div className="harness-problem">
            <div className="hint">
              {signIn
                ? "This configuration needs a sign-in before its allowance is available."
                : "Usage could not be refreshed. The last known values are kept and marked stale."}
            </div>
            {signIn && loginCommand && <code className="harness-command">{loginCommand}</code>}
            <div className="instance-actions">
              {signIn && loginCommand && (
                <button className="btn small" onClick={() => void copy(loginCommand)}>
                  {copied === loginCommand ? "Copied" : "Copy sign-in command"}
                </button>
              )}
              <button
                className="btn small"
                disabled={busy === "refresh"}
                onClick={() => void recheck()}
                title="Reload the latest report from the runtime"
              >
                {busy === "refresh" ? "Checking…" : "Re-check"}
              </button>
            </div>
          </div>
        )}

        <div className="instance-actions">
          {profile ? (
            <>
              <button className="btn small" onClick={() => startEdit(profile)}>
                {editing === profile.id ? "Close settings" : "Settings"}
              </button>
              <button
                className="btn small danger"
                disabled={busy === profile.id}
                onClick={() => void remove(profile)}
                title="Remove this configuration from Autopilot; the config directory on disk is untouched"
              >
                {busy === profile.id ? "Removing…" : "Remove"}
              </button>
            </>
          ) : candidate ? (
            <button className="btn small" disabled={busy === candidate.path} onClick={() => void importFrom(candidate.path, candidate.label)}>
              {busy === candidate.path ? "Importing…" : "Enable this configuration"}
            </button>
          ) : (
            <span className="hint">Ambient config — create a configuration below to customise or remove it.</span>
          )}
        </div>

        {profile && editing === profile.id && (
          <div className="settings-form">
            {(() => {
              const fields = showAllFields
                ? harness.settingsFields
                : harness.settingsFields.filter((f) => configured(f, draft[f.key]) || touched.has(f.key));
              return fields.length === 0 ? (
                <div className="hint">Using this harness's defaults — no option is overridden.</div>
              ) : (
                fields.map((f) =>
                  field(f, draft[f.key] ?? f.default ?? "", (v) => {
                    setDraft((previous) => ({ ...previous, [f.key]: v }));
                    setTouched((previous) => new Set(previous).add(f.key));
                  }),
                )
              );
            })()}
            <div className="settings-actions">
              <button
                className="btn primary"
                disabled={busy === profile.id || profileModelBlocked}
                onClick={() => void saveSettings(profile)}
              >
                Save
              </button>
              <button className="btn small" onClick={() => setShowAllFields(!showAllFields)}>
                {showAllFields ? "Show configured only" : "Show all settings"}
              </button>
              <span className="hint">Options are passed to the harness on every run using this configuration.</span>
            </div>
          </div>
        )}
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
          <OpenShellInstall harness={harness} />
          <div className="harness-meta">
            <span className={`status-dot ${harness.status === "ready" ? "green" : harness.status === "broken" ? "amber" : "dim"}`} style={{ marginTop: 0 }} />
            <span>
              {harness.status}
              {harness.version ? ` · v${harness.version}` : ""}
              {harness.adapter ? ` · adapter: ${harness.adapter}` : " · no adapter yet"}
            </span>
          </div>
          {harness.path && <div className="hint mono-small">{harness.path}</div>}

          {sandbox && usesSandbox && (
            <div className="harness-meta">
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
            </div>
          )}

          <ModelCatalogPanel
            adapter={harness.adapter ?? harness.id}
            catalog={harness.models ?? emptyHarnessModelCatalog(`${harness.name} has not reported a live model list yet.`)}
            onRefresh={() => store.refreshHarnessModels(harness.adapter ?? harness.id)}
          />

          <h3 className="section-title">Enabled instances</h3>
          {accounts.length === 0 ? (
            <div className="empty-note">
              No instance is enabled yet. Open <strong>Add an instance</strong> below to give runs a named
              configuration and allowance.
            </div>
          ) : (
            <div className="instance-list">{accounts.map(instanceCard)}</div>
          )}
          <div className="hint" style={{ marginTop: 8 }}>
            Usage is read from each instance's own local sign-in (Claude OAuth, Codex ChatGPT, API keys). Tokens
            stay on this machine; only the account label and allowance numbers are reported to the control plane.
          </div>

          <details className="harness-add">
            <summary>
              Add an instance
              {available.length > 0 ? <span className="count">{available.length} found</span> : null}
            </summary>

            {available.length > 0 && (
              <>
                <div className="hint">
                  Config directories found on this machine. Importing one snapshots its settings and points the
                  harness at that directory; credentials are read from it at run time and never copied here.
                </div>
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
              </>
            )}

            <h4 className="section-title">Import another path</h4>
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

            <h4 className="section-title">New configuration (settings only)</h4>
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
              Uses the machine's ambient credentials; only the options differ. Then configure its settings.
            </div>

            <div className="hint" style={{ marginTop: 10 }}>
              Only configuration is captured (settings, memory files, agent/skill definitions) — never session
              data or credential files. A profile is a snapshot: files are copied at import time, while the
              sign-in is read from the source config directory on each run.
            </div>
          </details>

          {notice && <div className="notice-text">{notice}</div>}
          {error && <div className="error-text">{error}</div>}
        </div>
      </div>
    </div>
  );
}

/**
 * The one action the harness panel cannot perform itself: installing OpenShell
 * on the machine that reported the harness. It is a separate component so the
 * panel keeps its mainline layout; it renders nothing unless there is a sandbox
 * to fix on a reachable runtime.
 */
function OpenShellInstall({ harness }: { harness: HarnessView }) {
  const [installing, setInstalling] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const sandbox = harness.sandbox;
  if (!sandbox || sandbox.status === "ready" || !harness.runtimeId) return null;

  const install = async () => {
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

  return (
    <div className="harness-problem">
      <div className="hint">
        OpenShell is {sandbox.status}
        {sandbox.detail ? `: ${sandbox.detail}` : "."} Installing runs NVIDIA's official installer on the runtime
        host and starts its local gateway. It needs Docker or Podman; macOS additionally needs Homebrew, and a
        Linux package install needs root or passwordless sudo because the runtime has no terminal. Then set{" "}
        <strong>OpenShell image</strong> on the profile before enabling <strong>Run inside OpenShell</strong>.
      </div>
      <div className="instance-actions">
        <button
          className="btn small"
          disabled={installing}
          onClick={() => void install()}
          title="Run NVIDIA's official OpenShell installer on the runtime host. It installs the CLI and starts a local gateway."
        >
          {installing ? "Installing…" : "Install OpenShell"}
        </button>
      </div>
      {notice && <div className="notice-text">{notice}</div>}
      {error && <div className="error-text">{error}</div>}
    </div>
  );
}
