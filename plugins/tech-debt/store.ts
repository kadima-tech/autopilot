import type { PluginStorage } from "@autopilot/plugin-api";
import { DebtCheckSchema, DebtItemSchema, PRIORITY_RANK, type DebtCheck, type DebtItem, type DebtSource } from "./model";

const ITEMS = "items";
const CHECKS = "checks";
const PENDING = "pending";
const CHECK_LIMIT = 50;

const keyOf = (projectId: string, id: string) => `${projectId}:${id}`;

/** Every item of a project, most urgent first, then newest. Entries that no longer parse are skipped. */
export async function listItems(storage: PluginStorage, projectId: string): Promise<DebtItem[]> {
  const items: DebtItem[] = [];
  for (const entry of await storage.list(ITEMS)) {
    if (!entry.key.startsWith(`${projectId}:`)) continue;
    const parsed = DebtItemSchema.safeParse(entry.value);
    if (parsed.success) items.push(parsed.data);
  }
  return items.sort((a, b) => PRIORITY_RANK[a.priority] - PRIORITY_RANK[b.priority] || b.createdAt.localeCompare(a.createdAt));
}

export async function getItem(storage: PluginStorage, projectId: string, id: string): Promise<DebtItem | null> {
  const parsed = DebtItemSchema.safeParse(await storage.get(ITEMS, keyOf(projectId, id)));
  return parsed.success ? parsed.data : null;
}

export async function putItem(storage: PluginStorage, item: DebtItem): Promise<void> {
  await storage.put(ITEMS, keyOf(item.projectId, item.id), DebtItemSchema.parse(item));
}

/** The newest checks of a project, newest first. */
export async function listChecks(storage: PluginStorage, projectId: string): Promise<DebtCheck[]> {
  const checks: DebtCheck[] = [];
  for (const entry of await storage.list(CHECKS)) {
    if (!entry.key.startsWith(`${projectId}:`)) continue;
    const parsed = DebtCheckSchema.safeParse(entry.value);
    if (parsed.success) checks.push(parsed.data);
  }
  return checks.sort((a, b) => b.at.localeCompare(a.at)).slice(0, CHECK_LIMIT);
}

export async function putCheck(storage: PluginStorage, check: DebtCheck): Promise<void> {
  await storage.put(CHECKS, keyOf(check.projectId, check.id), DebtCheckSchema.parse(check));
}

/** What a queued turn needs to remember until the worker answers. */
export async function rememberTurn(storage: PluginStorage, projectId: string, turnId: string, source: DebtSource): Promise<void> {
  await storage.put(PENDING, keyOf(projectId, turnId), source);
}

export async function recallTurn(storage: PluginStorage, projectId: string, turnId: string): Promise<DebtSource | null> {
  const value = await storage.get(PENDING, keyOf(projectId, turnId));
  return value && typeof value === "object" ? (value as DebtSource) : null;
}

export async function forgetTurn(storage: PluginStorage, projectId: string, turnId: string): Promise<void> {
  await storage.delete(PENDING, keyOf(projectId, turnId));
}
