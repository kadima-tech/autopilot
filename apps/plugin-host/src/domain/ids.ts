import { randomUUID } from "node:crypto";

/** Short, prefixed ids. The prefix is for humans reading logs, not semantics. */
export function newId(prefix: string): string {
  return `${prefix}_${randomUUID().replace(/-/g, "").slice(0, 10)}`;
}
