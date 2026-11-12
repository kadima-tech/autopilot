import { z } from "zod";

export const BUG_REPORT_MAX_ERRORS = 20;
export const BUG_REPORT_MAX_SCREENSHOT_BYTES = 8 * 1024 * 1024;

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
});

export type BugReportClientError = z.infer<typeof bugReportClientErrorSchema>;
export type BugReportContext = z.infer<typeof bugReportContextSchema>;
export type BugReportRequest = z.input<typeof bugReportRequestSchema>;

export interface BugReportResult {
  ok: true;
  dryRun: boolean;
  issue: { number: number; url: string } | null;
  screenshotUrl: string | null;
  warnings: string[];
  /** The Markdown that was (or, in a dry run, would have been) filed. */
  body: string;
}
