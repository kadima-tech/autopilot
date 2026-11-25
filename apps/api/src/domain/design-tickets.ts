import {
  builtinNodeContainers,
  DEFAULT_DESIGN_PACK_ID,
  DESIGN_DEFAULT_COUNT,
  DESIGN_MODE_DEFINITIONS,
  normalizeDesignCount,
  designSkillPack,
  type DesignContext,
  type DesignIntent,
  type DesignOutputMode,
  type ProjectTaskStatus,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { pinnedSpecMarker } from "./design-handoff";
import { findDesignTicketForFeature, projectTaskDesignBlock } from "./project-task-start";
import { newId } from "./ids";
import { deliverWorkflowEvent } from "./workflow-dispatch";
import { registerWorkflowHandler } from "./workflow-hooks";

type Row = Record<string, any>;

/** Column resets that drop a recorded design skip. */
const CLEAR_DESIGN_SKIP_SQL =
  "design_skipped_at = null, design_skipped_by = null, design_skip_reason = null";

const EMPTY_CONTEXT: DesignContext = {
  route: "",
  components: [],
  screens: [],
  patterns: [],
  evidence: "",
};

function parseJson(value: unknown): any {
  if (value == null) return {};
  if (typeof value === "string") {
    try {
      return JSON.parse(value);
    } catch {
      return {};
    }
  }
  return value;
}

export function normalizeDesignIntent(value: unknown, fallback: DesignIntent = "new_feature"): DesignIntent {
  return value === "iteration" ? "iteration" : fallback;
}

export function normalizeDesignMode(value: unknown): DesignOutputMode {
  const found = DESIGN_MODE_DEFINITIONS.find((mode) => mode.id === value);
  return found?.id ?? "annotated-spec";
}

export function normalizeDesignContext(value: unknown): DesignContext {
  const raw = parseJson(value) as Record<string, unknown>;
  const list = (input: unknown) =>
    Array.isArray(input) ? input.map((entry) => String(entry).trim()).filter(Boolean) : [];
  return {
    route: typeof raw.route === "string" ? raw.route.trim() : "",
    components: list(raw.components),
    screens: list(raw.screens),
    patterns: list(raw.patterns),
    evidence: typeof raw.evidence === "string" ? raw.evidence.trim() : "",
  };
}

function bullets(values: string[], fallback: string): string {
  return values.length > 0 ? values.map((value) => `- ${value}`).join("\n") : fallback;
}

/**
 * Build the design ticket brief before any stage has run.
 *
 * A new feature starts from the idea and the patterns already in the product.
 * An iteration starts from the built surface: its route, components, screens
 * and evidence. The fixed brief artifact expands this later, so the brief stays
 * editable at G1 without the loop losing where it came from.
 */
export function buildDesignBrief(
  feature: { title: string; objective: string },
  intent: DesignIntent,
  context: DesignContext,
): string {
  const idea = feature.objective.trim() || feature.title;
  if (intent === "iteration") {
    return [
      `# Design brief — ${feature.title}`,
      "",
      "## Intent",
      "",
      "Iteration of the built surface. State what changes and what stays.",
      "",
      "## Current route / screen",
      "",
      context.route ? `- ${context.route}` : "- Route not supplied yet.",
      "",
      "## Components in scope",
      "",
      bullets(context.components, "- Components not supplied yet."),
      "",
      "## Screens and states today",
      "",
      bullets(context.screens, "- Screens not supplied yet."),
      "",
      "## Evidence from the built UI",
      "",
      context.evidence || "No evidence supplied yet. Add analytics, screenshots or review notes before G1.",
      "",
      "## What should change",
      "",
      idea,
      "",
      "## Existing patterns to keep",
      "",
      bullets(context.patterns, "- Identify and reuse the existing product patterns."),
      "",
      "## What must stay",
      "",
      "- Existing routes and deep links keep working.",
      "- Current permissions and keyboard behaviour are not regressed.",
    ].join("\n");
  }
  return [
    `# Design brief — ${feature.title}`,
    "",
    "## Intent",
    "",
    "New feature.",
    "",
    "## The idea",
    "",
    idea,
    "",
    "## Existing patterns to reuse",
    "",
    bullets(context.patterns, "- Identify and reuse the existing product patterns."),
    "",
    "## Success criteria",
    "",
    "- A first-time user can describe what the surface is for without a walkthrough.",
    "- The primary user goal has a clear path and a testable outcome.",
    "",
    "## States and edge cases to design",
    "",
    "- Empty, loading, error, long content and keyboard-only use.",
    "",
    "## Open questions",
    "",
    "- Which existing pattern should this feature reuse rather than invent?",
  ].join("\n");
}

async function nextOrder(db: Db, status: string): Promise<number> {
  const row = await db.one<Row>(
    `select coalesce(max(sort_order), -1) + 1 as next from project_tasks where status = $1`,
    [status],
  );
  return Number(row?.next ?? 0);
}

async function reviewForDesignTicket(db: Db, designTaskId: string): Promise<Row | null> {
  return db.one<Row>(
    `select * from design_reviews where project_task_id = $1 order by updated_at desc limit 1`,
    [designTaskId],
  );
}

/**
 * Has any design work started for this ticket?
 *
 * Used by the Needs design opt-out: a ticket with no versions and no gate
 * decisions can be removed without stranding anything; once a stage or a gate
 * exists it must be cancelled deliberately instead.
 */
export async function designWorkStarted(db: Db, designTaskId: string): Promise<boolean> {
  const review = await reviewForDesignTicket(db, designTaskId);
  if (!review) return false;
  if (String(review.status) !== "in_progress" || String(review.stage) !== "brief") return true;
  const versions = await db.one<Row>(
    `select count(*)::int as n from design_versions where review_id = $1`,
    [String(review.id)],
  );
  const gates = await db.one<Row>(
    `select count(*)::int as n from design_gate_decisions where review_id = $1`,
    [String(review.id)],
  );
  const executions = await db.one<Row>(`select count(*)::int as n from chat_turns where review_id = $1`, [String(review.id)]);
  return Number(versions?.n ?? 0) > 0 || Number(gates?.n ?? 0) > 0 || Number(executions?.n ?? 0) > 0;
}

export interface EnsureDesignTicketInput {
  featureTaskId: string;
  title?: string;
  brief?: string;
  intent?: DesignIntent;
  mode?: DesignOutputMode;
  packId?: string | null;
  /** Breadth of the first directions iteration; four when omitted. */
  count?: number;
  /** The breadth to use when neither `count` nor an existing review sets one: the design node's option. */
  defaultCount?: number;
  context?: Partial<DesignContext> | null;
}

export interface EnsureDesignTicketResult {
  ok: boolean;
  error?: string;
  designTaskId?: string;
  reviewId?: string;
  created?: boolean;
}

export interface EnsureDesignTicketOptions {
  /**
   * The caller already owns a transaction and passes its handle as `db`.
   * Do not open a nested transaction; retries and partial failures must roll
   * back with the caller's own approval write.
   */
  inTransaction?: boolean;
}

/**
 * Ensure exactly one design ticket (and its one review) exists for a feature.
 *
 * The ticket can be created before a harness is available: capability gating
 * happens before each stage version, not before the planning ticket. That keeps
 * "Needs design" a planning gesture while still refusing to fake output.
 */
export async function ensureDesignTicket(
  db: Db,
  input: EnsureDesignTicketInput,
  options: EnsureDesignTicketOptions = {},
): Promise<EnsureDesignTicketResult> {
  const runTransaction = <T>(fn: (tx: Db) => Promise<T>): Promise<T> =>
    options.inTransaction ? fn(db) : db.tx(fn);
  const feature = await db.one<Row>(`select * from project_tasks where id = $1`, [input.featureTaskId]);
  if (!feature) return { ok: false, error: "Unknown feature ticket" };
  if (String(feature.kind ?? "feature") === "design") {
    return { ok: false, error: "Needs design belongs on a feature ticket, not on a design ticket." };
  }

  const existing = await findDesignTicketForFeature(db, input.featureTaskId);
  const existingReview = existing ? await reviewForDesignTicket(db, String(existing.id)) : null;
  const intent = normalizeDesignIntent(
    input.intent ?? existing?.design_intent ?? existingReview?.intent,
  );
  const mode = normalizeDesignMode(input.mode ?? existing?.design_mode ?? existingReview?.mode);
  const packId =
    input.packId === undefined
      ? existing ? existing.design_pack_id ?? existingReview?.pack_id ?? null : DEFAULT_DESIGN_PACK_ID
      : input.packId || null;
  const context = input.context
    ? normalizeDesignContext(input.context)
    : normalizeDesignContext(existingReview?.context);
  const count = normalizeDesignCount(
    input.count ?? existingReview?.design_count,
    input.defaultCount ?? DESIGN_DEFAULT_COUNT,
  );
  const brief =
    input.brief?.trim() ||
    (input.context != null || !existingReview
      ? buildDesignBrief(
          { title: String(feature.title), objective: String(feature.objective ?? "") },
          intent,
          context,
        )
      : existingReview.brief);

  if (packId) {
    const pack = designSkillPack(String(packId));
    if (!pack) return { ok: false, error: `The design skill pack "${packId}" is not registered.` };
    if (!pack.modes.includes(mode)) {
      return {
        ok: false,
        error: `"${pack.name}" cannot produce ${mode}. It supports ${pack.modes.join(", ")}.`,
      };
    }
  }

  if (existing) {
    const designTaskId = String(existing.id);
    const started = await designWorkStarted(db, designTaskId);
    await db.rows(`update project_tasks set needs_design = true, updated_at = now() where id = $1`, [
      input.featureTaskId,
    ]);
    if (!started) {
      const title = String(input.title ?? existing.title ?? `Design: ${feature.title}`).slice(0, 300);
      await runTransaction(async (tx) => {
        await tx.rows(
          `update project_tasks
              set title = $2, objective = $3, design_intent = $4, design_mode = $5,
                  design_pack_id = $6, updated_at = now()
            where id = $1`,
          [designTaskId, title, brief, intent, mode, packId],
        );
        if (existingReview) {
          await tx.rows(
            `update design_reviews
                set design_for_task_id = $2, intent = $3, context = $4::jsonb, mode = $5, pack_id = $6,
                    brief = $7, design_count = $8, updated_at = now()
              where id = $1`,
            [
              String(existingReview.id),
              input.featureTaskId,
              intent,
              JSON.stringify(context),
              mode,
              packId,
              brief,
              count,
            ],
          );
        } else {
          await tx.rows(
            `insert into design_reviews
               (id, project_id, project_task_id, design_for_task_id, intent, context, title, brief, mode, pack_id, design_count, status, stage)
             values ($1,$2,$3,$4,$5,$6::jsonb,$7,$8,$9,$10,$11,'in_progress','brief')`,
            [
              newId("dreview"),
              String(feature.project_id),
              designTaskId,
              input.featureTaskId,
              intent,
              JSON.stringify(context),
              title,
              brief,
              mode,
              packId,
              count,
            ],
          );
        }
      });
    }
    const review = await reviewForDesignTicket(db, designTaskId);
    return { ok: true, designTaskId, reviewId: review ? String(review.id) : undefined, created: false };
  }

  const designTaskId = newId("ptask");
  const reviewId = newId("dreview");
  const title = String(input.title ?? `Design: ${feature.title}`).slice(0, 300);
  const sortOrder = await nextOrder(db, "backlog");
  await runTransaction(async (tx) => {
    await tx.rows(
      `insert into project_tasks
         (id, project_id, title, objective, status, sort_order, kind, needs_design,
          design_for_task_id, design_intent, design_mode, design_pack_id)
       values ($1,$2,$3,$4,'backlog',$5,'design',false,$6,$7,$8,$9)`,
      [
        designTaskId,
        String(feature.project_id),
        title,
        brief,
        sortOrder,
        input.featureTaskId,
        intent,
        mode,
        packId,
      ],
    );
    await tx.rows(
      `insert into design_reviews
         (id, project_id, project_task_id, design_for_task_id, intent, context, title, brief, mode, pack_id, design_count, status, stage)
       values ($1,$2,$3,$4,$5,$6::jsonb,$7,$8,$9,$10,$11,'in_progress','brief')`,
      [
        reviewId,
        String(feature.project_id),
        designTaskId,
        input.featureTaskId,
        intent,
        JSON.stringify(context),
        title,
        brief,
        mode,
        packId,
        count,
      ],
    );
    await tx.rows(`update project_tasks set needs_design = true, updated_at = now() where id = $1`, [
      input.featureTaskId,
    ]);
  });
  return { ok: true, designTaskId, reviewId, created: true };
}

export interface ClearDesignTicketResult {
  ok: boolean;
  error?: string;
  removed?: boolean;
}

/**
 * Clear the Needs design flag.
 *
 * With no stage work there is nothing to keep: the design ticket and its review
 * are removed in the same transaction, leaving no orphan row. Once work has
 * started the flag stays on and the design ticket must be cancelled explicitly.
 */
export async function clearDesignTicket(db: Db, featureTaskId: string): Promise<ClearDesignTicketResult> {
  const feature = await db.one<Row>(`select * from project_tasks where id = $1`, [featureTaskId]);
  if (!feature) return { ok: false, error: "Unknown feature ticket" };
  const design = await findDesignTicketForFeature(db, featureTaskId);
  if (!design) {
    await db.rows(`update project_tasks set needs_design = false, ${CLEAR_DESIGN_SKIP_SQL}, updated_at = now() where id = $1`, [
      featureTaskId,
    ]);
    return { ok: true, removed: false };
  }
  if (await designWorkStarted(db, String(design.id))) {
    return {
      ok: false,
      error:
        "Design work has already started for this feature. Cancel the design ticket instead of clearing Needs design.",
    };
  }
  await db.tx(async (tx) => {
    await tx.rows(`delete from design_reviews where project_task_id = $1 or design_for_task_id = $2`, [
      String(design.id),
      featureTaskId,
    ]);
    await tx.rows(`delete from project_tasks where id = $1`, [String(design.id)]);
    await tx.rows(`update project_tasks set needs_design = false, ${CLEAR_DESIGN_SKIP_SQL}, updated_at = now() where id = $1`, [
      featureTaskId,
    ]);
  });
  return { ok: true, removed: true };
}

/** Move a design ticket through the same board statuses as any other ticket. */
export async function setDesignTicketStatus(
  db: Db,
  taskId: string,
  status: ProjectTaskStatus,
): Promise<void> {
  const task = await db.one<Row>(`select id, kind, status from project_tasks where id = $1`, [taskId]);
  if (!task || String(task.kind) !== "design" || String(task.status) === status) return;
  const sortOrder = await nextOrder(db, status);
  await db.rows(
    `update project_tasks set status = $2, sort_order = $3, updated_at = now() where id = $1`,
    [taskId, status, sortOrder],
  );
}

function pinnedSpecNote(review: Row, spec: { id: string; version: number; title: string; mode: string }): string {
  const marker = pinnedSpecMarker(String(review.id), spec.id);
  return [
    "## Pinned design spec",
    "",
    marker,
    `The approved **${spec.title}** (version ${spec.version}, ${spec.mode}) is attached to this ticket from design review \`${String(review.id)}\`.`,
    "",
    "Open the design ticket to read the pinned artifact. A later draft cannot replace this version.",
  ].join("\n");
}

/**
 * Attach the G3-pinned spec to the linked implementation ticket.
 *
 * If the review predates the link, one implementation ticket is created and
 * reused from then on. An existing implementation ticket is never duplicated.
 */
export async function attachPinnedSpecToImplementation(
  db: Db,
  review: Row,
  spec: { id: string; version: number; title: string; mode: string; artifact: unknown },
): Promise<{ taskId: string; created: boolean }> {
  let targetId = review.design_for_task_id == null ? null : String(review.design_for_task_id);
  let target = targetId
    ? await db.one<Row>(`select * from project_tasks where id = $1`, [targetId])
    : null;
  if (!target && review.project_task_id != null) {
    const candidate = await db.one<Row>(`select * from project_tasks where id = $1`, [
      String(review.project_task_id),
    ]);
    if (candidate && String(candidate.kind ?? "feature") !== "design") {
      target = candidate;
      targetId = String(candidate.id);
    }
  }

  let created = false;
  if (!target) {
    const implementationId = newId("ptask");
    const sortOrder = await nextOrder(db, "backlog");
    await db.rows(
      `insert into project_tasks
         (id, project_id, title, objective, status, sort_order, kind, needs_design)
       values ($1,$2,$3,$4,'backlog',$5,'feature',true)`,
      [
        implementationId,
        String(review.project_id),
        `Implement design: ${String(review.title)}`.slice(0, 300),
        `Implementation of the pinned design spec from design review \`${String(review.id)}\`.`,
        sortOrder,
      ],
    );
    target = await db.one<Row>(`select * from project_tasks where id = $1`, [implementationId]);
    targetId = implementationId;
    created = true;
  }

  const note = pinnedSpecNote(review, spec);
  const marker = `<!-- design-spec:${String(review.id)}:${spec.id} -->`;
  const currentObjective = String(target?.objective ?? "");
  const objective = currentObjective.includes(marker)
    ? currentObjective
    : currentObjective.trim()
      ? `${currentObjective.trim()}\n\n${note}`
      : note;

  await db.rows(
    `update project_tasks
        set needs_design = true, design_spec_version_id = $2, design_spec_review_id = $3,
            objective = $4, updated_at = now()
      where id = $1`,
    [targetId, spec.id, String(review.id), objective],
  );
  return { taskId: String(targetId), created };
}

/**
 * Backfill v1 project-level reviews into the feature-scoped model.
 *
 * A legacy review attached to a feature becomes that feature's design ticket; a
 * review with no ticket gets one implementation ticket and one design ticket.
 * The old read routes keep working because they now resolve through the design
 * ticket. This is idempotent: migrated rows no longer match the predicate.
 */
export async function migrateLegacyDesignReviews(db: Db): Promise<number> {
  const rows = await db.rows<Row>(
    `select r.*, t.kind as linked_kind
       from design_reviews r
       left join project_tasks t on t.id = r.project_task_id
      where r.project_task_id is null or t.kind is null or t.kind <> 'design'
      order by r.created_at asc`,
  );
  let migrated = 0;
  for (const review of rows) {
    await migrateLegacyReview(db, review);
    migrated += 1;
  }
  return migrated;
}

async function migrateLegacyReview(db: Db, review: Row): Promise<void> {
  let feature: Row | null = null;
  if (review.project_task_id != null) {
    const candidate = await db.one<Row>(`select * from project_tasks where id = $1`, [
      String(review.project_task_id),
    ]);
    if (candidate && String(candidate.kind ?? "feature") !== "design") feature = candidate;
  }
  if (!feature && review.handoff_project_task_id != null) {
    const candidate = await db.one<Row>(`select * from project_tasks where id = $1`, [
      String(review.handoff_project_task_id),
    ]);
    if (candidate && String(candidate.kind ?? "feature") !== "design") feature = candidate;
  }

  if (!feature) {
    const featureId = newId("ptask");
    const sortOrder = await nextOrder(db, "backlog");
    await db.rows(
      `insert into project_tasks
         (id, project_id, title, objective, status, sort_order, kind, needs_design)
       values ($1,$2,$3,$4,'backlog',$5,'feature',true)`,
      [
        featureId,
        String(review.project_id),
        `Implement design: ${String(review.title)}`.slice(0, 300),
        String(review.brief ?? ""),
        sortOrder,
      ],
    );
    feature = await db.one<Row>(`select * from project_tasks where id = $1`, [featureId]);
  }

  const featureId = String(feature!.id);
  let design = await findDesignTicketForFeature(db, featureId);
  if (!design) {
    const designId = newId("ptask");
    const handedOff = String(review.status) === "handed_off";
    const status: ProjectTaskStatus = handedOff
      ? "done"
      : String(review.status) === "approved"
        ? "in_review"
        : "in_progress";
    const sortOrder = await nextOrder(db, status);
    await db.rows(
      `insert into project_tasks
         (id, project_id, title, objective, status, sort_order, kind, needs_design,
          design_for_task_id, design_intent, design_mode, design_pack_id,
          design_spec_version_id, design_spec_review_id)
       values ($1,$2,$3,$4,$5,$6,'design',false,$7,$8,$9,$10,$11,$12)`,
      [
        designId,
        String(feature!.project_id),
        `Design: ${String(review.title)}`.slice(0, 300),
        String(review.brief ?? ""),
        status,
        sortOrder,
        featureId,
        normalizeDesignIntent(review.intent),
        normalizeDesignMode(review.mode),
        review.pack_id ?? null,
        review.pinned_spec_version_id ?? null,
        review.pinned_spec_version_id ? String(review.id) : null,
      ],
    );
    design = await db.one<Row>(`select * from project_tasks where id = $1`, [designId]);
  }

  const implementationId = review.pinned_spec_version_id
    ? featureId
    : review.handoff_project_task_id == null
      ? featureId
      : String(review.handoff_project_task_id);
  await db.rows(
    `update design_reviews
        set project_task_id = $2, design_for_task_id = $3, handoff_project_task_id = $4,
            updated_at = now()
      where id = $1`,
    [String(review.id), String(design!.id), featureId, implementationId],
  );
  await db.rows(
    `update project_tasks
        set needs_design = true, design_spec_version_id = coalesce($2, design_spec_version_id),
            design_spec_review_id = coalesce($3, design_spec_review_id), updated_at = now()
      where id = $1`,
    [featureId, review.pinned_spec_version_id ?? null, review.pinned_spec_version_id ? String(review.id) : null],
  );
}

/**
 * Cheap lazy guard for tests and deep links that read before the boot pass.
 * Production calls the same function once from server startup.
 */
export async function ensureLegacyDesignReviewsMigrated(db: Db): Promise<void> {
  const row = await db.one<Row>(
    `select count(*)::int as n
       from design_reviews r
       left join project_tasks t on t.id = r.project_task_id
      where r.project_task_id is null or t.kind is null or t.kind <> 'design'`,
  );
  if (Number(row?.n ?? 0) > 0) await migrateLegacyDesignReviews(db);
}

export type DesignSkipResult = { ok: true } | { ok: false; error: string };

/**
 * Skip one ticket's design gate on a human's say-so.
 *
 * Only a feature that is actually blocked can be skipped, so an approved or
 * pinned design is never overwritten by a skip. The design ticket and review
 * stay as they are; the skip is stored apart from them, as a skip.
 */
export async function skipDesignGate(
  db: Db,
  input: { taskId: string; reason: string },
  actorId: string,
): Promise<DesignSkipResult> {
  const task = await db.one<Row>(`select * from project_tasks where id = $1`, [input.taskId]);
  if (!task) return { ok: false, error: "Unknown planning task" };
  const reason = input.reason.trim();
  if (!reason) return { ok: false, error: "Say why the design pass is being skipped." };
  if (task.design_skipped_at != null) return { ok: false, error: "The design pass is already skipped." };
  if (!(await projectTaskDesignBlock(db, task))) {
    return { ok: false, error: "This ticket is not blocked by design, so there is nothing to skip." };
  }
  await db.rows(
    `update project_tasks
        set design_skipped_at = now(), design_skipped_by = $2, design_skip_reason = $3, updated_at = now()
      where id = $1`,
    [input.taskId, actorId, reason],
  );
  return { ok: true };
}

/**
 * The built-in containers that turn `design.requested` into a design ticket:
 * Design, which runs the design stages, and Canvas, whose view lists open
 * design tickets to pick up. Both create the same one ticket per feature, so
 * a workflow may route the request to either, or to both.
 */
const DESIGN_REQUEST_SURFACES = new Set(["design", "canvas"]);

for (const container of builtinNodeContainers()) {
  if (!DESIGN_REQUEST_SURFACES.has(container.surface ?? "") || !container.subscribes.includes("design.requested")) continue;
  registerWorkflowHandler({
    agent: container.id,
    capability: container.capability,
    event: "design.requested",
    handle: (ctx) => {
      const { inTransaction, ...input } = ctx.payload;
      const directions = ctx.delivery.config.directions;
      return ensureDesignTicket(
        ctx.db,
        { ...(input as unknown as EnsureDesignTicketInput), ...(typeof directions === "number" ? { defaultCount: directions } : {}) },
        { inTransaction: inTransaction === true },
      );
    },
  });
}

/**
 * Ask the project's workflow for a design ticket.
 *
 * The default workflow sends it to Design. A saved workflow creates the
 * ticket when a link, or the entry when nothing is linked, delivers
 * `design.requested` to the design or the canvas container. Another
 * container with the same capability can register its own handler; this one
 * does not run for it.
 */
export async function requestDesignTicket(
  db: Db,
  projectId: string,
  input: EnsureDesignTicketInput,
  options: EnsureDesignTicketOptions = {},
): Promise<EnsureDesignTicketResult> {
  const delivered = await deliverWorkflowEvent(db, {
    projectId,
    type: "design.requested",
    payload: { ...input, inTransaction: options.inTransaction === true },
  });
  const handled = delivered.results.find((result): result is EnsureDesignTicketResult => {
    return !!result && typeof result === "object" && "ok" in result;
  });
  if (handled) return handled;
  if (delivered.deliveries.length === 0) {
    return { ok: false, error: "This project's workflow has no link for design.requested, so no node receives it." };
  }
  return { ok: true };
}

/** Turn the design pass back on: the skip is dropped and exactly one design ticket is linked. */
export async function reenableDesignGate(db: Db, taskId: string): Promise<DesignSkipResult> {
  const task = await db.one<Row>(`select * from project_tasks where id = $1`, [taskId]);
  if (!task) return { ok: false, error: "Unknown planning task" };
  if (task.design_skipped_at == null) return { ok: false, error: "The design pass is not skipped." };
  await db.rows(`update project_tasks set ${CLEAR_DESIGN_SKIP_SQL}, updated_at = now() where id = $1`, [taskId]);
  const ensured = await requestDesignTicket(db, String(task.project_id), { featureTaskId: taskId, title: `Design: ${String(task.title).trim()}` });
  if (!ensured.ok) {
    await db.rows(
      `update project_tasks set design_skipped_at = $2, design_skipped_by = $3, design_skip_reason = $4 where id = $1`,
      [taskId, task.design_skipped_at, task.design_skipped_by, task.design_skip_reason],
    );
    return { ok: false, error: ensured.error ?? "The design ticket could not be linked." };
  }
  return { ok: true };
}
