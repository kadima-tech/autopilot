import { createHash } from "node:crypto";
import {
  MEMORY_LIMITS,
  estimateMemoryTokens,
  memoryCitation,
  renderMemorySelection,
  type MemoryAssessInput,
  type MemoryCandidate,
  type MemoryCandidateInput,
  type MemoryCorrectionInput,
  type MemoryDetail,
  type MemoryIndexState,
  type MemoryItem,
  type MemoryQuery,
  type MemorySearchResponse,
  type MemorySelection,
  type MemoryStatus,
  type MemoryVersion,
  type WorkerMemoryContext,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import type { EventStore } from "./store";
import { newId } from "./ids";
import { checkToolAccess, leaseHasPinnedTools } from "./tools";
import {
  MemoryContentError,
  MEMORY_SEARCH_VECTOR_SQL,
  sanitizeMemoryStatement,
  type SanitizedMemory,
} from "./memory-content";

type Row = Record<string, any>;

const object = (value: unknown): any => {
  if (typeof value === "string") {
    try {
      return JSON.parse(value);
    } catch {
      return {};
    }
  }
  return value ?? {};
};

const arr = <T = unknown>(value: unknown): T[] => {
  const parsed = object(value);
  return Array.isArray(parsed) ? (parsed as T[]) : [];
};

function number(value: unknown): number {
  const n = Number(value);
  return Number.isFinite(n) ? n : 0;
}

function clamp(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, value));
}

/** Words that say nothing about which claim is relevant, including chat filler. */
const QUERY_STOP_WORDS = new Set([
  "the", "and", "for", "with", "that", "this", "from", "into", "when", "where", "what", "which", "who", "why", "how",
  "our", "your", "you", "are", "was", "were", "has", "have", "had", "not", "but", "its", "their", "them", "then",
  "than", "all", "any", "can", "could", "should", "would", "will", "about", "over", "under", "also", "just", "like",
  "want", "need", "please", "let", "lets", "get", "got", "make", "made", "use", "using", "one", "now", "did", "does",
  "done", "yes", "okay", "thanks", "think", "know", "there", "here", "some", "more", "very", "much", "out", "too",
]);

/** The distinguishing words of a query, at most `MAX_QUERY_TERMS`, in order. */
const MAX_QUERY_TERMS = 24;
function queryTerms(query: string): string[] {
  return [...new Set(query.toLowerCase().split(/[^a-z0-9]+/).filter((term) => term.length > 2 && !QUERY_STOP_WORDS.has(term)))].slice(0, MAX_QUERY_TERMS);
}

/**
 * The full-text query. Any distinguishing word may match (OR): a whole user
 * message or a ticket objective is the query for recall, and ANDing every word
 * of it would only ever recall a claim that repeats the message. Ranking puts
 * the claims that match the most words first.
 */
function fullTextQuery(text: string): string {
  const terms = queryTerms(text);
  return terms.length > 0 ? terms.join(" or ") : text;
}

function ageDays(iso: string): number {
  const at = Date.parse(iso);
  if (!Number.isFinite(at)) return 365;
  return Math.max(0, (Date.now() - at) / 86_400_000);
}

/** The one mapping from a joined row to the API/UI shape. */
function memoryItem(row: Row, targetProjectId: string): MemoryItem {
  const ownerProjectId = String(row.project_id);
  const shared = ownerProjectId !== targetProjectId;
  const item: MemoryItem = {
    id: String(row.id),
    projectId: targetProjectId,
    ownerProjectId,
    title: String(row.title ?? ""),
    statement: String(row.statement ?? ""),
    tags: arr<string>(row.tags),
    importance: number(row.importance),
    status: String(row.status ?? "active") as MemoryStatus,
    revision: number(row.revision),
    supersedesId: row.supersedes_id == null ? null : String(row.supersedes_id),
    supersededById: row.superseded_by_id == null ? null : String(row.superseded_by_id),
    source:
      row.source_session_id == null
        ? null
        : { surface: String(row.source_session_surface ?? ""), id: String(row.source_session_id) },
    author: {
      kind: (String(row.author_kind ?? "pm") as MemoryItem["author"]["kind"]) ?? "pm",
      id: String(row.author_id ?? "pm"),
    },
    assessedBy: String(row.assessed_by ?? "pm"),
    assessedAt: toIso(row.assessed_at) ?? new Date(0).toISOString(),
    createdAt: toIso(row.created_at) ?? new Date(0).toISOString(),
    updatedAt: toIso(row.updated_at) ?? new Date(0).toISOString(),
    retiredAt: toIso(row.retired_at),
    retiredBy: row.retired_by == null ? null : String(row.retired_by),
    shared,
    sharedFromProjectId: shared ? ownerProjectId : null,
    citation: "",
  };
  item.citation = memoryCitation(item);
  return item;
}

