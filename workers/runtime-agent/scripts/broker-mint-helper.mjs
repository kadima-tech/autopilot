#!/usr/bin/env node
/*
 * Grok `auth_provider_command` helper.
 *
 * Grok runs this on a background refresh (GROK_AUTH_EXPIRED=1) and kills it
 * after a few seconds, so it prints one JSON object and never waits for input.
 * It asks the Autopilot broker for a short-lived access token; the refresh
 * token stays in the control plane.
 *
 * Environment:
 *   AUTOPILOT_BROKER_MINT_URL    absolute control-plane mint URL
 *   AUTOPILOT_BROKER_MINT_TOKEN  lease-bound capability
 *   AUTOPILOT_BROKER_BUDGET_MS   optional, must stay below Grok's own timeout
 */

const url = process.env.AUTOPILOT_BROKER_MINT_URL ?? "";
const token = process.env.AUTOPILOT_BROKER_MINT_TOKEN ?? "";
const budget = Number(process.env.AUTOPILOT_BROKER_BUDGET_MS ?? "3500");

function fail(message) {
  // stderr only: stdout is the token contract. The message never contains the
  // capability or any token.
  process.stderr.write(`autopilot broker helper: ${message}\n`);
  process.exit(1);
}

if (!url) fail("AUTOPILOT_BROKER_MINT_URL is not set");
if (!token) fail("AUTOPILOT_BROKER_MINT_TOKEN is not set");
if (!Number.isFinite(budget) || budget <= 0 || budget > 6000) {
  fail("AUTOPILOT_BROKER_BUDGET_MS must be between 1 and 6000");
}

try {
  const response = await fetch(url, {
    method: "POST",
    headers: {
      authorization: `Bearer ${token}`,
      "content-type": "application/json",
    },
    body: JSON.stringify({ forceRefresh: process.env.GROK_AUTH_EXPIRED === "1" }),
    signal: AbortSignal.timeout(budget),
  });
  const body = await response.json().catch(() => ({}));
  if (!response.ok || typeof body.accessToken !== "string" || !body.accessToken) {
    fail(typeof body.error === "string" && body.error ? body.error : `broker answered HTTP ${response.status}`);
  }
  const expiresAt = Date.parse(body.expiresAt ?? "");
  const seconds = Number.isFinite(expiresAt)
    ? Math.max(30, Math.floor((expiresAt - Date.now()) / 1000))
    : 30 * 60;
  // Grok accepts a bare token or this JSON. expires_in is optional but stops a
  // stale token being reused after the broker's own expiry.
  process.stdout.write(
    `${JSON.stringify({ access_token: body.accessToken, expires_in: seconds, issuer: "autopilot-broker" })}\n`,
  );
} catch (err) {
  const timeout = err && err.name === "TimeoutError";
  fail(timeout ? `broker did not answer within ${budget}ms` : "broker request failed");
}
