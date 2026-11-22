import {
  MAX_PROJECT_NOTE_BODY,
  MAX_PROJECT_NOTE_TITLE,
  type NoteCaptureStatus,
  type NoteCaptureView,
  type NoteRouteCandidate,
  type NoteRoutingBasis,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { newId } from "./ids";
import { projectNoteExcerpt, projectNoteTitle } from "./project-notes";
import type { EventStore } from "./store";

type Row = Record<string, any>;

/** The project facts the router is allowed to use. Content only; no model call. */
export interface RouteProject {
  id: string;
  name: string;
  slug: string;
  description: string;
  organization: string | null;
  repoNames: string[];
}

export interface NoteRouteDecision {
  status: "filed" | "needs_project" | "failed";
  projectId: string | null;
  basis: NoteRoutingBasis;
  confidence: number;
  shorthand: string | null;
  reason: string | null;
  candidates: NoteRouteCandidate[];
}

/** Score below which a content match is not a confident route. */
export const MIN_ROUTE_SCORE = 3;
/**
 * How far the top project must beat the runner-up, as a fraction of its score.
 *
 * 0.5 means the best project must be at least twice as strong as the second
 * one. A tie always asks; that is the whole point of the gate.
 */
export const MIN_ROUTE_CONFIDENCE = 0.5;

const STOPWORDS = new Set([
  "the",
  "and",
  "for",
  "with",
  "this",
  "that",
  "from",
  "into",
  "about",
  "when",
  "where",
  "what",
  "have",
  "will",
  "should",
  "could",
  "would",
  "there",
  "their",
  "them",
  "then",
  "than",
  "also",
  "just",
  "make",
  "need",
  "needs",
  "note",
  "idea",
  "todo",
  "rough",
  "project",
  "app",
  "new",
  "add",
  "fix",
  "use",
  "using",
  "off",
  "out",
  "our",
  "you",
  "your",
  "not",
  "but",
  "are",
  "was",
  "were",
  "can",
  "all",
  "any",
  "how",
  "why",
]);

function normalize(value: string): string {
  return String(value ?? "")
    .toLowerCase()
    .replace(/[#_/]+/g, "-")
    .replace(/[^\p{L}\p{N}-]+/gu, "-")
    .replace(/-+/g, "-")
    .replace(/^-|-$/g, "");
}

function words(value: string): string[] {
  return String(value ?? "")
    .toLowerCase()
    .split(/[^\p{L}\p{N}]+/u)
    .filter((word) => word.length >= 3 && !STOPWORDS.has(word));
}

function unique(values: string[]): string[] {
  return [...new Set(values.filter(Boolean))];
}

/** Inline `#project` tokens, ignoring Markdown headings (which have a space). */
export function parseNoteShorthands(text: string): string[] {
  const found: string[] = [];
  const pattern = /(?:^|\s)#([\p{L}\p{N}][\p{L}\p{N}_-]*)/gu;
  let match: RegExpExecArray | null;
  while ((match = pattern.exec(String(text ?? "")))) found.push(match[1]!);
  return unique(found.map((token) => normalize(token)));
}

function projectAliases(project: RouteProject): string[] {
  return unique([
    normalize(project.slug),
    normalize(project.name),
    ...project.repoNames.map((name) => normalize(name)),
  ]);
}

function shorthandMatches(project: RouteProject, token: string): boolean {
  const normalized = normalize(token);
  if (!normalized) return false;
  return projectAliases(project).some((alias) => {
    if (!alias) return false;
    if (alias === normalized) return true;
    // `#onboarding` should find `onboarding-flow`; require a whole word so a
    // short token cannot match an unrelated project by prefix.
    return alias.split("-").includes(normalized) || normalized.split("-").includes(alias);
  });
}

/**
 * Resolve an explicit destination the same way a `#shorthand` is matched.
 *
 * The PM may pass a project id straight from context, or a human name/slug. Id
 * wins; otherwise the project alias rules decide, and two matches stay
 * ambiguous so the caller asks instead of guessing.
 */
export function matchProjectReference(
  reference: string,
  projects: RouteProject[],
): { project: RouteProject | null; matches: RouteProject[] } {
  const raw = String(reference ?? "").trim().replace(/^#+/, "");
  const normalized = normalize(raw);
  if (!normalized) return { project: null, matches: [] };
  const byId = projects.find((project) => project.id === raw);
  if (byId) return { project: byId, matches: [byId] };
  // An explicit name/slug is more precise than a shorthand token: prefer a
  // complete alias match before the whole-word tolerance used by #tokens.
  const exact = projects.filter((project) => projectAliases(project).includes(normalized));
  if (exact.length === 1) return { project: exact[0]!, matches: exact };
  const matches = exact.length > 1
    ? exact
    : projects.filter((project) => shorthandMatches(project, normalized));
  return { project: matches.length === 1 ? matches[0]! : null, matches };
}

function phraseMatch(haystack: string, needle: string): boolean {
  if (!needle) return false;
  const escaped = needle.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return new RegExp(`(?:^|[^\\p{L}\\p{N}])${escaped}(?:$|[^\\p{L}\\p{N}])`, "u").test(haystack);
}

interface ScoredProject {
  project: RouteProject;
  score: number;
  reasons: string[];
}

/**
 * Score content against project names, slugs, repositories and descriptions.
 *
 * The router is deliberately lexical and deterministic: it uses the project
 * facts already in the database, not a model or a hidden capability. This keeps
 * the confidence threshold explainable and testable, and means an install with
 * no configured model can still route notes.
 */
function scoreProjects(body: string, projects: RouteProject[]): ScoredProject[] {
  const noteWords = new Set(words(body));
  const noteText = normalize(body);
  return projects.map((project) => {
    let score = 0;
    const reasons: string[] = [];
    const name = normalize(project.name);
    const slug = normalize(project.slug);
    if (name && phraseMatch(noteText, name)) {
      score += 6;
      reasons.push(`mentions “${project.name}”`);
    } else if (name) {
      const nameWords = unique(words(project.name));
      const hits = nameWords.filter((word) => noteWords.has(word));
      if (hits.length > 0) {
        score += 3 * hits.length;
        reasons.push(`mentions ${hits.map((word) => `“${word}”`).join(", ")} from the project name`);
      }
    }
    if (slug && slug !== name && phraseMatch(noteText, slug)) {
      score += 5;
      reasons.push(`mentions the project slug “${project.slug}”`);
    }
    for (const repoName of project.repoNames) {
      const repo = normalize(repoName);
      if (!repo) continue;
      if (phraseMatch(noteText, repo)) {
        score += 4;
        reasons.push(`mentions repository “${repoName}”`);
      } else {
        const hits = unique(words(repoName)).filter((word) => noteWords.has(word));
        if (hits.length > 0) {
          score += 2 * hits.length;
          reasons.push(`mentions ${hits.map((word) => `“${word}”`).join(", ")} from repository “${repoName}”`);
        }
      }
    }
    // Description and organization are broad, so cap their contribution: a
    // long description must not outvote a real name/repository match.
    const descriptionHits = unique(words(project.description)).filter((word) => noteWords.has(word));
    if (descriptionHits.length > 0) {
      score += Math.min(2, descriptionHits.length);
      reasons.push(`shares ${descriptionHits.slice(0, 2).map((word) => `“${word}”`).join(", ")} with the project description`);
    }
    const organizationHits = unique(words(project.organization ?? "")).filter((word) => noteWords.has(word));
    if (organizationHits.length > 0) {
      score += 1;
      reasons.push(`shares “${organizationHits[0]}” with the organization`);
    }
    return { project, score, reasons: unique(reasons) };
  });
}

function toCandidate(scored: ScoredProject): NoteRouteCandidate {
  return {
    projectId: scored.project.id,
    projectName: scored.project.name,
    score: scored.score,
    reason: scored.reasons.slice(0, 2).join("; ") || "possible match",
  };
}

/**
 * Decide where a note belongs.
 *
 * Priority: an explicit shorthand is authoritative; without one, a confident
 * content match wins. Unknown or ambiguous shorthands and weak/ambiguous
 * content go to `needs_project` with candidates, so nothing is ever silently
 * filed into a guessed project. Zero projects is a recoverable `failed` route.
 */
export function routeNote(body: string, projects: RouteProject[]): NoteRouteDecision {
  const shorthand = parseNoteShorthands(body)[0] ?? null;
  if (projects.length === 0) {
    return {
      status: "failed",
      projectId: null,
      basis: "content",
      confidence: 0,
      shorthand,
      reason: "There are no projects to file this note into. Create a project, then retry.",
      candidates: [],
    };
  }

  if (shorthand) {
    const matches = projects.filter((project) => shorthandMatches(project, shorthand));
    if (matches.length === 1) {
      return {
        status: "filed",
        projectId: matches[0]!.id,
        basis: "shorthand",
        confidence: 1,
        shorthand,
        reason: `Routed by #${shorthand}.`,
        candidates: matches.map((project) => ({
          projectId: project.id,
          projectName: project.name,
          score: 1,
          reason: `matches #${shorthand}`,
        })),
      };
    }
    // An unknown token still offers content-based suggestions so the user can
    // resolve the note without retyping it; it is never auto-filed from them.
    const scored = scoreProjects(body, matches.length > 0 ? matches : projects).sort(
      (a, b) => b.score - a.score,
    );
    return {
      status: "needs_project",
      projectId: null,
      basis: "shorthand",
      confidence: 0,
      shorthand,
      reason:
        matches.length === 0
          ? `No project matches #${shorthand}. Choose where this note should go.`
          : `#${shorthand} matches more than one project. Choose where this note should go.`,
      candidates: scored.filter((item) => item.score > 0).slice(0, 5).map(toCandidate),
    };
  }

  if (projects.length === 1) {
    const only = projects[0]!;
    return {
      status: "filed",
      projectId: only.id,
      basis: "content",
      confidence: 1,
      shorthand: null,
      reason: "Only one project is available.",
      candidates: [toCandidate({ project: only, score: 1, reasons: ["the only project"] })],
    };
  }

  const scored = scoreProjects(body, projects).sort((a, b) => b.score - a.score || a.project.id.localeCompare(b.project.id));
  const top = scored[0];
  const second = scored[1];
  const topScore = top?.score ?? 0;
  const secondScore = second?.score ?? 0;
  const confidence = topScore <= 0 ? 0 : Math.round(((topScore - secondScore) / topScore) * 100) / 100;
  const candidates = scored.filter((item) => item.score > 0).slice(0, 5).map(toCandidate);

  if (top && topScore >= MIN_ROUTE_SCORE && confidence >= MIN_ROUTE_CONFIDENCE) {
    return {
      status: "filed",
      projectId: top.project.id,
      basis: "content",
      confidence,
      shorthand: null,
      reason: `Inferred from content: ${top.reasons.slice(0, 2).join("; ")}.`,
      candidates,
    };
  }

  return {
    status: "needs_project",
    projectId: null,
    basis: "content",
    confidence,
    shorthand: null,
    reason:
      topScore === 0
        ? "No project matched this note's content. Choose where it should go."
        : "The note could point to more than one project. Choose where it should go.",
    candidates,
  };
}

function noteStatus(value: unknown): NoteCaptureStatus {
  return value === "filed" || value === "needs_project" || value === "failed" ? value : "pending";
}

function routingBasis(value: unknown): NoteRoutingBasis | null {
  return value === "shorthand" || value === "content" || value === "manual" ? value : null;
}

function candidates(value: unknown): NoteRouteCandidate[] {
  let parsed: unknown = value;
  if (typeof value === "string") {
    try {
      parsed = JSON.parse(value);
    } catch {
      parsed = [];
    }
  }
  if (!Array.isArray(parsed)) return [];
  return parsed
    .filter((item): item is Row => Boolean(item) && typeof item === "object")
    .map((item) => ({
      projectId: String(item.projectId ?? item.project_id ?? ""),
      projectName: String(item.projectName ?? item.project_name ?? ""),
      score: Number(item.score ?? 0),
      reason: String(item.reason ?? ""),
    }))
    .filter((item) => item.projectId);
}

export function mapNoteCaptureView(row: Row): NoteCaptureView {
  const basis = routingBasis(row.route_basis);
  return {
    id: String(row.id),
    title: String(row.title ?? ""),
    body: String(row.body ?? ""),
    excerpt: projectNoteExcerpt(String(row.body ?? "")),
    status: noteStatus(row.status),
    projectId: row.project_id == null ? null : String(row.project_id),
    projectName: row.project_name == null ? null : String(row.project_name),
    projectNoteId: row.project_note_id == null ? null : String(row.project_note_id),
    routing: basis
      ? {
          basis,
          confidence: Number(row.route_confidence ?? 0),
          shorthand: row.route_shorthand == null ? null : String(row.route_shorthand),
        }
      : null,
    candidates: candidates(row.candidates),
    reason: row.reason == null ? null : String(row.reason),
    error: row.error == null ? null : String(row.error),
    createdAt: toIso(row.created_at) ?? new Date().toISOString(),
    updatedAt: toIso(row.updated_at) ?? new Date().toISOString(),
    filedAt: toIso(row.filed_at),
    acknowledgedAt: toIso(row.acknowledged_at),
  };
}

const CAPTURE_SELECT = `select c.*, p.name as project_name
  from note_captures c
  left join projects p on p.id = c.project_id`;

/** One bounded list of recent captures; the tray never reads an unbounded log. */
export const MAX_NOTE_CAPTURES = 30;

/**
 * The project facts the deterministic router uses.
 *
 * Shared with the PM note tool so a `#shorthand` filed from chat resolves
 * exactly as it does from the global capture control.
 */
export async function loadRouteProjects(db: Db): Promise<RouteProject[]> {
  const projects = await db.rows<Row>(
    `select id, name, slug, description, organization from projects
      order by sort_order asc, created_at asc`,
  );
  const repos = await db.rows<Row>(`select project_id, name from repos`);
  const byProject = new Map<string, string[]>();
  for (const repo of repos) {
    const list = byProject.get(String(repo.project_id)) ?? [];
    list.push(String(repo.name ?? ""));
    byProject.set(String(repo.project_id), list);
  }
  return projects.map((project) => ({
    id: String(project.id),
    name: String(project.name ?? ""),
    slug: String(project.slug ?? ""),
    description: String(project.description ?? ""),
    organization: project.organization == null ? null : String(project.organization),
    repoNames: byProject.get(String(project.id)) ?? [],
  }));
}

/**
 * Capture intake and asynchronous routing.
 *
 * A capture is written and returned before routing runs, so the UI can show
 * `pending` immediately. The processor then writes the note into the existing
 * `project_notes` table and records the decision on both rows. State is in the
 * database, not in this process: a restart calls `recover()` and resumes any
 * rows left pending.
 */
export class NoteCaptureService {
  private timers = new Map<string, ReturnType<typeof setTimeout>>();
  private running = new Set<string>();

  constructor(
    private db: Db,
    private store: EventStore,
  ) {}

  private async projectCatalog(): Promise<RouteProject[]> {
    return loadRouteProjects(this.db);
  }

  async list(limit = MAX_NOTE_CAPTURES): Promise<NoteCaptureView[]> {
    const rows = await this.db.rows<Row>(
      `${CAPTURE_SELECT} order by c.created_at desc, c.id asc limit $1`,
      [Math.max(1, Math.min(limit, MAX_NOTE_CAPTURES))],
    );
    return rows.map(mapNoteCaptureView);
  }

  async get(id: string): Promise<NoteCaptureView | null> {
    const row = await this.db.one<Row>(`${CAPTURE_SELECT} where c.id = $1`, [id]);
    return row ? mapNoteCaptureView(row) : null;
  }

  private emit(capture: NoteCaptureView) {
    this.store.bus.emit("message", { kind: "note-capture", capture });
  }

  /** Accept a note now; route it on the next turn. */
  async capture(
    input: { title?: string; body: string },
    actorId = "local-user",
  ): Promise<{ ok: true; capture: NoteCaptureView } | { ok: false; error: string }> {
    const title = String(input.title ?? "").trim();
    const body = String(input.body ?? "");
    if (!title && !body.trim()) return { ok: false, error: "Write a note first." };
    if (title.length > MAX_PROJECT_NOTE_TITLE) {
      return { ok: false, error: `A note title can be at most ${MAX_PROJECT_NOTE_TITLE} characters.` };
    }
    if (body.length > MAX_PROJECT_NOTE_BODY) {
      return { ok: false, error: `A note body can be at most ${MAX_PROJECT_NOTE_BODY} characters.` };
    }
    const id = newId("ncap");
    await this.db.rows(
      `insert into note_captures (id, title, body, status, created_by)
       values ($1,$2,$3,'pending',$4)`,
      [id, title, body, actorId],
    );
    const capture = await this.get(id);
    if (!capture) return { ok: false, error: "The note was accepted but could not be read back." };
    this.emit(capture);
    this.schedule(id);
    return { ok: true, capture };
  }

  private schedule(id: string) {
    if (this.timers.has(id)) return;
    const timer = setTimeout(() => {
      this.timers.delete(id);
      void this.process(id);
    }, 0);
    // A pending row is durable; the timer only nudges this process.
    timer.unref?.();
    this.timers.set(id, timer);
  }

  /** Resume pending captures after a control-plane restart. */
  async recover(): Promise<number> {
    const rows = await this.db.rows<Row>(
      `select id from note_captures where status = 'pending' order by created_at asc`,
    );
    for (const row of rows) this.schedule(String(row.id));
    return rows.length;
  }

  /** Run the router for one pending row. Safe to call twice; filed wins. */
  async process(id: string): Promise<void> {
    if (this.running.has(id)) return;
    this.running.add(id);
    try {
      const row = await this.db.one<Row>(`select * from note_captures where id = $1`, [id]);
      if (!row || String(row.status) !== "pending") return;
      const projects = await this.projectCatalog();
      const decision = routeNote(String(row.body ?? ""), projects);
      if (decision.status === "filed" && decision.projectId) {
        await this.file(id, decision.projectId, decision);
        return;
      }
      await this.db.rows(
        `update note_captures
            set status = $2, route_basis = $3, route_confidence = $4,
                route_shorthand = $5, reason = $6, candidates = $7::jsonb,
                error = $8, updated_at = now()
          where id = $1 and status = 'pending'`,
        [
          id,
          decision.status,
          decision.basis,
          decision.confidence,
          decision.shorthand,
          decision.reason,
          JSON.stringify(decision.candidates),
          decision.status === "failed" ? decision.reason : null,
        ],
      );
      const capture = await this.get(id);
      if (capture) this.emit(capture);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      await this.db.rows(
        `update note_captures
            set status = 'failed', error = $2, reason = $2, updated_at = now()
          where id = $1 and status = 'pending'`,
        [id, `The note could not be routed: ${message}`],
      );
      const capture = await this.get(id);
      if (capture) this.emit(capture);
    } finally {
      this.running.delete(id);
    }
  }

  private async file(
    id: string,
    projectId: string,
    decision: NoteRouteDecision,
    actorId?: string,
  ): Promise<NoteCaptureView | null> {
    const noteId = await this.db.tx(async (tx) => {
      const capture = await tx.one<Row>(
        `select * from note_captures where id = $1 for update`,
        [id],
      );
      if (!capture) throw new Error("Unknown note capture");
      if (String(capture.status) === "filed" && capture.project_note_id) {
        return String(capture.project_note_id);
      }
      const project = await tx.one<Row>(`select id from projects where id = $1`, [projectId]);
      if (!project) throw new Error("Unknown project");
      const created = newId("pnote");
      await tx.rows(
        `insert into project_notes
           (id, project_id, title, body, status, capture_id, captured_via,
            route_basis, route_confidence, route_shorthand, created_by, created_at)
         values ($1,$2,$3,$4,'raw',$5,'global-capture',$6,$7,$8,$9,$10)`,
        [
          created,
          projectId,
          projectNoteTitle(capture.title, capture.body),
          String(capture.body ?? ""),
          id,
          decision.basis,
          decision.confidence,
          decision.shorthand,
          actorId ?? String(capture.created_by ?? "local-user"),
          capture.created_at,
        ],
      );
      await tx.rows(
        `update note_captures
            set status = 'filed', project_id = $2, project_note_id = $3,
                route_basis = $4, route_confidence = $5, route_shorthand = $6,
                reason = $7, candidates = $8::jsonb, error = null,
                filed_at = now(), updated_at = now()
          where id = $1`,
        [
          id,
          projectId,
          created,
          decision.basis,
          decision.confidence,
          decision.shorthand,
          decision.reason,
          JSON.stringify(decision.candidates),
        ],
      );
      return created;
    });
    const capture = await this.get(id);
    if (capture) this.emit(capture);
    if (noteId) this.store.bus.emit("message", { kind: "notes", projectId });
    return capture;
  }

  /** The user chose a destination for an unresolved capture. */
  async resolve(
    id: string,
    projectId: string,
    actorId = "local-user",
  ): Promise<{ ok: true; capture: NoteCaptureView } | { ok: false; error: string }> {
    const existing = await this.get(id);
    if (!existing) return { ok: false, error: "Unknown note capture" };
    const project = await this.db.one<Row>(`select id from projects where id = $1`, [projectId]);
    if (!project) return { ok: false, error: "Unknown project" };
    const decision: NoteRouteDecision = {
      status: "filed",
      projectId,
      basis: "manual",
      confidence: 1,
      shorthand: existing.routing?.shorthand ?? null,
      reason: "Filed manually.",
      candidates: existing.candidates,
    };
    try {
      const capture = await this.file(id, projectId, decision, actorId);
      return capture
        ? { ok: true, capture }
        : { ok: false, error: "The note was filed but could not be read back." };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }
  }

  /** Retry a failed route. The note content was persisted, so nothing is lost. */
  async retry(id: string): Promise<{ ok: true; capture: NoteCaptureView } | { ok: false; error: string }> {
    const updated = await this.db.rows<Row>(
      `update note_captures
          set status = 'pending', error = null, reason = null, updated_at = now()
        where id = $1 and status in ('failed','needs_project')
        returning id`,
      [id],
    );
    if (updated.length === 0) return { ok: false, error: "Only a failed or unresolved note can be retried." };
    const capture = await this.get(id);
    if (!capture) return { ok: false, error: "Unknown note capture" };
    this.emit(capture);
    this.schedule(id);
    return { ok: true, capture };
  }

  async acknowledge(id: string): Promise<NoteCaptureView | null> {
    await this.db.rows(
      `update note_captures set acknowledged_at = now(), updated_at = now() where id = $1`,
      [id],
    );
    return this.get(id);
  }
}