function versionFromRow(row: Row): MemoryVersion {
  return {
    id: String(row.id),
    memoryId: String(row.memory_id),
    projectId: String(row.project_id),
    revision: number(row.revision),
    title: String(row.title ?? ""),
    statement: String(row.statement ?? ""),
    tags: arr<string>(row.tags),
    importance: number(row.importance),
    status: String(row.status ?? "active") as MemoryStatus,
    correctionReason: String(row.correction_reason ?? ""),
    correctedBy: String(row.corrected_by ?? "local-user"),
    createdAt: toIso(row.created_at) ?? new Date(0).toISOString(),
  };
}

function candidateFromRow(row: Row): MemoryCandidate {
  return {
    id: String(row.id),
    projectId: String(row.project_id),
    sessionKind: String(row.session_kind),
    sessionId: String(row.session_id),
    taskId: row.task_id == null ? null : String(row.task_id),
    runId: row.run_id == null ? null : String(row.run_id),
    author: { kind: (String(row.author_kind ?? "worker") as MemoryCandidate["author"]["kind"]) ?? "worker", id: String(row.author_id) },
    statement: String(row.statement ?? ""),
    evidence: String(row.evidence ?? ""),
    tags: arr<string>(row.tags),
    status: String(row.status ?? "pending") as MemoryCandidate["status"],
    memoryId: row.memory_id == null ? null : String(row.memory_id),
    assessedBy: row.assessed_by == null ? null : String(row.assessed_by),
    assessedAt: toIso(row.assessed_at),
    createdAt: toIso(row.created_at) ?? new Date(0).toISOString(),
  };
}

const VISIBILITY = `(m.project_id = $1 or exists (
  select 1 from memory_shares s where s.memory_id = m.id and s.to_project_id = $1
))`;
const SHARED_COLUMNS = `exists (
  select 1 from memory_shares s where s.memory_id = m.id and s.to_project_id = $1
) as is_shared`;
const EMBEDDING = {
  status: "unavailable" as const,
  reason: "No embedding model is configured in this install; search uses the local keyword index.",
};

/**
 * Durable project memory.
 *
 * Reads are project-scoped in SQL. The only durable write is `assess`, which
 * the PM tool calls once per session; `proposeCandidate` writes an inbox row
 * that cannot become memory without an assessment. Corrections and shares are
 * explicit user actions and preserve history.
 */
export class MemoryService {
  private rebuilding = new Set<string>();

  constructor(
    private db: Db,
    private store?: EventStore,
  ) {}

  private async assertProject(projectId: string) {
    const project = await this.db.one<Row>(`select id from projects where id = $1`, [projectId]);
    if (!project) throw new Error("Project not found");
  }

  private baseSelect() {
    return `select m.*, ${SHARED_COLUMNS} from memories m`;
  }

  private async ensureIndexState(projectId: string) {
    await this.db.rows(
      `insert into memory_index_state(project_id,status) values($1,'ready') on conflict (project_id) do nothing`,
      [projectId],
    );
    const row = await this.db.one<Row>(`select * from memory_index_state where project_id=$1`, [projectId]);
    const pending = await this.db.one<Row>(
      `select count(*)::int as n from memories where project_id=$1 and search_vector is null`,
      [projectId],
    );
    const pendingCount = number(pending?.n);
    let status = String(row?.status ?? "ready") as MemoryIndexState["status"];
    if (pendingCount > 0 && status !== "unavailable") status = "building";
    return {
      status,
      indexedAt: toIso(row?.indexed_at),
      pending: pendingCount,
      error: row?.error == null ? null : String(row.error),
      embedding: EMBEDDING,
    } satisfies MemoryIndexState;
  }

  async indexState(projectId: string): Promise<MemoryIndexState> {
    await this.assertProject(projectId);
    return this.ensureIndexState(projectId);
  }

