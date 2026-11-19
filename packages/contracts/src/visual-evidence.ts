import { z } from "zod";

/*
 * Whether a finished run owes the user a screenshot, and whether it delivered.
 *
 * A run that changes something the user can see should end with visual
 * evidence of the result. This module is the one place that decides, from the
 * paths a run changed, whether the change is visual, and that words the
 * outcome. The API records the decision on `run.completed`; the PM report and
 * the task read that record instead of re-deciding, so the two surfaces can
 * never disagree about whether a screenshot was expected.
 *
 * The decision is a heuristic over paths, deliberately conservative about what
 * it calls non-visual: documentation, tests and lockfiles never count. A
 * screenshot the agent published is itself evidence that it judged the change
 * visual, so a change the heuristic misses is still treated as visual when one
 * was attached.
 */

export const VisualEvidenceStatus = z.enum([
  /** A visual change with at least one screenshot attached. */
  "attached",
  /** A visual change without a screenshot: the evidence is missing. */
  "missing",
  /** The change has no user-visible effect; no screenshot is expected. */
  "not_visual",
  /** The run changed nothing; nothing is attached. */
  "no_changes",
]);
export type VisualEvidenceStatus = z.infer<typeof VisualEvidenceStatus>;

export const VisualEvidence = z.object({
  status: VisualEvidenceStatus,
  visual: z.boolean(),
  /** Changed paths that made the change visual (bounded), for the record. */
  visualPaths: z.array(z.string()).default([]),
  /** Screenshots attached to the run. */
  images: z.number().int().nonnegative().default(0),
  /** Why capture was not possible, as the agent reported it. */
  captureNote: z.string().default(""),
  /** The outcome as one sentence, shown on the report and the task. */
  text: z.string(),
});
export type VisualEvidence = z.infer<typeof VisualEvidence>;

/** How many visual paths a record keeps; enough to explain, not a file list. */
const MAX_VISUAL_PATHS = 5;

/** Longest capture-failure note kept on the record. */
export const MAX_CAPTURE_NOTE = 300;

/** Files that render, style or are shown as-is. */
const VISUAL_EXTENSIONS = new Set([
  "css",
  "scss",
  "sass",
  "less",
  "styl",
  "html",
  "htm",
  "vue",
  "svelte",
  "jsx",
  "tsx",
  "astro",
  "svg",
  "png",
  "jpg",
  "jpeg",
  "gif",
  "webp",
  "avif",
  "ico",
  "woff",
  "woff2",
  "ttf",
  "otf",
  "xib",
  "storyboard",
]);

/** Directories whose code draws the interface, whatever its language. */
const VISUAL_SEGMENTS = new Set([
  "ui",
  "board",
  "chat",
  "present",
  "editor",
  "canvas",
  "sidebar",
  "dialog",
  "components",
  "component",
  "views",
  "view",
  "pages",
  "screens",
  "screen",
  "widgets",
  "layouts",
  "layout",
  "templates",
  "styles",
  "theme",
  "themes",
  "assets",
  "public",
]);

/** Paths that never change what the user sees, even inside a visual directory. */
function excluded(path: string, segments: string[], file: string): boolean {
  if (/\.(md|mdx|txt|rst|adoc)$/i.test(file)) return true;
  if (/(^|[.-])(test|spec|stories|snap)\.[^.]+$/i.test(file) || file.endsWith(".snap")) return true;
  if (/^(package-lock\.json|pnpm-lock\.yaml|yarn\.lock|Cargo\.lock|bun\.lockb?)$/.test(file)) return true;
  return segments.some((segment) => /^(docs?|tests?|__tests__|__snapshots__|fixtures|e2e|\.github)$/i.test(segment)) || path.startsWith(".");
}

/** True when a changed path plausibly alters a user-visible surface. */
export function isVisualPath(path: string): boolean {
  const normalized = path.trim().replace(/\\/g, "/");
  if (!normalized) return false;
  const segments = normalized.split("/").filter(Boolean);
  const file = segments[segments.length - 1] ?? "";
  if (excluded(normalized, segments.slice(0, -1), file)) return false;
  const extension = file.includes(".") ? file.slice(file.lastIndexOf(".") + 1).toLowerCase() : "";
  if (VISUAL_EXTENSIONS.has(extension)) return true;
  // The native app's crates draw the product. `shared` stays out: it is the
  // pure rules and payload layer, not a surface.
  if (normalized.startsWith("apps/native/") && !normalized.startsWith("apps/native/shared/")) return true;
  return segments.slice(0, -1).some((segment) => VISUAL_SEGMENTS.has(segment.toLowerCase()));
}

function plural(count: number, noun: string): string {
  return `${count} ${noun}${count === 1 ? "" : "s"}`;
}

/**
 * Decide and word a finished run's visual evidence.
 *
 * `changedPaths` is the run's diff against its base; `images` is how many
 * distinct screenshots the run published; `captureNote` is the agent's own
 * explanation when it could not capture one. A run with no changed paths
 * attaches nothing, so its images must already have been dropped by the caller.
 */
export function visualEvidenceFor(input: {
  changedPaths: readonly string[];
  images: number;
  captureNote?: string;
}): VisualEvidence {
  const paths = [...new Set(input.changedPaths.map((path) => path.trim()).filter(Boolean))];
  const images = Math.max(0, Math.floor(input.images));
  const captureNote = (input.captureNote ?? "").trim().slice(0, MAX_CAPTURE_NOTE);
  if (paths.length === 0) {
    return {
      status: "no_changes",
      visual: false,
      visualPaths: [],
      images: 0,
      captureNote: "",
      text: "No changes, so no screenshot is attached.",
    };
  }
  const visualPaths = paths.filter(isVisualPath).slice(0, MAX_VISUAL_PATHS);
  if (images > 0) {
    return {
      status: "attached",
      visual: true,
      visualPaths,
      images,
      captureNote: "",
      text: `Visual change: ${plural(images, "screenshot")} of the result attached.`,
    };
  }
  if (visualPaths.length === 0) {
    return {
      status: "not_visual",
      visual: false,
      visualPaths: [],
      images: 0,
      captureNote: "",
      text: "Not a visual change, so no screenshot was expected.",
    };
  }
  return {
    status: "missing",
    visual: true,
    visualPaths,
    images: 0,
    captureNote,
    text: `Visual evidence missing: this change affects a user-visible surface, but no screenshot was captured${
      captureNote ? ` (${captureNote.replace(/[.\s]+$/, "")})` : ""
    }.`,
  };
}

/** Read a recorded decision from an untrusted payload; null when absent or malformed. */
export function parseVisualEvidence(value: unknown): VisualEvidence | null {
  const parsed = VisualEvidence.safeParse(value);
  return parsed.success ? parsed.data : null;
}

/** Longest caption the image tool and the run capture keep. */
export const MAX_IMAGE_CAPTION = 300;

/**
 * The caption that makes a run screenshot inspectable: what surface it shows,
 * at which viewport, and how it was captured. The caption is the only place a
 * viewer sees that context, so the same wording is used by the agent tool and
 * the end-of-run capture.
 */
export function screenshotCaption(input: {
  surface?: string;
  viewport?: string;
  path?: string;
  caption?: string;
}): string {
  const parts = [input.caption, input.surface, input.viewport, input.path].map((part) => (part ?? "").trim()).filter(Boolean);
  return parts.join(" · ").slice(0, MAX_IMAGE_CAPTION);
}
