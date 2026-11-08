import type { HarnessUsage, HarnessUsageWindow } from "@autopilot/contracts";

/**
 * Usage rendering shared by the sidebar and the harness panel.
 *
 * A window is either a percentage meter (5-hour, weekly) or an absolute balance
 * (credits, API funds). Both render with the same grammar so a mixed set of
 * harnesses stays scannable.
 */

export function windowShortLabel(window: HarnessUsageWindow): string {
  if (window.key === "five_hour") return "5h";
  if (window.key === "primary") {
    if (window.windowSeconds === null) return "5h";
    if (window.windowSeconds >= 6 * 86400) return "wk";
    if (window.windowSeconds <= 6 * 3600) return `${Math.max(1, Math.round(window.windowSeconds / 3600))}h`;
    return "now";
  }
  if (window.key === "seven_day" || window.key === "secondary") return "wk";
  if (window.key.includes("opus")) return "opus";
  if (window.key.includes("sonnet")) return "sonnet";
  if (window.key === "extra_usage") return "extra";
  if (window.key === "credits" || window.key.startsWith("balance")) return "bal";
  if (window.windowSeconds !== null && window.windowSeconds >= 6 * 86400) return "wk";
  if (window.windowSeconds !== null && window.windowSeconds <= 6 * 3600) return "5h";
  return window.label.slice(0, 4).toLowerCase();
}

function formatNumber(value: number): string {
  if (Number.isInteger(value)) return String(value);
  return value.toFixed(1).replace(/\.0$/, "");
}

/** How the provider structures this plan, in words rather than an enum. */
export function allowanceLabel(usage: HarnessUsage): string {
  switch (usage.allowance) {
    case "windowed":
      return "5-hour + weekly";
    case "weekly":
      return "weekly";
    case "total":
      return "total allowance";
    default:
      return usage.windows.length > 0 ? "metered" : "usage not reported";
  }
}

export function formatUsageValue(window: HarnessUsageWindow): string {
  if (window.unlimited) return "unlimited";
  if (window.usedPercent !== null) return `${Math.round(window.usedPercent)}%`;
  if (window.remaining !== null) {
    return `${formatNumber(window.remaining)}${window.unit ? ` ${window.unit}` : ""}`;
  }
  if (window.limit !== null) return `${formatNumber(window.limit)}${window.unit ? ` ${window.unit}` : ""}`;
  return "—";
}

function until(iso: string | null): string | null {
  if (!iso) return null;
  const ms = new Date(iso).getTime() - Date.now();
  if (Number.isNaN(ms)) return null;
  if (ms <= 0) return "resetting";
  const minutes = Math.max(1, Math.round(ms / 60000));
  const days = Math.floor(minutes / 1440);
  const hours = Math.floor((minutes % 1440) / 60);
  const mins = minutes % 60;
  if (days > 0) return `${days}d ${hours}h`;
  if (hours > 0) return `${hours}h ${mins}m`;
  return `${mins}m`;
}

function tone(window: HarnessUsageWindow): string {
  if (window.usedPercent === null) return "dim";
  if (window.usedPercent >= 95) return "red";
  if (window.usedPercent >= 75) return "amber";
  return "green";
}

function windowTitle(window: HarnessUsageWindow, stale: boolean): string {
  const reset = until(window.resetsAt);
  return [
    `${window.label}: ${formatUsageValue(window)}${window.usedPercent !== null ? " used" : " remaining"}`,
    reset ? `resets in ${reset}` : null,
    stale ? "last known value — latest refresh failed" : null,
  ]
    .filter(Boolean)
    .join(" · ");
}

/** A compact row: one or two meters, suitable for a 296px sidebar. */
export function UsageMeter({ usage, compact = false }: { usage: HarnessUsage; compact?: boolean }) {
  if (usage.windows.length === 0) {
    return <span className="usage-note">{usage.detail ?? "Usage unavailable"}</span>;
  }

  const windows = compact ? usage.windows.slice(0, 2) : usage.windows;
  return (
    <span className={`usage-meter${compact ? " compact" : ""}`}>
      {windows.map((window) => (
        <span className="usage-window" key={window.key} title={windowTitle(window, usage.stale)}>
          <span className="usage-label">{windowShortLabel(window)}</span>
          {window.usedPercent !== null && (
            <span className="usage-track">
              <span className={`usage-fill ${tone(window)}`} style={{ width: `${window.usedPercent}%` }} />
            </span>
          )}
          <span className="usage-value">{formatUsageValue(window)}</span>
        </span>
      ))}
      {usage.stale && (
        <span className="usage-stale" title={usage.detail ?? "The latest refresh failed"}>
          stale
        </span>
      )}
    </span>
  );
}

/** Full detail for the harness panel: labels, meters, resets and provenance. */
export function UsageDetails({ usage }: { usage: HarnessUsage }) {
  return (
    <div className="usage-details">
      {usage.windows.map((window) => {
        const reset = until(window.resetsAt);
        return (
          <div className="usage-detail-row" key={window.key}>
            <span className="usage-label">{window.label}</span>
            {window.usedPercent !== null && (
              <span className="usage-track">
                <span className={`usage-fill ${tone(window)}`} style={{ width: `${window.usedPercent}%` }} />
              </span>
            )}
            {window.usedPercent === null && window.unlimited && (
              <span className="usage-track">
                <span className={`usage-fill ${tone(window)}`} style={{ width: "100%" }} />
              </span>
            )}
            <span className="usage-value">{formatUsageValue(window)}</span>
            <span className="usage-reset">
              {window.usedPercent !== null ? "used" : "remaining"}
              {reset ? ` · resets in ${reset}` : ""}
            </span>
          </div>
        );
      })}

      {usage.detail && usage.windows.length > 0 && (
        <div className={`usage-note${usage.status === "error" ? " usage-error" : ""}`}>{usage.detail}</div>
      )}
      {usage.windows.length === 0 && (
        <div className={`usage-note${usage.status === "error" ? " usage-error" : ""}`}>
          {usage.detail ?? "This harness does not report usage."}
        </div>
      )}
      {usage.stale && <div className="usage-note">Showing the last known values; the latest refresh failed.</div>}
      {usage.fetchedAt && (
        <div className="usage-note">
          Checked {new Date(usage.fetchedAt).toLocaleString()}
          {usage.plan ? ` · ${usage.plan}` : usage.subscription ? ` · ${usage.subscription}` : ""}
        </div>
      )}
    </div>
  );
}

/** One-line summary used where a meter would be too large (e.g. task dialog). */
export function usageSummary(usage: HarnessUsage | null | undefined): string {
  if (!usage) return "";
  const plan = usage.plan ?? usage.subscription;
  const meters = usage.windows
    .slice(0, 2)
    .map((window) => `${windowShortLabel(window)} ${formatUsageValue(window)}`);
  return [plan, ...meters].filter(Boolean).join(" · ");
}