  async search(projectId: string, query: MemoryQuery = {}): Promise<MemorySearchResponse> {
    await this.assertProject(projectId);
    const text = String(query.query ?? "").trim().slice(0, 400);
    const status = query.status ?? "active";
    const tag = String(query.tag ?? "").trim().toLowerCase();
    const author = String(query.author ?? "").trim();
    const limit = clamp(Math.trunc(query.limit ?? MEMORY_LIMITS.search.defaultResults), 1, MEMORY_LIMITS.search.maxResults);
    const offset = Math.max(0, Math.trunc(query.offset ?? 0));
    const like = `%${text.replace(/[%_\\]/g, " ")}%`;

    // Optional filters are appended with their placeholders. Adding a value to
    // the array without referencing it would leave PostgreSQL unable to infer
    // the parameter's type, which fails the whole read (for example an empty
    // query that otherwise skips the LIKE filter).
    const params: unknown[] = [projectId, fullTextQuery(text), status, tag, author];
    const conditions = [
      VISIBILITY,
      `($3 = 'all' or m.status = $3)`,
      `($4 = '' or m.tags ? $4)`,
      `($5 = '' or m.author_id = $5)`,
    ];
    if (text) {
      params.push(like);
      const likeParam = `$${params.length}`;
      conditions.push(`(
        (m.search_vector @@ websearch_to_tsquery('english', $2))
        or m.title ilike ${likeParam} or m.statement ilike ${likeParam} or m.tags::text ilike ${likeParam}
      )`);
    }
    const where = conditions.join(" and ");
    const order = text
      ? `lexical_rank desc, m.importance desc, m.updated_at desc`
      : `m.importance desc, m.updated_at desc`;
    const limitParam = `$${params.length + 1}`;
    const offsetParam = `$${params.length + 2}`;
    const rows = await this.db.rows<Row>(
      `with q as (select websearch_to_tsquery('english', $2) as tsq)
       select m.*, ${SHARED_COLUMNS},
              case when $2 = '' then 0 else ts_rank_cd(m.search_vector, q.tsq) end as lexical_rank,
              (select s.from_project_id from memory_shares s
                where s.memory_id = m.id and s.to_project_id = $1
                order by s.created_at asc limit 1) as shared_from
         from memories m cross join q
        where ${where}
        order by ${order}
        limit ${limitParam} offset ${offsetParam}`,
      [...params, limit, offset],
    );
    const totalRow = await this.db.one<Row>(
      `with q as (select websearch_to_tsquery('english', $2) as tsq)
       select count(*)::int as n from memories m cross join q where ${where}`,
      params,
    );
    const terms = queryTerms(text);
    const items = rows.map((row) => {
      const item = memoryItem(row, projectId);
      const rank = number(row.lexical_rank);
      const lexical = rank / (rank + 0.5);
      const importance = clamp((item.importance - 1) / 4, 0, 1);
      const recency = 1 / (1 + ageDays(item.updatedAt) / 45);
      const titleMatch = text && item.title.toLowerCase().includes(text.toLowerCase()) ? 1 : 0;
      const tagMatch = tag && item.tags.includes(tag) ? 1 : 0;
      const score = clamp(0.62 * lexical + 0.16 * importance + 0.12 * recency + 0.07 * tagMatch + 0.03 * titleMatch, 0, 1.2);
      const reasons: string[] = [];
      if (rank > 0) reasons.push(`Text: ${terms.join(", ") || text}`);
      if (titleMatch) reasons.push("Title match");
      if (tagMatch) reasons.push(`Tag: ${tag}`);
      if (item.importance >= 4) reasons.push("High importance");
      if (ageDays(item.updatedAt) < 14) reasons.push("Recent");
      if (item.shared && item.sharedFromProjectId) reasons.push(`Shared from ${item.sharedFromProjectId}`);
      if (item.supersedesId) reasons.push(`Supersedes ${item.supersedesId}`);
      if (reasons.length === 0) reasons.push("Project memory");
      return { ...item, score: Math.round(score * 1000) / 1000, reasons };
    });
    const total = number(totalRow?.n);
    return {
      query: text,
      items,
      total,
      limit,
      offset,
      state: total > 0 ? "ok" : (await this.hasAnyMemory(projectId)) ? "no-match" : "empty",
      index: await this.ensureIndexState(projectId),
    };
  }

  /** Whether the project can see any memory at all, in any status. */
  private async hasAnyMemory(projectId: string): Promise<boolean> {
    const row = await this.db.one<Row>(`select 1 as found from memories m where ${VISIBILITY} limit 1`, [projectId]);
    return row != null;
  }

