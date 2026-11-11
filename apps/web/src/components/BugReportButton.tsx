import { useEffect, useState } from "react";
import type { BugReportContext, BugReportResult } from "@autopilot/contracts";
import {
  buildBugReportContext,
  canCaptureDisplay,
  canCaptureNatively,
  captureDisplayScreenshot,
  captureNativeScreenshot,
  currentEnvironment,
  currentShell,
  dataUrlBytes,
  fetchAppVersion,
  submitBugReport,
} from "../lib/bugReport";
import { clientErrors } from "../lib/clientErrors";
import type { UiState } from "../lib/store";
import * as I from "./icons";

type Phase = "closed" | "preparing" | "open" | "capturing";

function formatBytes(bytes: number): string {
  return bytes >= 1024 * 1024 ? `${(bytes / 1024 / 1024).toFixed(1)} MB` : `${Math.max(1, Math.round(bytes / 1024))} KB`;
}

export function BugReportButton({ state }: { state: UiState }) {
  const [phase, setPhase] = useState<Phase>("closed");
  const [title, setTitle] = useState("");
  const [description, setDescription] = useState("");
  const [context, setContext] = useState<BugReportContext | null>(null);
  const [screenshot, setScreenshot] = useState<string | null>(null);
  const [includeScreenshot, setIncludeScreenshot] = useState(true);
  const [screenshotError, setScreenshotError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<BugReportResult | null>(null);

  const snapshotContext = async () => {
    const shell = currentShell();
    return buildBugReportContext({
      state,
      version: await fetchAppVersion(),
      ...shell,
      environment: currentEnvironment(),
      errors: clientErrors.list(),
    });
  };

  // Capture before the dialog renders, so the screenshot shows the screen being reported.
  const open = async () => {
    if (phase !== "closed") return;
    setPhase("preparing");
    setError(null);
    setResult(null);
    setScreenshotError(null);
    if (canCaptureNatively()) {
      try {
        setScreenshot(await captureNativeScreenshot());
        setIncludeScreenshot(true);
      } catch (err) {
        setScreenshot(null);
        setScreenshotError(err instanceof Error ? err.message : String(err));
      }
    } else {
      setScreenshot(null);
    }
    setContext(await snapshotContext());
    setPhase("open");
  };

  const close = () => {
    if (busy) return;
    setPhase("closed");
    if (result) {
      setTitle("");
      setDescription("");
      setScreenshot(null);
      setResult(null);
    }
  };

  const captureFromDisplay = async () => {
    setPhase("capturing");
    setScreenshotError(null);
    try {
      setScreenshot(await captureDisplayScreenshot());
      setIncludeScreenshot(true);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      if (!/denied|abort|cancel/i.test(message)) setScreenshotError(message);
    } finally {
      setPhase("open");
    }
  };

  const retakeNative = async () => {
    setPhase("capturing");
    setScreenshotError(null);
    // Give React a frame to hide the dialog before the webview is snapshotted.
    await new Promise((resolve) => requestAnimationFrame(() => setTimeout(resolve, 50)));
    try {
      setScreenshot(await captureNativeScreenshot());
      setIncludeScreenshot(true);
    } catch (err) {
      setScreenshotError(err instanceof Error ? err.message : String(err));
    } finally {
      setPhase("open");
    }
  };

  const submit = async () => {
    if (!context || !title.trim() || busy) return;
    setBusy(true);
    setError(null);
    const response = await submitBugReport({
      title: title.trim(),
      description,
      context,
      screenshot: includeScreenshot ? screenshot : null,
    });
    setBusy(false);
    if (!response.ok) {
      setError(response.error);
      return;
    }
    setResult(response.result);
  };

  useEffect(() => {
    if (phase !== "open") return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") close();
      else if ((event.metaKey || event.ctrlKey) && event.key === "Enter" && !result) void submit();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  const native = canCaptureNatively();
  const display = !native && canCaptureDisplay();
  const sendsScreenshot = includeScreenshot && Boolean(screenshot);

  return (
    <>
      <button
        className="statusbar-action"
        onClick={() => void open()}
        disabled={phase === "preparing"}
        title="Report a bug from this screen"
        aria-label="Report a bug"
      >
        <I.IconBug size={12} />
        <span>{phase === "preparing" ? "Capturing…" : "Report bug"}</span>
      </button>

      {phase === "open" || phase === "capturing" ? (
        <div
          className="overlay bug-report-overlay"
          data-hidden={phase === "capturing"}
          onMouseDown={(event) => event.target === event.currentTarget && close()}
        >
          <div className="modal wide bug-report" role="dialog" aria-label="Report a bug">
            <div className="modal-head">
              <span className="bug-report-head">
                <I.IconBug size={14} />
                Report a bug
              </span>
              <button className="icon-btn" onClick={close} aria-label="Close">
                ×
              </button>
            </div>

            {result ? (
              <div className="modal-body">
                {result.issue ? (
                  <div className="bug-report-done" role="status">
                    <I.IconCheck size={14} />
                    <span>
                      Filed as{" "}
                      <a className="pr-link" href={result.issue.url} target="_blank" rel="noreferrer">
                        issue #{result.issue.number}
                      </a>
                      . Thank you.
                    </span>
                  </div>
                ) : (
                  <div className="banner neutral" role="status">
                    Dry run: nothing was filed on GitHub. This is the issue that would have been created.
                  </div>
                )}
                {result.warnings.map((warning) => (
                  <div key={warning} className="hint bug-report-warning">
                    {warning}
                  </div>
                ))}
                {result.dryRun ? <pre className="bug-report-context">{result.body}</pre> : null}
              </div>
            ) : (
              <div className="modal-body">
                <div className="field">
                  <label htmlFor="bug-title">Title</label>
                  <input
                    id="bug-title"
                    autoFocus
                    value={title}
                    maxLength={200}
                    placeholder="What went wrong?"
                    onChange={(event) => setTitle(event.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="bug-description">Description</label>
                  <textarea
                    id="bug-description"
                    rows={5}
                    value={description}
                    maxLength={20_000}
                    placeholder="What did you do, what did you expect, and what happened instead?"
                    onChange={(event) => setDescription(event.target.value)}
                  />
                </div>

                <div className="bug-report-shot">
                  <label className="update-toggle">
                    <input
                      type="checkbox"
                      checked={sendsScreenshot}
                      disabled={!screenshot}
                      onChange={(event) => setIncludeScreenshot(event.target.checked)}
                    />
                    <span>Include screenshot</span>
                    {screenshot ? <span className="hint">{formatBytes(dataUrlBytes(screenshot))}</span> : null}
                  </label>
                  <div className="bug-report-shot-actions">
                    {native ? (
                      <button className="btn tiny" onClick={() => void retakeNative()}>
                        Retake
                      </button>
                    ) : display ? (
                      <button className="btn tiny" onClick={() => void captureFromDisplay()}>
                        {screenshot ? "Recapture…" : "Capture screen…"}
                      </button>
                    ) : null}
                  </div>
                </div>
                {screenshot ? (
                  <img
                    className="bug-report-preview"
                    data-excluded={!sendsScreenshot}
                    src={screenshot}
                    alt="Screenshot that will be attached"
                  />
                ) : (
                  <div className="hint">
                    {screenshotError
                      ? `No screenshot: ${screenshotError}`
                      : display
                        ? "Your browser will ask which tab or window to capture; pick this one."
                        : "Screenshots are not available in this browser."}
                  </div>
                )}

                <details className="bug-report-details">
                  <summary>
                    Context that will be attached
                    <span className="hint">
                      {context?.view.label} · {context?.errors.length ?? 0} recent error
                      {context?.errors.length === 1 ? "" : "s"}
                    </span>
                  </summary>
                  <pre className="bug-report-context">{JSON.stringify(context, null, 2)}</pre>
                </details>

                {error ? (
                  <div className="banner" role="alert">
                    {error}
                  </div>
                ) : null}
              </div>
            )}

            <div className="modal-foot">
              {result ? (
                <button className="btn primary" onClick={close}>
                  Done
                </button>
              ) : (
                <>
                  <span className="hint grow">Files a GitHub issue on the Autopilot repository.</span>
                  <button className="btn" onClick={close} disabled={busy}>
                    Cancel
                  </button>
                  <button className="btn primary" onClick={() => void submit()} disabled={busy || !title.trim()}>
                    {busy ? "Filing…" : "File bug"}
                  </button>
                </>
              )}
            </div>
          </div>
        </div>
      ) : null}
    </>
  );
}
