import type { Db } from "../db";

type Row = Record<string, any>;

/** The header the app names its computer in (`apps/native/shared/src/api.rs`). */
export const MACHINE_HEADER = "x-autopilot-machine";
const KEY = "client.user_machine";
/** An unchanged machine is written again at most this often. */
const REFRESH_MS = 60_000;

let last: { machineId: string; at: number } | null = null;

/**
 * Remember the computer the user acted from: the machine id the app sent with
 * a command or a message. "My computer" in an investigation means this one,
 * not the computer the agent runs on.
 */
export async function recordUserMachine(db: Db, value: unknown, now = Date.now()): Promise<void> {
  const machineId = typeof value === "string" ? value.trim().slice(0, 200) : "";
  if (!machineId) return;
  if (last && last.machineId === machineId && now - last.at < REFRESH_MS) return;
  last = { machineId, at: now };
  await db.rows(
    `insert into app_settings (key, value, updated_at) values ($1, $2::jsonb, now())
     on conflict (key) do update set value = excluded.value, updated_at = now()`,
    [KEY, JSON.stringify({ machineId })],
  );
}

/** Forget the in-memory throttle (tests). */
export function resetUserMachineCache(): void {
  last = null;
}

/** The machine id the user last acted from; empty when no app has said. */
export async function userMachine(db: Db): Promise<string> {
  const setting = await db.one<Row>(`select value from app_settings where key = $1`, [KEY]);
  const value = typeof setting?.value === "string" ? JSON.parse(setting.value) : setting?.value;
  return typeof value?.machineId === "string" ? value.machineId : "";
}

/** The approved runtime on the computer the user last acted from, if it runs one. */
export async function userRuntime(db: Db): Promise<{ id: string; name: string } | null> {
  const machineId = await userMachine(db);
  if (!machineId) return null;
  const row = await db.one<Row>(
    `select id, name from runtimes where machine_id = $1 and approval_state = 'approved' and removed_at is null
      order by last_seen desc nulls last limit 1`,
    [machineId],
  );
  return row ? { id: String(row.id), name: String(row.name ?? row.id) } : null;
}