  async get(projectId: string, memoryId: string): Promise<MemoryDetail> {
    await this.assertProject(projectId);
    const row = await this.db.one<Row>(
      `select m.*, ${SHARED_COLUMNS} from memories m where m.id = $2 and ${VISIBILITY}`,
      [projectId, memoryId],
    );
    if (!row) throw new Error("Memory not found");
    const versions = await this.db.rows<Row>(
      `select * from memory_versions where memory_id=$1 order by revision desc`,
      [memoryId],
    );
    const shares = await this.db.rows<Row>(
      `select * from memory_shares where memory_id=$1 order by created_at asc`,
      [memoryId],
    );
    return {
      ...memoryItem(row, projectId),
      versions: versions.map(versionFromRow),
      shares: shares.map((share) => ({
        id: String(share.id),
        memoryId: String(share.memory_id),
        fromProjectId: String(share.from_project_id),
        toProjectId: String(share.to_project_id),
        sharedBy: String(share.shared_by),
        createdAt: toIso(share.created_at) ?? "",
      })),
    };
  }

  /** The PM/worker selection: ranked results greedily accepted inside hard caps. */
  async selectForTask(
    projectId: string,
    query: string,
    audience: "pm" | "worker",
  ): Promise<{ selection: MemorySelection }> {
    const limits = MEMORY_LIMITS[audience];
    // Recall is selective: with nothing distinguishing to match, nothing is
    // relevant, so the turn or run starts with no memory rather than a dump of
    // the most important claims.
    const result = queryTerms(query).length === 0
      ? { items: [] as MemoryItem[] }
      : await this.search(projectId, { query: query.slice(0, 400), status: "active", limit: MEMORY_LIMITS.search.maxResults });
    const items: MemoryItem[] = [];
    let note = renderMemorySelection([], audience);
    for (const item of result.items) {
      if (items.length >= limits.maxItems) break;
      const candidate: MemoryItem = {
        ...item,
        statement: item.statement.length > limits.maxItemChars ? `${item.statement.slice(0, limits.maxItemChars - 1).trimEnd()}…` : item.statement,
      };
      const next = renderMemorySelection([...items, candidate], audience);
      if (next.length > limits.maxChars || estimateMemoryTokens(next) > limits.maxTokens) continue;
      items.push(candidate);
      note = next;
    }
    if (items.length === 0 && result.items.length > 0) {
      // A single oversized memory must not silently empty the selection; use
      // the first item clipped to the per-item cap and the note cap.
      const first = result.items[0]!;
      const clipped = { ...first, statement: `${first.statement.slice(0, Math.min(limits.maxItemChars, limits.maxChars - 160)).trimEnd()}…` };
      const next = renderMemorySelection([clipped], audience);
      if (next.length <= limits.maxChars && estimateMemoryTokens(next) <= limits.maxTokens) {
        items.push(clipped);
        note = next;
      }
    }
    return {
      selection: {
        memoryIds: items.map((item) => item.id),
        items,
        query: query.slice(0, 400),
        tokenEstimate: estimateMemoryTokens(note),
        charCount: note.length,
        limits,
        note,
      },
    };
  }

  /**
   * Read or write the one immutable injection for a subject.
   *
   * A worker re-lease must reuse the snapshot it started with; otherwise a
   * correction between attempts would rewrite the run's starting context.
   */
  async getOrCreateInjection(input: {
    projectId: string;
    subjectKind: "pm_turn" | "worker_run";
    subjectId: string;
    surface: string;
    query: string;
    selection: MemorySelection;
  }): Promise<MemorySelection> {
    const existing = await this.injection(input.subjectKind, input.subjectId);
    if (existing) return existing;
    await this.db.rows(
      `insert into memory_injections(id,project_id,subject_kind,subject_id,surface,query,memory_ids,snapshot,token_estimate)
       values($1,$2,$3,$4,$5,$6,$7::jsonb,$8::jsonb,$9)
       on conflict (subject_kind,subject_id) do nothing`,
      [
        newId("meminj"),
        input.projectId,
        input.subjectKind,
        input.subjectId,
        input.surface,
        input.query,
        JSON.stringify(input.selection.memoryIds),
        JSON.stringify({ selection: input.selection }),
        input.selection.tokenEstimate,
      ],
    );
    return (await this.injection(input.subjectKind, input.subjectId)) ?? input.selection;
  }

