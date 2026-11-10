import { useEffect, useState } from "react";
import { pollGithubOAuth, startGithubOAuth, type GithubOAuthFlow } from "../lib/api";
import { store } from "../lib/store";

/**
 * The one in-place GitHub reconnect action.
 *
 * The Integrations panel, the planning board and the task page all render this
 * component, so a user who sees an auth error can finish device-flow
 * authorization on that surface. It starts the flow, polls GitHub through the
 * server while the page stays put, refreshes the board on success, and shows a
 * readable reason plus next step when the attempt fails. No token or device
 * code leaves the server; the short user code is the only thing shown here.
 */
export function GithubReconnect({
  projectId,
  integrationId,
  config,
  label = "Reconnect GitHub",
  compact = false,
  disabled = false,
  disabledHint = null,
  onReconnected,
}: {
  projectId: string;
  integrationId?: string;
  config?: Record<string, unknown>;
  label?: string;
  compact?: boolean;
  disabled?: boolean;
  disabledHint?: string | null;
  onReconnected?: (message: string) => void;
}) {
  const [flow, setFlow] = useState<GithubOAuthFlow | null>(null);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [nextStep, setNextStep] = useState<string | null>(null);

  const start = async () => {
    setBusy(true);
    setError(null);
    setNextStep(null);
    setNote(null);
    setFlow(null);
    const res = await startGithubOAuth(projectId, {
      ...(integrationId ? { integrationId } : {}),
      ...(config ? { config } : {}),
    });
    setBusy(false);
    if (!res.ok) {
      setError(res.error);
      setNextStep(
        "Check that GITHUB_OAUTH_CLIENT_ID belongs to an OAuth App with Device Flow enabled, then try again.",
      );
      return;
    }
    setFlow(res.flow);
    setNote(`Enter the code ${res.flow.userCode} on GitHub to finish reconnecting.`);
    if (typeof window !== "undefined") {
      window.open(res.flow.verificationUri, "_blank", "noopener,noreferrer");
    }
  };

  useEffect(() => {
    if (!flow) return;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | null = null;

    const tick = async () => {
      const result = await pollGithubOAuth(projectId, flow.flowId);
      if (cancelled) return;
      if (!result.ok) {
        setError(result.error);
        setNextStep("Try the reconnect again when GitHub is reachable.");
        setFlow(null);
        return;
      }
      if (result.poll.state === "complete") {
        setFlow(null);
        setNote(
          result.poll.login
            ? `Connected to GitHub as @${result.poll.login}.`
            : "Connected to GitHub.",
        );
        await store.refreshSnapshot();
        if (store.state.projectTasksLoaded) await store.refreshProjectTasks();
        onReconnected?.(
          result.poll.login
            ? `Reconnected to GitHub as @${result.poll.login}.`
            : "Reconnected to GitHub.",
        );
        return;
      }
      if (result.poll.state === "error") {
        setError(result.poll.error);
        setNextStep("Start the reconnect again when you are ready.");
        setFlow(null);
        return;
      }
      const seconds = Math.max(5, Number(result.poll.intervalSeconds) || 5);
      timer = setTimeout(() => void tick(), seconds * 1000);
    };

    // Poll once immediately: GitHub often has the approval already when the
    // browser returns, and waiting five seconds makes the flow feel stalled.
    void tick();
    return () => {
      cancelled = true;
      if (timer) clearTimeout(timer);
    };
    // The flow id identifies one attempt; interval changes arrive in the poll.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [flow?.flowId, projectId]);

  return (
    <div className={`github-reconnect${compact ? " compact" : ""}`}>
      {flow ? (
        <div className="banner neutral project-integration-oauth">
          <div>
            Enter this code on GitHub: <span className="mono">{flow.userCode}</span>
          </div>
          <div>
            <a href={flow.verificationUri} target="_blank" rel="noreferrer">
              Open GitHub device authorization
            </a>
          </div>
          <div className="hint">Waiting for approval… this page checks automatically.</div>
          <div className="project-integration-oauth-actions">
            <button
              type="button"
              className="btn"
              onClick={() => {
                setFlow(null);
                setNote("GitHub reconnect cancelled.");
              }}
            >
              Cancel
            </button>
          </div>
        </div>
      ) : (
        <div className="project-integration-oauth-actions">
          <button
            type="button"
            className={`btn${compact ? " tiny" : " primary"}`}
            disabled={busy || disabled}
            onClick={() => void start()}
          >
            {busy ? "Starting…" : label}
          </button>
          {disabled && disabledHint ? <span className="hint">{disabledHint}</span> : null}
        </div>
      )}
      {note ? <div className="hint">{note}</div> : null}
      {error ? (
        <div className="banner">
          <strong>Reconnect failed.</strong> {error}
          {nextStep ? ` ${nextStep}` : ""}
        </div>
      ) : null}
    </div>
  );
}
