import { execFile } from "node:child_process";
import { appendFile, chmod, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import type { DesignArtifactFormat, DesignHandoffReference, DesignOutputMode } from "@autopilot/contracts";
import type { Db } from "../db";

const run = promisify(execFile);
const SCRATCH_PATTERN = ".autopilot/";
type Row = Record<string, any>;

interface ResolvedPinnedDesign {
  reviewId: string;
  versionId: string;
  version: number;
  title: string;
  mode: DesignOutputMode;
  format: DesignArtifactFormat;
  body: string;
}

function parseArtifact(value: unknown): Row | null {
  if (value == null) return null;
  if (typeof value === "string") {
    try {
      const parsed = JSON.parse(value);
      return parsed && typeof parsed === "object" && !Array.isArray(parsed) ? parsed : null;
    } catch {
      return null;
    }
  }
  return typeof value === "object" && !Array.isArray(value) ? (value as Row) : null;
}

function normalizeMode(value: unknown): DesignOutputMode {
  return value === "html-prototype" || value === "generated-image" ? value : "annotated-spec";
}

function safeSegment(value: string): string {
  return (
    value
      .replace(/[^A-Za-z0-9._-]+/g, "-")
      .replace(/^-+|-+$/g, "")
      .slice(0, 90) || "design"
  );
}

/**
 * A reference that looks attached but cannot be read must stop the run.
 *
 * Guessing would be worse than failing: the worker could implement the wrong
 * draft or invent a design. The message names the exact ticket reference and
 * the recovery action.
 */
function unreadableReference(
  versionId: string | null,
  reviewId: string | null,
  detail: string,
): Error {
  const reference = [
    versionId ? `version \`${versionId}\`` : null,
    reviewId ? `design review \`${reviewId}\`` : null,
  ]
    .filter(Boolean)
    .join(" from ");
  return new Error(
    `This ticket has a pinned design reference${reference ? ` (${reference})` : ""}, but ${detail} ` +
      "Re-attach the approved pinned spec from its design ticket, or clear Needs design, before starting a worker.",
  );
}

/**
 * Resolve the one approved, pinned spec attached to a feature ticket.
 *
 * A ticket without a design reference returns null. A ticket that claims one
 * must have a readable, approved version that is still the review's pin; a
 * later draft never qualifies.
 */
async function resolvePinnedDesign(
  db: Db,
  projectTaskId: string,
): Promise<ResolvedPinnedDesign | null> {
  const ticket = await db.one<Row>(
    `select id, design_spec_version_id, design_spec_review_id
       from project_tasks where id = $1`,
    [projectTaskId],
  );
  if (!ticket) return null;

  const declaredVersionId =
    ticket.design_spec_version_id == null ? null : String(ticket.design_spec_version_id);
  const declaredReviewId =
    ticket.design_spec_review_id == null ? null : String(ticket.design_spec_review_id);

  let review: Row | null = null;
  let versionId: string;

  if (!declaredVersionId && !declaredReviewId) {
    // Older/imported tickets may only carry the review pin, so mirror the
    // ticket view's fallback rather than missing an approved design.
    review = await db.one<Row>(
      `select * from design_reviews
        where design_for_task_id = $1 and pinned_spec_version_id is not null
        order by updated_at desc limit 1`,
      [projectTaskId],
    );
    if (!review) return null;
    versionId = String(review.pinned_spec_version_id);
  } else {
    if (declaredReviewId) {
      review = await db.one<Row>(`select * from design_reviews where id = $1`, [declaredReviewId]);
      if (!review) {
        throw unreadableReference(declaredVersionId, declaredReviewId, "that design review could not be found.");
      }
    }
    if (declaredVersionId) {
      versionId = declaredVersionId;
    } else {
      const pinned = review?.pinned_spec_version_id;
      if (pinned == null) {
        throw unreadableReference(
          null,
          declaredReviewId,
          "the design review has no approved pinned spec version attached.",
        );
      }
      versionId = String(pinned);
    }
  }

  const version = await db.one<Row>(`select * from design_versions where id = $1`, [versionId]);
  if (!version) {
    throw unreadableReference(versionId, declaredReviewId, "the pinned artifact could not be read.");
  }

  if (!review) {
    review = await db.one<Row>(`select * from design_reviews where id = $1`, [String(version.review_id)]);
  }
  if (!review) {
    throw unreadableReference(versionId, declaredReviewId, "its design review could not be found.");
  }
  if (String(version.review_id) !== String(review.id)) {
    throw unreadableReference(
      versionId,
      declaredReviewId ?? String(review.id),
      "the pinned version belongs to a different design review.",
    );
  }

  const pinned = review.pinned_spec_version_id == null ? null : String(review.pinned_spec_version_id);
  if (!pinned) {
    throw unreadableReference(
      versionId,
      String(review.id),
      "the design review has no approved pinned spec version attached.",
    );
  }
  if (pinned !== versionId) {
    throw unreadableReference(
      versionId,
      String(review.id),
      `the referenced version is not the review's pinned version (\`${pinned}\`).`,
    );
  }
  if (String(version.status) !== "approved") {
    throw unreadableReference(
      versionId,
      String(review.id),
      `version ${Number(version.version ?? 0)} has not been approved and pinned (status: ${String(version.status)}).`,
    );
  }
  if (String(version.stage) !== "spec") {
    throw unreadableReference(
      versionId,
      String(review.id),
      "the pinned version is not a spec artifact.",
    );
  }

  const artifact = parseArtifact(version.artifact);
  if (!artifact) {
    throw unreadableReference(versionId, String(review.id), "the pinned artifact is missing or is not valid JSON.");
  }
  const format =
    artifact.format === "html" ? "html" : artifact.format === "markdown" ? "markdown" : null;
  if (!format) {
    throw unreadableReference(
      versionId,
      String(review.id),
      "the pinned artifact format is not readable by a worker (expected markdown or html).",
    );
  }
  const body = typeof artifact.body === "string" ? artifact.body : "";
  if (!body.trim()) {
    throw unreadableReference(versionId, String(review.id), "the pinned artifact has no readable body.");
  }

  return {
    reviewId: String(review.id),
    versionId,
    version: Number(version.version ?? 1),
    title:
      typeof artifact.title === "string" && artifact.title.trim()
        ? artifact.title.trim()
        : String(review.title ?? "Design spec"),
    mode: normalizeMode(version.mode),
    format,
    body,
  };
}

/**
 * Keep the materialised design out of the platform-owned commit.
 *
 * `.autopilot/` is platform input, not work the agent produced. The finalizer
 * strips it from the index too, but a local exclude keeps it out of a harness
 * that commits on its own and keeps a no-op run from looking dirty.
 */
async function excludeScratchDir(worktree: string): Promise<void> {
  try {
    const { stdout } = await run("git", ["rev-parse", "--git-common-dir"], { cwd: worktree });
    const common = stdout.trim();
    if (!common) return;
    const commonDir = path.isAbsolute(common) ? common : path.resolve(worktree, common);
    const excludePath = path.join(commonDir, "info", "exclude");
    let existing = "";
    try {
      existing = await readFile(excludePath, "utf8");
    } catch {
      /* created below */
    }
    if (existing.split(/\r?\n/).some((line) => line.trim() === SCRATCH_PATTERN)) return;
    await mkdir(path.dirname(excludePath), { recursive: true });
    await appendFile(
      excludePath,
      `${existing && !existing.endsWith("\n") ? "\n" : ""}${SCRATCH_PATTERN}\n`,
      "utf8",
    );
  } catch {
    /* Non-git worktrees are fine, and the finalizer excludes the path anyway. */
  }
}

/**
 * Materialise the pinned artifact inside the run's existing worktree.
 *
 * The worktree is already the harness's writable/readable root, so this grants
 * access to exactly that one design file and nothing else. `.autopilot/` is
 * scratch: the platform excludes it from the commit, and the file is marked
 * read-only so the snapshot is not mistaken for editable source.
 */
async function materialise(
  worktree: string,
  design: ResolvedPinnedDesign,
): Promise<string> {
  const extension = design.format === "html" ? "html" : "md";
  const dir = path.join(path.resolve(worktree), ".autopilot", "design", safeSegment(design.reviewId));
  const file = path.join(dir, `${safeSegment(design.versionId)}-v${design.version}.${extension}`);
  await mkdir(dir, { recursive: true });
  await excludeScratchDir(worktree);
  // A rerun may find the previous snapshot still there (untracked scratch is
  // not cleaned by the git reset), and a read-only file cannot be overwritten.
  await rm(file, { force: true });
  await writeFile(file, design.body, { encoding: "utf8", mode: 0o444 });
  await chmod(file, 0o444).catch(() => undefined);
  return file;
}

/**
 * Build the design reference for one worker kick-off, or null when none exists.
 *
 * Throws instead of returning a partial reference when the ticket points at a
 * missing, draft or unreadable artifact, so the lease is never granted and the
 * worker never has to guess.
 */
export async function prepareDesignHandoff(
  db: Db,
  projectTaskId: string | null | undefined,
  worktree: string | null | undefined,
  options: { includeBody?: boolean } = {},
): Promise<DesignHandoffReference | null> {
  if (!projectTaskId) return null;
  const design = await resolvePinnedDesign(db, projectTaskId);
  if (!design) return null;
  if (!worktree?.trim()) {
    throw new Error(
      `This ticket has a pinned design (review \`${design.reviewId}\`, version \`${design.versionId}\`), ` +
        "but this run has no worktree to materialise the artifact in. Start the ticket with a repository so the worker can read the design.",
    );
  }
  const file = await materialise(worktree, design);
  return {
    reviewId: design.reviewId,
    versionId: design.versionId,
    version: design.version,
    title: design.title,
    mode: design.mode,
    format: design.format,
    path: file,
    ...(options.includeBody ? { relativePath: path.relative(path.resolve(worktree), file), body: design.body } : {}),
  };
}

/**
 * Add the pinned-design reference to the task half of a lease.
 *
 * A ticket without a design keeps the exact task object it had before, so
 * today's kick-off is unchanged.
 */
export async function buildWorkerKickoffTask<T extends { objective: string }>(
  db: Db,
  projectTaskId: string | null | undefined,
  worktree: string | null | undefined,
  task: T,
  options: { includeBody?: boolean } = {},
): Promise<T & { design?: DesignHandoffReference }> {
  const design = await prepareDesignHandoff(db, projectTaskId, worktree, options);
  return design ? { ...task, design } : task;
}
