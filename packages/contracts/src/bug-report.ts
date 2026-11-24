import { z } from "zod";

export const BUG_REPORT_MAX_ERRORS = 20;
export const BUG_REPORT_MAX_SCREENSHOT_BYTES = 8 * 1024 * 1024;
/** The label a filed report carries; a ticket with it is a bug. */
export const BUG_REPORT_LABEL = "bug";
/** The first line of a filed report's body, so a ticket made from one is known as a bug. */
export const BUG_REPORT_MARKER = "<!-- autopilot:bug-report v1 -->";
/** How many earlier reports a follow-up may name. */
export const BUG_REPORT_MAX_EARLIER = 10;

/** Who made a call that failed: an engineering run, a canvas turn, a PM turn or a design turn. */
export const BUG_REPORT_CALLER_KINDS = ["workstream", "canvas", "pm", "design"] as const;

const id = z.string().max(200);
const label = z.string().max(500);

const namedRef = z.object({ id, name: label });
const titledRef = z.object({ id, title: label, status: z.string().max(80).optional() });

export const bugReportClientErrorSchema = z.object({
  at: z.string().max(40),
  kind: z.enum(["error", "unhandledrejection", "console.error"]),
  message: z.string().max(2000),
  stack: z.string().max(4000).optional(),
});

/**
 * The computer the user was on when they reported, named the way an
 * investigation target names it: the machine id both the app and a worker
 * report, and the runtime registered for that machine when there is one.
 */
export const bugReportComputerSchema = z.object({
  name: label,
  machineId: z.string().max(80).nullable(),
  host: z.string().max(300).nullable(),
  runtime: z.object({ id, name: label, status: z.string().max(40) }).nullable(),
});

/** The call a report starts from, when it starts from an error. */
export const bugReportFailingCallSchema = z.object({
  /** The chat the call was made in: `workstream`, `canvas`, `planning`, … */
  surface: z.string().max(40),
  surfaceId: id,
  callerKind: z.enum(BUG_REPORT_CALLER_KINDS),
  /** The tool's id: a plugin tool's key, else the harness tool's name. */
  toolId: z.string().max(200),
  command: z.string().max(4000).optional(),
  error: z.string().max(20_000),
});

export const bugReportContextSchema = z.object({
  reportedAt: z.string().max(40),
  view: z.object({
    name: z.string().max(40),
    label: z.string().max(80),
    route: z.string().max(500),
    url: z.string().max(2000),
  }),
  selection: z.object({
    projectFilter: z.string().max(200),
    project: namedRef.nullable(),
    workstream: titledRef.extend({ branch: z.string().max(300).optional() }).nullable(),
    projectTask: titledRef.nullable(),
  }),
  app: z.object({
    commit: z.string().max(64),
    branch: z.string().max(300),
    startedAt: z.string().max(40),
    shell: z.enum(["tauri", "electron", "browser", "native"]),
    desktopPlatform: z.string().max(40).nullable(),
  }),
  runtime: z.object({
    connection: z.string().max(40),
    runtimesOnline: z.number().int().nonnegative(),
    runtimes: z
      .array(z.object({ name: label, status: z.string().max(40), activeRuns: z.number().int().nonnegative(), os: z.string().max(80).nullable() }))
      .max(50),
    harnesses: z
      .array(z.object({ id, name: label, status: z.string().max(40), version: z.string().max(80).nullable() }))
      .max(50),
    uiStall: z.object({ ms: z.number(), view: z.string().max(40) }).nullable(),
  }),
  environment: z.object({
    userAgent: z.string().max(1000),
    platform: z.string().max(200),
    language: z.string().max(40),
    viewport: z.string().max(40),
    pixelRatio: z.number(),
    timeZone: z.string().max(80),
  }),
  errors: z.array(bugReportClientErrorSchema).max(BUG_REPORT_MAX_ERRORS),
  /** Optional so reports from older clients still read. */
  computer: bugReportComputerSchema.optional(),
  failingCall: bugReportFailingCallSchema.optional(),
});

export const bugReportRequestSchema = z.object({
  title: z.string().trim().min(1, "A title is required").max(200),
  description: z.string().max(20_000).default(""),
  context: bugReportContextSchema,
  screenshot: z
    .string()
    .regex(/^data:image\/(png|jpeg|webp);base64,[A-Za-z0-9+/=]+$/, "The screenshot must be a PNG, JPEG or WebP data URL")
    .nullable()
    .optional(),
  /** Earlier reports of the same symptom ("still fails after #573"), by issue number. */
  earlierIssues: z.array(z.number().int().positive()).max(BUG_REPORT_MAX_EARLIER).default([]),
});

export type BugReportClientError = z.infer<typeof bugReportClientErrorSchema>;
export type BugReportContext = z.infer<typeof bugReportContextSchema>;
export type BugReportComputer = z.infer<typeof bugReportComputerSchema>;
export type BugReportFailingCall = z.infer<typeof bugReportFailingCallSchema>;
export type BugReportCallerKind = (typeof BUG_REPORT_CALLER_KINDS)[number];
export type BugReportRequest = z.input<typeof bugReportRequestSchema>;

export interface BugReportResult {
  ok: true;
  dryRun: boolean;
  issue: { number: number; url: string } | null;
  screenshotUrl: string | null;
  warnings: string[];
  /** Earlier reports of this symptom the issue links, with their pull requests. */
  earlier: BugReportEarlierAttempt[];
  /** The Markdown that was (or, in a dry run, would have been) filed. */
  body: string;
}

export interface BugReportEarlierAttempt {
  number: number;
  url: string;
  title: string;
  state: string;
  pullRequests: Array<{ number: number; url: string; title: string; state: string }>;
}
