import { createHash } from "node:crypto";
import type { NodeTurnResult } from "@autopilot/contracts";
import type { PluginStorage } from "@autopilot/plugin-api";
import { DebtOutputSchema, type DebtCheck, type DebtItem, type DebtOrigin, type DebtSource } from "./model";
import { forgetTurn, getItem, putCheck, putItem, recallTurn } from "./store";

/** The same finding at the same place is the same item, however often a scan finds it. */
export function itemId(projectId: string, location: string, title: string): string {
  const digest = createHash("sha1").update(`${projectId}\n${location.toLowerCase()}\n${title.toLowerCase()}`).digest("hex");
  return `debt_${digest.slice(0, 16)}`;
}

/**
 * The worker finished a debt turn: record what it found and that it checked.
 * A turn that failed, or wrote something unreadable, is recorded as a failed
 * check and nothing else. This never throws and never emits an event, so a
 * debt node cannot hold up the ticket or the merge it follows.
 */
export async function recordDebtTurn(
  storage: PluginStorage,
  result: NodeTurnResult,
  defaultOrigin: DebtOrigin,
  now: string = new Date().toISOString(),
): Promise<DebtCheck | null> {
  const source = await recallTurn(storage, result.projectId, result.turnId);
  if (!source) return null;
  const check = (state: DebtCheck["state"], summary: string, found: number, couldNotInspect: string[] = []): DebtCheck => ({
    id: result.turnId,
    projectId: result.projectId,
    kind: source.kind,
    state,
    summary,
    found,
    couldNotInspect,
    source,
    at: now,
  });
  try {
    const parsed = result.status === "completed" ? DebtOutputSchema.safeParse(result.output) : null;
    if (!parsed?.success) {
      const why = result.status !== "completed" ? result.error || `The turn ${result.status}.` : "The agent finished without a readable debt.json.";
      const saved = check("failed", why, 0);
      await putCheck(storage, saved);
      return saved;
    }
    const output = parsed.data;
    let found = 0;
    for (const finding of output.findings) {
      const id = itemId(result.projectId, finding.location, finding.title);
      const existing = await getItem(storage, result.projectId, id);
      // A finding already on record keeps its priority, status and any question put to the user.
      await putItem(
        storage,
        existing
          ? { ...existing, description: finding.description, whyItMatters: finding.whyItMatters, updatedAt: now }
          : { ...finding, id, projectId: result.projectId, origin: finding.origin ?? defaultOrigin, status: "open", source, createdAt: now, updatedAt: now },
      );
      found += 1;
    }
    const state = output.checked && output.couldNotInspect.length === 0 ? "checked" : output.checked ? "incomplete" : "failed";
    const saved = check(state, output.summary, found, output.couldNotInspect);
    await putCheck(storage, saved);
    return saved;
  } catch {
    return null;
  } finally {
    await forgetTurn(storage, result.projectId, result.turnId).catch(() => undefined);
  }
}

export type { DebtItem, DebtSource };
