import { execFile } from "node:child_process";
import { appendFile, chmod, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import type { DesignArtifactFormat, DesignHandoffReference, DesignOutputMode, NodeContainer, ProjectWorkflow } from "@autopilot/contracts";
import { nodeContainer, projectWorkflow, routeWorkflowEvent } from "@autopilot/contracts";
import type { Db } from "../db";
import { workflowContainers } from "./workflow-dispatch";
import { designSkipFromRow, findDesignTicketForFeature } from "./project-task-start";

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
  /** The HTML of the option the reviewer chose, when the pinned spec itself is written text. */
  mock: string | null;
}

/** The line a ticket's text carries so its pinned spec survives a round trip through a tracker. */
export function pinnedSpecMarker(reviewId: string, versionId: string): string {
  return `<!-- design-spec:${reviewId}:${versionId} -->`;
}

function readPinnedSpecMarker(text: unknown): { reviewId: string; versionId: string } | null {
  const found = /<!-- design-spec:([A-Za-z0-9_-]+):([A-Za-z0-9_-]+) -->/.exec(String(text ?? ""));
  return found ? { reviewId: found[1]!, versionId: found[2]! } : null;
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

/** The run state a design-gated ticket ends in when its design cannot be handed over. */
export const DESIGN_MISSING = "design_missing";

/** No design exists, one exists but nothing is pinned, or the pinned artifact cannot be read. */
export type DesignMissingKind = "missing" | "unpinned" | "unreadable";

/**
 * Thrown at kick-off instead of starting a design-gated run without its design.
 *
 * The lease is never granted, so the worker never builds from the ticket text
 * alone; the run is recorded with `DESIGN_MISSING` and this message.
 */
export class DesignMissingError extends Error {
  readonly code = DESIGN_MISSING;
  constructor(
    readonly kind: DesignMissingKind,
    detail: string,
  ) {
    super(`Missing design: ${detail}`);
    this.name = "DesignMissingError";
  }
}

const RECOVERY =
  "Re-attach the approved pinned spec from its design ticket, or clear Needs design, before starting a worker.";

/**
 * Why a ticket with no resolvable pin still may not start, or null when it is
 * not design-gated.
 *
 * Gated: a live design ticket is linked, or Needs design is set with no design
 * ticket at all. A cancelled design ticket or a recorded skip is the explicit
 * way to lift the gate, as on the board.
 */
async function unpinnedGate(db: Db, ticket: Row): Promise<DesignMissingError | null> {
  if (String(ticket.kind ?? "feature") === "design") return null;
  if (designSkipFromRow(ticket)) return null;
  const design = await findDesignTicketForFeature(db, String(ticket.id));
  if (design && String(design.status) === "cancelled") return null;
  if (design) {
    return new DesignMissingError(
      "unpinned",
      `this ticket is gated on design "${String(design.title)}" (\`${String(design.id)}\`), which has no approved, pinned spec. ` +
        "Approve the design and pin its spec, or skip the design pass, before starting a worker.",
    );
  }
  if (ticket.needs_design !== true) return null;
  return new DesignMissingError(
    "missing",
    "this ticket is marked Needs design, but no design exists for it. " +
      "Create and pin its design, or clear Needs design, before starting a worker.",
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
  kind: DesignMissingKind = "unreadable",
): DesignMissingError {
  const reference = [
    versionId ? `version \`${versionId}\`` : null,
    reviewId ? `design review \`${reviewId}\`` : null,
  ]
    .filter(Boolean)
    .join(" from ");
  return new DesignMissingError(
    kind,
    `this ticket has a pinned design reference${reference ? ` (${reference})` : ""}, but ${detail} ${RECOVERY}`,
  );
}

/**
 * The visual the reviewer chose at G2, for a spec that is not itself that visual.
 *
 * A written spec describes the chosen option but cannot carry its layout, so
 * the option's HTML travels with it. Versions are append-only, so the
 * directions version the spec was compiled from still holds exactly what was
 * chosen.
 */
async function chosenMock(db: Db, reviewId: string, spec: Row): Promise<string | null> {
  if (spec.format === "html") return null;
  const meta = parseArtifact(spec.meta) ?? {};
  const optionId = meta.optionId ?? meta.directionId;
  if (typeof optionId !== "string" || !optionId) return null;
  const versions = await db.rows<Row>(
    `select version, artifact from design_versions where review_id = $1 and stage = 'directions' order by version desc`,
    [reviewId],
  );
  const options = (row: Row): Row[] => {
    const found = parseArtifact(row.artifact)?.options;
    return Array.isArray(found) ? found : [];
  };
  const source = versions.find((row) => Number(row.version) === Number(meta.iteration));
  for (const row of source ? [source, ...versions] : versions) {
    const html = options(row).find((option) => option?.id === optionId)?.html;
    if (typeof html === "string" && html.trim()) return html;
  }
  return null;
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
  const ticket = await db.one<Row>(`select * from project_tasks where id = $1`, [projectTaskId]);
  if (!ticket) return null;

  // A ticket synced back from a tracker keeps the marker in its text but not
  // the columns. The marker is only trusted for a review of the same project.
  const marked =
    ticket.design_spec_version_id == null && ticket.design_spec_review_id == null
      ? readPinnedSpecMarker(ticket.objective)
      : null;
  const markedReview = marked
    ? await db.one<Row>(`select id from design_reviews where id = $1 and project_id = $2`, [
        marked.reviewId,
        ticket.project_id,
      ])
    : null;

  const declaredVersionId = markedReview
    ? marked!.versionId
    : ticket.design_spec_version_id == null
      ? null
      : String(ticket.design_spec_version_id);
  const declaredReviewId = markedReview
    ? marked!.reviewId
    : ticket.design_spec_review_id == null
      ? null
      : String(ticket.design_spec_review_id);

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
    if (!review) {
      const gate = await unpinnedGate(db, ticket);
      if (gate) throw gate;
      return null;
    }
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
          "unpinned",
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
      "unpinned",
    );
  }
  if (pinned !== versionId) {
    throw unreadableReference(
      versionId,
      String(review.id),
      `the referenced version is not the review's pinned version (\`${pinned}\`).`,
      "unpinned",
    );
  }
  if (String(version.status) !== "approved") {
    throw unreadableReference(
      versionId,
      String(review.id),
      `version ${Number(version.version ?? 0)} has not been approved and pinned (status: ${String(version.status)}).`,
      "unpinned",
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
    mock: await chosenMock(db, String(review.id), artifact),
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
async function materialise(worktree: string, design: ResolvedPinnedDesign, files: DesignFiles): Promise<void> {
  await mkdir(path.dirname(files.file), { recursive: true });
  await excludeScratchDir(worktree);
  await writeSnapshot(files.file, design.body);
  if (files.mock && design.mock) await writeSnapshot(files.mock, design.mock);
}

interface DesignFiles {
  file: string;
  mock: string | null;
}

/** Where the pinned design's files go under `root`; relative paths when `root` is empty. */
function designFiles(root: string, design: ResolvedPinnedDesign): DesignFiles {
  const extension = design.format === "html" ? "html" : "md";
  const dir = path.join(root, ".autopilot", "design", safeSegment(design.reviewId));
  const name = `${safeSegment(design.versionId)}-v${design.version}`;
  return {
    file: path.join(dir, `${name}.${extension}`),
    mock: design.mock ? path.join(dir, `${name}-mock.html`) : null,
  };
}

async function writeSnapshot(file: string, contents: string): Promise<void> {
  // A rerun may find the previous snapshot still there (untracked scratch is
  // not cleaned by the git reset), and a read-only file cannot be overwritten.
  await rm(file, { force: true });
  await writeFile(file, contents, { encoding: "utf8", mode: 0o444 });
  await chmod(file, 0o444).catch(() => undefined);
}

/**
 * Whether an approved design reaches an engineering node in `workflow`.
 *
 * It does when a link from `sourceNodeId`, or the entry when nothing is linked,
 * delivers `design.approved` to a node whose capability is engineering. It also
 * does when that delivery goes to a discovery node first and a link carries that
 * node's `ticket.ready` on to engineering. Discovery judges the work with the
 * design before it is built, and engineering still receives the pinned spec.
 * The check names capabilities, not plugins, so any container can provide them.
 */
export function approvedDesignReachesEngineering(
  workflow: ProjectWorkflow,
  sourceNodeId: string | null | undefined,
  containers: readonly NodeContainer[],
): boolean {
  return routeWorkflowEvent(workflow, { type: "design.approved", sourceNodeId }, containers).some(
    (delivery) =>
      delivery.capability === "engineering" ||
      (delivery.capability === "discovery" &&
        routeWorkflowEvent(workflow, { type: "ticket.ready", sourceNodeId: delivery.to.id }, containers).some(
          (next) => next.capability === "engineering",
        )),
  );
}

/**
 * Whether some node that sends approved designs (Design, or Canvas) reaches
 * engineering in `workflow`. A workflow with no such node is checked from the
 * entry, where an unlinked event goes.
 */
export function workflowHandsApprovedDesignsToEngineering(
  workflow: ProjectWorkflow,
  containers: readonly NodeContainer[],
): boolean {
  const sources = workflow.nodes.filter((node) => nodeContainer(node, containers)?.emits.includes("design.approved"));
  const from = sources.length > 0 ? sources.map((node) => node.id) : [undefined];
  return from.some((source) => approvedDesignReachesEngineering(workflow, source, containers));
}

/** Refuses the kick-off when the project's workflow does not carry the approved design to engineering. */
async function assertApprovedDesignReachesEngineering(db: Db, projectTaskId: string): Promise<void> {
  const task = await db.one<Row>(`select project_id from project_tasks where id = $1`, [projectTaskId]);
  if (!task) return;
  const project = await db.one<Row>(`select configuration from projects where id = $1`, [String(task.project_id)]);
  const view = projectWorkflow(project?.configuration);
  if (workflowHandsApprovedDesignsToEngineering(view.workflow, await workflowContainers(db))) return;
  throw new Error(
    "This project's workflow does not deliver approved designs to an engineering node, directly or through discovery, so this run does not receive the pinned spec.",
  );
}

/**
 * Build the design reference for one worker kick-off, or null when none exists.
 *
 * Throws instead of returning a partial reference when the ticket points at a
 * missing, draft or unreadable artifact, so the lease is never granted and the
 * worker never has to guess.
 *
 * Without a worktree on the control plane (a forge workspace) nothing is
 * written here: with `includeBody` the design travels inline under relative
 * paths, and the worker writes it into its own checkout.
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
  await assertApprovedDesignReachesEngineering(db, projectTaskId);
  const root = worktree?.trim() ? path.resolve(worktree) : "";
  if (!root && !options.includeBody) {
    throw new Error(
      `This ticket has a pinned design (review \`${design.reviewId}\`, version \`${design.versionId}\`), ` +
        "but this run has no worktree to materialise the artifact in. Start the ticket with a repository so the worker can read the design.",
    );
  }
  const { file, mock } = designFiles(root, design);
  if (root) await materialise(root, design, { file, mock });
  return {
    reviewId: design.reviewId,
    versionId: design.versionId,
    version: design.version,
    title: design.title,
    mode: design.mode,
    format: design.format,
    path: file,
    ...(options.includeBody ? { relativePath: path.relative(root, file), body: design.body } : {}),
    ...(mock && design.mock
      ? {
          mock: {
            path: mock,
            ...(options.includeBody ? { relativePath: path.relative(root, mock), body: design.mock } : {}),
          },
        }
      : {}),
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

/** The identity of the design a run was supplied. */
export interface SuppliedDesign {
  reviewId: string;
  versionId: string;
  version: number;
  title: string;
}

const DESIGN_REFERENCE_LINE = /^design: built from pinned design\s/i;

/** The line a delivered change carries so the design it was built from can be checked against the run's record. */
export function designReferenceLine(design: SuppliedDesign): string {
  return `Design: built from pinned design \`${design.versionId}\` (version ${design.version} of review \`${design.reviewId}\`, "${design.title}")`;
}

/**
 * Stamp the design the run was supplied into its change request.
 *
 * The platform writes the line, from the run's own record, so the claim does
 * not depend on the agent remembering to make it. A stale line is replaced.
 */
export function withDesignReference<T extends { body: string }>(change: T, design: SuppliedDesign | null): T {
  if (!design) return change;
  const body = change.body
    .split(/\r?\n/)
    .filter((line) => !DESIGN_REFERENCE_LINE.test(line.trim()))
    .join("\n")
    .trimEnd();
  return { ...change, body: [body, designReferenceLine(design)].filter(Boolean).join("\n\n") };
}