  /** The selection a PM turn or worker run started with, if one was recorded. */
  async injection(subjectKind: "pm_turn" | "worker_run", subjectId: string): Promise<MemorySelection | null> {
    const row = await this.db.one<Row>(
      `select snapshot from memory_injections where subject_kind=$1 and subject_id=$2`,
      [subjectKind, subjectId],
    );
    const selection = object(row?.snapshot).selection;
    return selection ? (selection as MemorySelection) : null;
  }

  async workerContextForWorkstream(workstreamId: string): Promise<WorkerMemoryContext | null> {
    const row = await this.db.one<Row>(
      `select i.*, r.workstream_id, r.id as run_id, r.task_id
         from memory_injections i
         join runs r on r.id = i.subject_id and i.subject_kind = 'worker_run'
        where r.workstream_id = $1
        order by i.created_at desc limit 1`,
      [workstreamId],
    );
    if (!row) return null;
    return {
      runId: String(row.run_id),
      workstreamId: String(row.workstream_id),
      projectId: String(row.project_id),
      taskId: row.task_id == null ? null : String(row.task_id),
      createdAt: toIso(row.created_at) ?? "",
      selection: object(row.snapshot).selection as MemorySelection,
    };
  }

  async listWorkerContexts(projectId: string, limit = 8): Promise<WorkerMemoryContext[]> {
    await this.assertProject(projectId);
    const rows = await this.db.rows<Row>(
      `select i.*, r.workstream_id, r.id as run_id, r.task_id
         from memory_injections i
         join runs r on r.id = i.subject_id and i.subject_kind = 'worker_run'
        where i.project_id = $1
        order by i.created_at desc limit $2`,
      [projectId, clamp(limit, 1, 20)],
    );
    return rows.map((row) => ({
      runId: String(row.run_id),
      workstreamId: String(row.workstream_id),
      projectId: String(row.project_id),
      taskId: row.task_id == null ? null : String(row.task_id),
      createdAt: toIso(row.created_at) ?? "",
      selection: object(row.snapshot).selection as MemorySelection,
    }));
  }

  private async appendMemoryEvent(
    memory: MemoryItem,
    sessionId: string | null,
    type: "memory.created" | "memory.corrected",
    extra: Record<string, unknown> = {},
  ) {
    if (!this.store || !sessionId) return;
    const turn = await this.db.one<Row>(`select conversation_id from chat_turns where id=$1`, [sessionId]);
    const conversationId = turn?.conversation_id ? String(turn.conversation_id) : null;
    if (!conversationId) return;
    const conversation = await this.db.one<Row>(`select kind from planning_conversations where id=$1`, [conversationId]);
    const surface = String(conversation?.kind ?? "") === "breakout" ? "breakout" : "planning";
    await this.store.appendChat({ surface, id: conversationId }, sessionId, type, { memory, ...extra });
    this.store.bus.emit("message", { kind: "planning", projectId: memory.ownerProjectId, conversationId });
  }

