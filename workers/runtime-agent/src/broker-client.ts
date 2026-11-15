/*
 * Worker-side broker client.
 *
 * A worker never refreshes a subscription token. It presents the lease-bound
 * capability to the control plane's mint endpoint and receives a short-lived
 * access token. The refresh token is not in this process, this request or the
 * response.
 */

import type { BrokerMintedToken, LeaseBrokerCapability } from "@autopilot/contracts";
import { CODEX_REFRESH_BUDGET_MS, GROK_HELPER_BUDGET_MS, isSubscriptionHarness } from "@autopilot/contracts";

export interface BrokerMintOptions {
  controlBase: string | null | undefined;
  capability: Pick<LeaseBrokerCapability, "mintPath" | "token">;
  /** Defaults to the Codex callback budget; the Grok helper passes its own. */
  timeoutMs?: number;
  fetchImpl?: typeof fetch;
  /** The harness just got a 401 with the token it holds. */
  forceRefresh?: boolean;
}

export type BrokerMintResult =
  | { ok: true; token: BrokerMintedToken }
  | { ok: false; error: string; code: string | null };

/** Resolve the capability's path against the worker's control-plane base. */
export function brokerMintUrl(controlBase: string | null | undefined, mintPath: string): string | null {
  if (!controlBase) return null;
  try {
    const base = controlBase.endsWith("/") ? controlBase : `${controlBase}/`;
    // A leading slash would discard a reverse-proxy path prefix, so join the
    // path relative to the control base instead.
    return new URL(mintPath.replace(/^\/+/, ""), base).toString();
  } catch {
    return null;
  }
}

/**
 * Ask the broker for one access token.
 *
 * The budget is bounded below the vendor's own callback budget: Codex waits
 * about ten seconds and Grok kills a headless provider after a few, so a slow
 * broker produces a clear adapter error instead of a hang.
 */
export async function mintAccessToken(options: BrokerMintOptions): Promise<BrokerMintResult> {
  const url = brokerMintUrl(options.controlBase, options.capability.mintPath);
  if (!url) {
    return { ok: false, code: "broker_unavailable", error: "the worker has no control-plane URL for the credential broker" };
  }
  const fetchImpl = options.fetchImpl ?? fetch;
  const timeoutMs = options.timeoutMs ?? CODEX_REFRESH_BUDGET_MS;
  let response: Response;
  try {
    response = await fetchImpl(url, {
      method: "POST",
      headers: {
        authorization: `Bearer ${options.capability.token}`,
        "content-type": "application/json",
      },
      body: JSON.stringify(options.forceRefresh ? { forceRefresh: true } : {}),
      signal: AbortSignal.timeout(timeoutMs),
    });
  } catch (err) {
    const timedOut = err instanceof Error && err.name === "TimeoutError";
    return {
      ok: false,
      code: "broker_unavailable",
      error: timedOut
        ? `the credential broker did not answer within ${timeoutMs}ms`
        : "the credential broker could not be reached",
    };
  }
  let body: Record<string, unknown> = {};
  try {
    body = (await response.json()) as Record<string, unknown>;
  } catch {
    body = {};
  }
  if (!response.ok || typeof body.accessToken !== "string" || !body.accessToken) {
    return {
      ok: false,
      code: typeof body.code === "string" ? body.code : null,
      error:
        typeof body.error === "string" && body.error
          ? body.error
          : `the credential broker refused the mint (HTTP ${response.status})`,
    };
  }
  const expiresAt = typeof body.expiresAt === "string" ? body.expiresAt : new Date(Date.now() + 30 * 60_000).toISOString();
  return {
    ok: true,
    token: {
      accessToken: body.accessToken,
      expiresAt,
      accountId: String(body.accountId ?? ""),
      planType: typeof body.planType === "string" ? body.planType : null,
      // The broker names the harness the account belongs to; trust only a declared broker harness.
      harnessId: isSubscriptionHarness(body.harnessId) ? body.harnessId : "",
      billing: "subscription",
      billingLabel: typeof body.billingLabel === "string" ? body.billingLabel : "Subscription usage",
    },
  };
}

/** The Grok helper's tighter budget, exported so the script and tests agree. */
export const GROK_BROKER_BUDGET_MS = GROK_HELPER_BUDGET_MS;
