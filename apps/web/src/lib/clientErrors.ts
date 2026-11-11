import { BUG_REPORT_MAX_ERRORS, type BugReportClientError } from "@autopilot/contracts";

const MAX_MESSAGE = 2000;
const MAX_STACK = 4000;

function clip(value: string, max: number): string {
  return value.length > max ? `${value.slice(0, max - 1)}…` : value;
}

function describe(value: unknown): string {
  if (value instanceof Error) return `${value.name}: ${value.message}`;
  if (typeof value === "string") return value;
  try {
    return JSON.stringify(value) ?? String(value);
  } catch {
    return String(value);
  }
}

/** The newest client-side errors, oldest first, for attaching to a bug report. */
export class ClientErrorBuffer {
  private entries: BugReportClientError[] = [];

  constructor(private readonly capacity = BUG_REPORT_MAX_ERRORS) {}

  record(kind: BugReportClientError["kind"], values: unknown[], now = new Date()): void {
    const error = values.find((value): value is Error => value instanceof Error);
    const message = clip(values.map(describe).join(" ").trim() || "(empty)", MAX_MESSAGE);
    const entry: BugReportClientError = { at: now.toISOString(), kind, message };
    if (error?.stack) entry.stack = clip(error.stack, MAX_STACK);
    this.entries.push(entry);
    if (this.entries.length > this.capacity) this.entries.splice(0, this.entries.length - this.capacity);
  }

  list(): BugReportClientError[] {
    return this.entries.map((entry) => ({ ...entry }));
  }

  clear(): void {
    this.entries = [];
  }
}

export const clientErrors = new ClientErrorBuffer();

let installed = false;

export function installClientErrorCapture(buffer = clientErrors): void {
  if (installed) return;
  installed = true;

  window.addEventListener("error", (event) => {
    buffer.record("error", [event.error ?? event.message ?? "Script error"]);
  });
  window.addEventListener("unhandledrejection", (event) => {
    buffer.record("unhandledrejection", [event.reason]);
  });

  const original = console.error.bind(console);
  let inside = false;
  console.error = (...args: unknown[]) => {
    // describe() can stringify objects whose getters log; don't recurse into ourselves.
    if (!inside) {
      inside = true;
      try {
        buffer.record("console.error", args);
      } finally {
        inside = false;
      }
    }
    original(...args);
  };
}