  /**
   * The only durable write path. `sessionId` is the PM turn; the unique
   * assessment row makes a retry idempotent and "once per session" a database
   * rule. All claims are sanitised before the transaction starts.
   */
  async assess(input: {
    projectId: string;
    sessionId: string;
    sessionSurface: string;
    assessedBy: string;
    summary: string;
    learnings: MemoryAssessInput["learnings"];
    candidateIds?: string[];
    rejectedCandidateIds?: string[];
  }): Promise<{ assessment: Row; memories: MemoryItem[]; duplicate: boolean }> {
    await this.assertProject(input.projectId);
    const sanitized: Array<SanitizedMemory & { importance: number; supersedesId?: string; sourceRef?: string; candidateId?: string }> = input.learnings.map((learning, index) => {
      try {
        const clean = sanitizeMemoryStatement(learning.statement, learning);
        return { ...clean, importance: learning.importance, supersedesId: learning.supersedesId, sourceRef: learning.sourceRef, candidateId: (learning as { candidateId?: string }).candidateId };
      } catch (err) {
        const reason = err instanceof Error ? err.message : String(err);
        throw new MemoryContentError(`Learning ${index + 1} was not stored: ${reason}`);
      }
    });

    const existing = await this.db.one<Row>(
      `select * from memory_assessments where project_id=$1 and session_surface=$2 and session_id=$3`,
      [input.projectId, input.sessionSurface, input.sessionId],
    );
    if (existing) {
      const memories = await this.db.rows<Row>(
        `select m.*, ${SHARED_COLUMNS} from memories m where m.source_session_id=$2 and m.project_id=$1 order by m.created_at asc`,
        [input.projectId, input.sessionId],
      );
      return { assessment: existing, memories: memories.map((row) => memoryItem(row, input.projectId)), duplicate: true };
    }

    const assessmentId = newId("memassess");
    const written: string[] = [];
    const decisions: Array<Record<string, unknown>> = [];
    const accepted = new Set([...(input.candidateIds ?? [])]);
    await this.db.tx(async (db) => {
      const inserted = await db.one<Row>(
        `insert into memory_assessments(id,project_id,session_surface,session_id,assessed_by,summary,decisions)
         values($1,$2,$3,$4,$5,$6,'[]'::jsonb) on conflict do nothing returning id`,
        [assessmentId, input.projectId, input.sessionSurface, input.sessionId, input.assessedBy, input.summary],
      );
      if (!inserted) return;
      for (const learning of sanitized) {
        let superseded: Row | null = null;
        if (learning.supersedesId) {
          superseded = await db.one<Row>(
            `select * from memories where id=$1 and project_id=$2 and status='active'`,
            [learning.supersedesId, input.projectId],
          );
          if (!superseded) throw new Error(`The memory to supersede (${learning.supersedesId}) is not an active memory in this project.`);
        }
        const id = newId("mem");
        const row = await db.one<Row>(
          `insert into memories(id,project_id,title,statement,tags,importance,status,revision,supersedes_id,source_session_surface,source_session_id,source_ref,author_kind,author_id,assessed_by,assessed_at,search_vector)
           values($1,$2,$3,$4,$5::jsonb,$6,'active',1,$7,$8,$9,$10,'pm','pm',$11,now(),to_tsvector('english',$3 || ' ' || $4 || ' ' || $5::text))
           returning *`,
          [id, input.projectId, learning.title, learning.statement, JSON.stringify(learning.tags), learning.importance, learning.supersedesId ?? null, input.sessionSurface, input.sessionId, learning.sourceRef ?? null, input.assessedBy],
        );
        written.push(id);
        await db.rows(
          `insert into memory_versions(id,memory_id,project_id,revision,title,statement,tags,importance,status,correction_reason,corrected_by)
           values($1,$2,$3,1,$4,$5,$6::jsonb,$7,'active','',$8)`,
          [newId("memver"), id, input.projectId, learning.title, learning.statement, JSON.stringify(learning.tags), learning.importance, input.assessedBy],
        );
        if (superseded) {
          await db.rows(
            `update memories set status='superseded', superseded_by_id=$2, revision=revision+1, updated_at=now() where id=$1`,
            [learning.supersedesId, id],
          );
          await db.rows(
            `insert into memory_versions(id,memory_id,project_id,revision,title,statement,tags,importance,status,correction_reason,corrected_by)
             select $1, id, project_id, revision, title, statement, tags, importance, 'superseded', $2, $3 from memories where id=$4`,
            [newId("memver"), `Superseded by ${id}`, input.assessedBy, learning.supersedesId],
          );
        }
        if (learning.candidateId) accepted.add(learning.candidateId);
        decisions.push({ memoryId: id, supersedesId: learning.supersedesId ?? null, candidateId: learning.candidateId ?? null, statement: learning.statement });
        if (row?.id == null) throw new Error("Could not store the memory");
      }
      for (const candidateId of accepted) {
        const candidate = await db.one<Row>(
          `select id from memory_candidates where id=$1 and project_id=$2 and status='pending'`,
          [candidateId, input.projectId],
        );
        if (!candidate) continue;
        const linked = sanitized.find((learning) => learning.candidateId === candidateId)?.statement;
        const memory = linked
          ? await db.one<Row>(`select id from memories where source_session_id=$1 and statement=$2 order by created_at desc limit 1`, [input.sessionId, linked])
          : null;
        await db.rows(
          `update memory_candidates set status='accepted', memory_id=$2, assessed_by=$3, assessed_at=now() where id=$1`,
          [candidateId, memory?.id ?? null, input.assessedBy],
        );
      }
      for (const candidateId of input.rejectedCandidateIds ?? []) {
        await db.rows(
          `update memory_candidates set status='rejected', assessed_by=$2, assessed_at=now() where id=$1 and project_id=$3 and status='pending'`,
          [candidateId, input.assessedBy, input.projectId],
        );
      }
      await db.rows(`update memory_assessments set decisions=$2::jsonb where id=$1`, [assessmentId, JSON.stringify(decisions)]);
    });

    const assessment = await this.db.one<Row>(`select * from memory_assessments where id=$1`, [assessmentId]);
    if (!assessment) {
      // Another writer inserted the assessment between our check and insert.
      const raced = await this.db.one<Row>(
        `select * from memory_assessments where project_id=$1 and session_surface=$2 and session_id=$3`,
        [input.projectId, input.sessionSurface, input.sessionId],
      );
      return { assessment: raced ?? {}, memories: [], duplicate: true };
    }
    const memories = await this.db.rows<Row>(
      `select m.*, ${SHARED_COLUMNS} from memories m where m.source_session_id=$2 and m.project_id=$1 order by m.created_at asc`,
      [input.projectId, input.sessionId],
    );
    const items = memories.map((row) => memoryItem(row, input.projectId));
    for (const item of items) await this.appendMemoryEvent(item, input.sessionId, "memory.created");
    return { assessment, memories: items, duplicate: false };
  }

