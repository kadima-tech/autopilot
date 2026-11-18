import { randomUUID } from "node:crypto";
import {
  decryptHarnessCredential,
  harnessCredentialMethods,
  type BrokerUsageProfile,
  type HarnessCredentialProbe,
  type HarnessUsage,
  type ProfileUsageReport,
} from "@autopilot/contracts";
import { workerHarness } from "./harness-modules";
import { emptyUsage } from "./harness-modules/usage-kit";
import type { UsageCredential } from "./harness-modules/types";
import { NO_USAGE_SOURCE, cachedUsage, forgetUsage, usageSignature } from "./usage";

/**
 * The allowance of each configured account.
 *
 * A configured account carries its own credential (a vault secret, or a
 * subscription the credential broker holds), so no machine has a sign-in
 * folder for it and the folder probes in `usage.ts` never see it. This reads
 * each account's allowance with that credential instead: a vault secret is
 * decrypted in memory, a broker account gets a short-lived token from the
 * control plane, and the harness's `credentialUsage` hook asks the provider.
 * Nothing secret is kept, logged or reported; only the allowance is.
 */

/** A minted broker token for one account, or why there is none. */
export type BrokerTokenAnswer =
  | { ok: true; accessToken: string; accountId: string | null; plan: string | null }
  | { ok: false; error: string };

export interface ProfileUsageSources {
  vaultKey: string | null;
  /** Vault credentials this runtime may decrypt, as ciphertext. */
  credentials: readonly HarnessCredentialProbe[];
  /** Broker-held accounts this runtime may ask a token for. */
  brokerProfiles: readonly BrokerUsageProfile[];
  brokerToken(profileId: string): Promise<BrokerTokenAnswer>;
}

/** What to say when a harness cannot read the allowance of this kind of credential. */
export function noUsageSource(kind: string): HarnessUsage {
  const method = harnessCredentialMethods().find((entry) => entry.kind === kind);
  if (method?.billing === "credits") {
    return emptyUsage(`${method.label}: billed as API credits; the provider does not report a balance for it.`);
  }
  return emptyUsage(NO_USAGE_SOURCE);
}

function cacheKey(profileId: string): string {
  return `profile:${profileId}`;
}

/** Forget what was read for these accounts: their credential may have changed. */
export function forgetProfileUsage(profileIds: Iterable<string>): void {
  for (const profileId of profileIds) forgetUsage(cacheKey(profileId));
}

async function credentialUsage(harnessId: string, credential: UsageCredential): Promise<HarnessUsage> {
  const probe = workerHarness(harnessId)?.credentialUsage;
  return (probe ? await probe(credential) : null) ?? noUsageSource(credential.kind);
}

function vaultUsage(vaultKey: string, probe: HarnessCredentialProbe): Promise<HarnessUsage> {
  return cachedUsage(cacheKey(probe.profileId), async () => {
    if (!workerHarness(probe.harnessId)?.credentialUsage) return noUsageSource(probe.kind);
    let value: string;
    try {
      value = await decryptHarnessCredential(vaultKey, probe.ciphertext);
    } catch {
      return emptyUsage(`${probe.envVar} could not be decrypted on this runtime, so its usage cannot be read.`, "error");
    }
    return credentialUsage(probe.harnessId, { kind: probe.kind, value, accountId: null, plan: null });
  });
}

function brokerUsage(profile: BrokerUsageProfile, sources: ProfileUsageSources): Promise<HarnessUsage> {
  return cachedUsage(cacheKey(profile.profileId), async () => {
    // Ask the broker for a token only when something can use it.
    if (!workerHarness(profile.harnessId)?.credentialUsage) return noUsageSource("broker");
    const token = await sources.brokerToken(profile.profileId);
    if (!token.ok) return emptyUsage(`Usage is unavailable: ${token.error}`, "error");
    return credentialUsage(profile.harnessId, {
      kind: "broker",
      value: token.accessToken,
      accountId: token.accountId,
      plan: token.plan,
    });
  });
}

/** Read every configured account's allowance this runtime can reach. */
export async function readProfileUsage(sources: ProfileUsageSources): Promise<ProfileUsageReport[]> {
  const vaultKey = sources.vaultKey;
  const reads: Array<Promise<ProfileUsageReport>> = [];
  if (vaultKey) {
    for (const probe of sources.credentials) {
      reads.push(vaultUsage(vaultKey, probe).then((usage) => ({ profileId: probe.profileId, usage })));
    }
  }
  for (const profile of sources.brokerProfiles) {
    reads.push(brokerUsage(profile, sources).then((usage) => ({ profileId: profile.profileId, usage })));
  }
  return Promise.all(reads);
}

/** Change signature of a set of reports, so an unchanged allowance is not sent again. */
export function profileUsageSignature(reports: readonly ProfileUsageReport[]): string {
  return reports
    .map((report) => `${report.profileId}:${usageSignature(report.usage)}`)
    .sort()
    .join("|");
}

const BROKER_TOKEN_TIMEOUT_MS = 15_000;

/**
 * Ask the control plane for broker tokens over the runtime's socket. Each
 * request is answered by one `broker.token.result`; an unanswered one fails
 * after a timeout rather than holding the usage read.
 */
export function brokerTokenRequester(send: (message: Record<string, unknown>) => boolean) {
  const pending = new Map<string, (answer: BrokerTokenAnswer) => void>();
  return {
    request(profileId: string): Promise<BrokerTokenAnswer> {
      const requestId = randomUUID();
      return new Promise<BrokerTokenAnswer>((resolve) => {
        const timer = setTimeout(() => {
          pending.delete(requestId);
          resolve({ ok: false, error: "the control plane did not answer the broker token request" });
        }, BROKER_TOKEN_TIMEOUT_MS);
        pending.set(requestId, (answer) => {
          clearTimeout(timer);
          pending.delete(requestId);
          resolve(answer);
        });
        if (!send({ type: "broker.token", requestId, profileId })) {
          pending.get(requestId)?.({ ok: false, error: "the runtime is not connected to the control plane" });
        }
      });
    },
    /** Settle a request from its `broker.token.result`. */
    answer(message: Record<string, unknown>): void {
      const settle = pending.get(String(message.requestId ?? ""));
      if (!settle) return;
      if (message.ok === true && typeof message.accessToken === "string" && message.accessToken) {
        settle({
          ok: true,
          accessToken: message.accessToken,
          accountId: typeof message.accountId === "string" && message.accountId ? message.accountId : null,
          plan: typeof message.planType === "string" && message.planType ? message.planType : null,
        });
        return;
      }
      settle({ ok: false, error: typeof message.error === "string" && message.error ? message.error : "the broker refused the token" });
    },
  };
}