  /** A worker's candidate learning. This is not a durable memory write. */
  async proposeCandidate(token: string, input: MemoryCandidateInput): Promise<{ candidate: MemoryCandidate; duplicate: boolean }> {
    const lease = await this.db.one<Row>(
      `select l.run_id, l.status as lease_status, r.*, w.project_id, w.project_task_id
         from leases l
         join runs r on r.id = l.run_id
         join workstreams w on w.id = r.workstream_id
        where l.tool_token = $1 and l.status = 'active' and l.expires_at > now()
        order by l.created_at desc limit 1`,
      [token],
    );
    if (!lease) throw new Error("This run token is invalid or expired");
    if (!["leased", "running"].includes(String(lease.status))) throw new Error("The run has already finished; it cannot propose a learning");
    // A revoked grant stops the next candidate call on an already-running
    // worker; the version pin itself is still enforced by the lease snapshot.
    if (await leaseHasPinnedTools(this.db, String(lease.id))) {
      const access = await checkToolAccess(this.db, {
        leaseId: String(lease.id),
        projectId: String(lease.project_id),
        role: "engineering",
        toolKey: "memory.propose",
      });
      if (!access.ok) throw new Error(access.error ?? "This tool is not available.");
    }
    const clean = sanitizeMemoryStatement(input.statement, input);
    const total = await this.db.one<Row>(`select count(*)::int as n from memory_candidates where run_id=$1`, [String(lease.id)]);
    if (number(total?.n) >= 5) throw new Error("A run can propose at most 5 candidate learnings");
    const hash = createHash("sha256").update(`${clean.statement.toLowerCase()}`).digest("hex");
    const id = newId("memcand");
    await this.db.rows(
      `insert into memory_candidates(id,project_id,session_kind,session_id,task_id,run_id,author_kind,author_id,statement,evidence,tags,content_hash)
       values($1,$2,'worker_run',$3,$4,$3,'worker',$5,$6,$7,$8::jsonb,$9) on conflict (session_kind,session_id,content_hash) do nothing`,
      [id, String(lease.project_id), String(lease.id), lease.project_task_id ?? null, String(lease.adapter ?? "worker"), clean.statement, clean.evidence, JSON.stringify(clean.tags), hash],
    );
    const row = await this.db.one<Row>(
      `select * from memory_candidates where session_kind='worker_run' and session_id=$1 and content_hash=$2`,
      [String(lease.id), hash],
    );
    return { candidate: candidateFromRow(row!), duplicate: String(row?.id) !== id };
  }

  async listCandidates(projectId: string, status = "pending", limit = 20): Promise<MemoryCandidate[]> {
    await this.assertProject(projectId);
    const rows = await this.db.rows<Row>(
      `select * from memory_candidates where project_id=$1 and ($2 = 'all' or status=$2) order by created_at desc limit $3`,
      [projectId, status, clamp(limit, 1, 50)],
    );
    return rows.map(candidateFromRow);
  }

  async correct(
    projectId: string,
    memoryId: string,
    input: MemoryCorrectionInput,
    actor = "local-user",
  ): Promise<MemoryDetail> {
    await this.assertProject(projectId);
    const row = await this.db.one<Row>(`select * from memories where id=$1 and project_id=$2`, [memoryId, projectId]);
    if (!row) throw new Error("Memory not found in this project");
    if (number(row.revision) !== input.expectedRevision) {
      throw new Error("This memory changed since you opened it. Refresh and review the current version before correcting it.");
    }
    const statement = input.statement ?? String(row.statement);
    const title = input.title ?? String(row.title ?? "");
    const tags = input.tags ?? arr<string>(row.tags);
    const clean = sanitizeMemoryStatement(statement, { title, tags });
    const importance = input.importance ?? number(row.importance);
    const retired = input.retire === true;
    const status = retired ? "retired" : String(row.status);
    const revision = number(row.revision) + 1;
    const previousStatement = String(row.statement);
    await this.db.tx(async (db) => {
      const updated = await db.one<Row>(
        `update memories set title=$2, statement=$3, tags=$4::jsonb, importance=$5, status=$6, revision=$7,
                retired_at=case when $6 = 'retired' then now() else retired_at end,
                retired_by=case when $6 = 'retired' then $8 else retired_by end,
                updated_at=now(), search_vector=${MEMORY_SEARCH_VECTOR_SQL}
          where id=$1 and revision=$9
          returning id`,
        [memoryId, clean.title, clean.statement, JSON.stringify(clean.tags), importance, status, revision, actor, input.expectedRevision],
      );
      if (!updated) throw new Error("This memory changed while it was being corrected. Refresh and review the current version.");
      await db.rows(
        `insert into memory_versions(id,memory_id,project_id,revision,title,statement,tags,importance,status,correction_reason,corrected_by)
         values($1,$2,$3,$4,$5,$6,$7::jsonb,$8,$9,$10,$11)`,
        [newId("memver"), memoryId, projectId, revision, clean.title, clean.statement, JSON.stringify(clean.tags), importance, status, input.reason, actor],
      );
      if (retired) {
        await db.rows(`update memories set superseded_by_id = null where id=$1 and status='retired'`, [memoryId]);
      }
    });
    const detail = await this.get(projectId, memoryId);
    await this.appendMemoryEvent(detail, detail.source?.id ?? null, "memory.corrected", {
      kind: "corrected",
      previousStatement,
      reason: input.reason,
    });
    return detail;
  }

  async share(projectId: string, memoryId: string, targetProjectId: string, actor = "local-user"): Promise<MemoryDetail> {
    await this.assertProject(projectId);
    await this.assertProject(targetProjectId);
    if (projectId === targetProjectId) throw new Error("A memory is already visible to its project");
    const row = await this.db.one<Row>(`select id from memories where id=$1 and project_id=$2`, [memoryId, projectId]);
    if (!row) throw new Error("Only the project that owns a memory can share it");
    await this.db.rows(
      `insert into memory_shares(id,memory_id,from_project_id,to_project_id,shared_by)
       values($1,$2,$3,$4,$5) on conflict (memory_id,to_project_id) do nothing`,
      [newId("memshare"), memoryId, projectId, targetProjectId, actor],
    );
    return this.get(projectId, memoryId);
  }

  /** Rebuild the local index for one project. The UI sees `building` until it lands. */
  async startRebuild(projectId: string): Promise<MemoryIndexState> {
    await this.assertProject(projectId);
    await this.ensureIndexState(projectId);
    await this.db.rows(`update memory_index_state set status='building', error=null, updated_at=now() where project_id=$1`, [projectId]);
    if (!this.rebuilding.has(projectId)) {
      this.rebuilding.add(projectId);
      queueMicrotask(() => {
        void this.rebuildNow(projectId)
          .catch(async (err) => {
            await this.db.rows(
              `update memory_index_state set status='unavailable', error=$2, updated_at=now() where project_id=$1`,
              [projectId, err instanceof Error ? err.message : String(err)],
            );
          })
          .finally(() => this.rebuilding.delete(projectId));
      });
    }
    return this.ensureIndexState(projectId);
  }

  async rebuildNow(projectId: string): Promise<MemoryIndexState> {
    await this.assertProject(projectId);
    await this.db.rows(
      `update memories set search_vector=${MEMORY_SEARCH_VECTOR_SQL} where project_id=$1`,
      [projectId],
    );
    await this.db.rows(
      `insert into memory_index_state(project_id,status,indexed_at,error) values($1,'ready',now(),null)
       on conflict (project_id) do update set status='ready', indexed_at=now(), error=null, updated_at=now()`,
      [projectId],
    );
    return this.ensureIndexState(projectId);
  }
}
