/**
 * Agent threads: one agent asks another a question and gets its reply, in a
 * sub-thread kept apart from both agents' conversations with the user
 * (`packages/contracts/src/agent-threads.ts`).
 *
 * A thread joins one asking chat to one answering agent: the Head of
 * Product's chat and a project's PM, or a PM conversation and a workstream's
 * worker. Each question is an exchange. The question goes to where the
 * answerer works (the PM's hidden thread conversation, or a read-only
 * follow-up run in the workstream); the answer comes back as an
 * `agent.reply` row in the asking chat, and a turn of the asking agent starts
 * for it when none is running. Each main conversation gets one
 * `agent.thread` line per exchange and nothing more; the line's view carries
 * the thread, which the app shows only when the user opens it.
 *
 * Nothing here approves, starts or changes work by itself: a worker's answer
 * is an ordinary follow-up run under its ticket's approval rules, and a PM
 * answering in a thread can only read and ask (planning.ts).
 */

import {
  AGENT_REPLY_EVENT,
  AGENT_THREAD_EVENT,
  type AgentAuthor,
  type AgentExchangeStatus,
  type AgentPartyKind,
  type AgentThreadMessage,
  type AgentThreadView,
  type ChatEntry,
  type ChatRef,
  type StoredEvent,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { newId } from "./ids";
import type { EventStore, StreamMessage } from "./store";
import { ChatError } from "./chat/engine";

type Row = Record<string, any>;

/** The Head of Product, as the PMs it asks and the app name it. */
export const HEAD_OF_PRODUCT_NAME = "Head of Product";
/** The prefix on a PM turn the Head of Product queued; such a message is the Head of Product's, not the user's. */
export const HEAD_OF_PRODUCT_REQUEST_PREFIX = "supervisor:";
/** A project's PM as another agent names it. */
export const pmName = (projectName: string) => `${projectName} PM`;
/** A workstream's worker as the PM names it. */
export const workerName = (title: string) => `Worker: ${title}`;

/** The author a message the Head of Product queued for a PM carries. */
export function headOfProductAuthor(requestKey: string | undefined): AgentAuthor | null {
  return requestKey?.startsWith(HEAD_OF_PRODUCT_REQUEST_PREFIX) ? { kind: "agent", role: "head_of_product", name: HEAD_OF_PRODUCT_NAME } : null;
}

/** What a worker is told before a PM's question, so it answers without taking it as work. */
export const WORKER_QUESTION_NOTE =
  "Autopilot: the project manager (an agent, not the user) asks you a question in an agent-to-agent thread. Answer it from the work you have already done. Do not change files, commit or open a change request for it. Your final message is sent back to the project manager as your answer.";

/** One line of a stored thread row. */
export interface ThreadRow {
  id: string;
  project_id: string;
  asker_kind: "head_of_product" | "pm";
  asker_surface: ChatRef["surface"];
  asker_chat_id: string;
  asker_name: string;
  answerer_kind: "pm" | "workstream";
  answerer_id: string;
  answerer_surface: ChatRef["surface"];
  answerer_chat_id: string;
  answerer_name: string;
}

export interface ExchangeRow {
  id: string;
  thread_id: string;
  question: string;
  status: AgentExchangeStatus;
  answer: string | null;
  error: string | null;
  answer_turn_id: string | null;
  asked_turn_id: string | null;
  created_at: unknown;
  answered_at: unknown;
}

/** The two agents of a thread and the project it belongs to. */
export interface AgentThreadSpec {
  projectId: string;
  asker: { kind: "head_of_product" | "pm"; ref: ChatRef; name: string };
  answerer: { kind: "pm" | "workstream"; id: string; name: string };
}

/** How the answering side takes a question. */
export interface AgentAnswerer {
  /** The chat the answerer answers in, made when the thread is first opened. */
  chat(spec: AgentThreadSpec): Promise<ChatRef>;
  /** Hand the question over. Null when the answerer is busy: the question waits for `answererFree`. */
  send(thread: ThreadRow, exchange: ExchangeRow): Promise<{ turnId: string | null } | null>;
  /**
   * The answerer's main conversation, which gets the exchange's one line
   * beside the asker's. Null when the question itself is that line, as in a
   * workstream.
   */
  mainChat(thread: ThreadRow): Promise<ChatRef | null>;
}

/** Start a turn of the asking agent for the replies it has not read yet. Does nothing while it is busy. */
export type AgentWaker = (ref: ChatRef) => Promise<void>;

/** How the question appears to the agent that asked, once answered: it reads it as `agent.reply`. */
function replyText(thread: ThreadRow, exchange: ExchangeRow, ok: boolean, text: string): string {
  const question = exchange.question.length > 300 ? `${exchange.question.slice(0, 299)}…` : exchange.question;
  return ok
    ? `${thread.answerer_name} replied to your question "${question}":\n\n${text}`
    : `${thread.answerer_name} could not answer your question "${question}": ${text}`;
}

const OPEN: AgentExchangeStatus[] = ["waiting", "asked"];
/** Run events that end the run a worker answers in. */
const RUN_ENDS = new Set(["run.completed", "run.failed", "run.cancelled"]);

export class AgentThreads {
  private answerers = new Map<string, AgentAnswerer>();
  private wakers = new Map<string, AgentWaker>();
  private queue: Promise<unknown> = Promise.resolve();
  private listener: ((message: StreamMessage) => void) | null = null;

  constructor(private db: Db, private store: EventStore) {}

  attachAnswerer(kind: "pm" | "workstream", answerer: AgentAnswerer) {
    this.answerers.set(kind, answerer);
  }

  attachWaker(surface: ChatRef["surface"], waker: AgentWaker) {
    this.wakers.set(surface, waker);
  }

  /** Answer workstream questions as their runs end, from the store's bus. */
  start() {
    if (this.listener) return;
    this.listener = (message) => {
      if (message.kind !== "event" || !RUN_ENDS.has(message.event.type)) return;
      const event = message.event;
      void this.serial(() => this.runEnded(event)).catch((error) => console.error("[agent-threads] could not record a worker's answer", event.seq, error));
    };
    this.store.bus.on("message", this.listener);
  }

  stop() {
    if (this.listener) this.store.bus.off("message", this.listener);
    this.listener = null;
  }

  /** Wait for every queued answer; used by tests. */
  idle(): Promise<void> {
    return this.serial(async () => undefined);
  }

  private serial<T>(work: () => Promise<T>): Promise<T> {
    const next = this.queue.then(work, work);
    this.queue = next.catch(() => undefined);
    return next;
  }

  private answerer(kind: string): AgentAnswerer {
    const answerer = this.answerers.get(kind);
    if (!answerer) throw new ChatError(`No agent answers ${kind} questions here`, 400);
    return answerer;
  }

  /**
   * Ask a question. One question per thread is open at a time; a retry with
   * the same request key returns the exchange it already opened.
   */
  async ask(spec: AgentThreadSpec, input: { question: string; requestKey: string; turnId: string | null }) {
    const thread = await this.thread(spec);
    const existing = await this.db.one<Row>(`select id,status from agent_exchanges where thread_id=$1 and request_key=$2`, [thread.id, input.requestKey]);
    if (existing) return { threadId: thread.id, exchangeId: String(existing.id), status: existing.status as AgentExchangeStatus, duplicate: true };
    const open = await this.db.one<Row>(`select id from agent_exchanges where thread_id=$1 and status=any($2::text[]) limit 1`, [thread.id, OPEN]);
    if (open) {
      throw new ChatError(`${thread.answerer_name} has not answered your earlier question yet. Its reply comes to you when it does; ask again after that.`, 409);
    }
    const exchangeId = newId("aex");
    await this.db.rows(
      `insert into agent_exchanges(id,thread_id,request_key,asked_turn_id,question) values($1,$2,$3,$4,$5)`,
      [exchangeId, thread.id, input.requestKey, input.turnId, input.question],
    );
    await this.db.rows(`update agent_threads set updated_at=now() where id=$1`, [thread.id]);
    // One line in each main conversation, naming the exchange and nothing it says.
    await this.line(this.askerRef(thread), thread, exchangeId);
    const main = await this.answerer(thread.answerer_kind).mainChat(thread);
    if (main) await this.line(main, thread, exchangeId, thread.answerer_kind === "pm" ? thread.answerer_id : thread.project_id);
    await this.deliver(exchangeId);
    const status = (await this.exchange(exchangeId))!.status;
    return { threadId: thread.id, exchangeId, status, duplicate: false };
  }

  /** Hand every waiting question of this answerer over, oldest first, until it is busy. */
  async answererFree(ref: ChatRef) {
    const waiting = await this.db.rows<Row>(
      `select e.id from agent_exchanges e join agent_threads t on t.id=e.thread_id
        where t.answerer_surface=$1 and t.answerer_chat_id=$2 and e.status='waiting' order by e.created_at, e.id`,
      [ref.surface, ref.id],
    );
    for (const row of waiting) {
      await this.deliver(String(row.id));
      if ((await this.exchange(String(row.id)))?.status === "waiting") return;
    }
  }

  /**
   * A PM turn in a thread conversation ended: its final message answers the
   * open question, unless it asked a worker first and waits for that reply.
   */
  async answerFromTurn(ref: ChatRef, turnId: string, outcome: { ok: boolean; text: string; error: string | null }) {
    const open = await this.db.one<Row>(
      `select e.id from agent_exchanges e join agent_threads t on t.id=e.thread_id
        where t.answerer_surface=$1 and t.answerer_chat_id=$2 and e.status='asked' order by e.created_at limit 1`,
      [ref.surface, ref.id],
    );
    if (!open) return;
    if (outcome.ok && (await this.waitingOnOthers(ref))) return;
    await this.db.rows(`update agent_exchanges set answer_turn_id=$2 where id=$1`, [open.id, turnId]);
    const text = outcome.text.trim();
    await this.answered(String(open.id), outcome.ok && text ? { ok: true, text } : { ok: false, text: outcome.error || text || "Its turn ended without an answer." });
  }

  /** The asking chat still waits on a reply of its own. */
  private async waitingOnOthers(ref: ChatRef): Promise<boolean> {
    return Boolean(await this.db.one(
      `select 1 as ok from agent_exchanges e join agent_threads t on t.id=e.thread_id
        where t.asker_surface=$1 and t.asker_chat_id=$2 and e.status=any($3::text[]) limit 1`,
      [ref.surface, ref.id, OPEN],
    ));
  }

  /** A workstream run ended: the answer of the question it was started for. Then the next waiting question goes. */
  private async runEnded(event: StoredEvent) {
    const runId = event.runId ?? (typeof event.payload.runId === "string" ? event.payload.runId : null);
    if (!runId || !event.workstreamId) return;
    const ref: ChatRef = { surface: "workstream", id: event.workstreamId };
    // The run started for the question, or (when it had to queue behind
    // another) the first run that started after it was asked.
    const open = await this.db.one<Row>(
      `select e.id from agent_exchanges e join agent_threads t on t.id=e.thread_id
        where t.answerer_kind='workstream' and t.answerer_chat_id=$1 and e.status='asked'
          and (e.answer_turn_id=$2 or (e.answer_turn_id is null and exists(select 1 from runs r where r.id=$2 and r.created_at>=e.created_at)))
        order by e.created_at limit 1`,
      [ref.id, runId],
    );
    if (open) {
      await this.db.rows(`update agent_exchanges set answer_turn_id=$2 where id=$1`, [open.id, runId]);
      const reply = await this.db.one<Row>(
        `select payload->>'text' as text from events where chat_surface='workstream' and chat_id=$1 and turn_id=$2 and type='agent.message' order by seq desc limit 1`,
        [ref.id, runId],
      );
      const text = String(reply?.text ?? "").trim();
      const completed = event.type === "run.completed" && text;
      await this.answered(String(open.id), completed
        ? { ok: true, text }
        : { ok: false, text: event.type === "run.cancelled" ? "Its run was stopped before it answered." : String(event.payload.error ?? "") || "Its run ended without an answer." });
    }
    await this.answererFree(ref);
  }

  /** Record the answer, hand it to the asking agent and wake it. */
  private async answered(exchangeId: string, outcome: { ok: boolean; text: string }) {
    const exchange = await this.db.one<ExchangeRow>(
      `update agent_exchanges set status=$2,answer=$3,error=$4,answered_at=now() where id=$1 and status=any($5::text[]) returning *`,
      [exchangeId, outcome.ok ? "answered" : "failed", outcome.ok ? outcome.text : null, outcome.ok ? null : outcome.text, OPEN],
    );
    if (!exchange) return;
    const thread = (await this.threadRow(exchange.thread_id))!;
    await this.db.rows(`update agent_threads set updated_at=now() where id=$1`, [thread.id]);
    const asker = this.askerRef(thread);
    await this.store.appendChat(asker, null, AGENT_REPLY_EVENT, {
      threadId: thread.id, exchangeId, ok: outcome.ok, from: thread.answerer_name,
      text: replyText(thread, exchange, outcome.ok, outcome.text), projectIds: [thread.project_id],
    });
    const main = await this.answerer(thread.answerer_kind).mainChat(thread);
    for (const ref of [main, { surface: thread.answerer_surface, id: thread.answerer_chat_id }]) if (ref) this.hint(ref);
    await this.wake(asker);
  }

  /** Start the asking agent's turn for replies it has not read, when it is free. */
  async wake(ref: ChatRef) {
    const waker = this.wakers.get(ref.surface);
    if (!waker || !(await this.unread(ref))) return;
    await waker(ref).catch((error) => console.error("[agent-threads] could not start a turn for a reply", ref, error));
  }

  /** The newest reply the asking chat has not read yet, if any. */
  async unread(ref: ChatRef): Promise<string | null> {
    const row = await this.db.one<Row>(
      `select e.id from agent_exchanges e join agent_threads t on t.id=e.thread_id
        where t.asker_surface=$1 and t.asker_chat_id=$2 and e.status in ('answered','failed') and e.delivered_at is null
        order by e.answered_at desc limit 1`,
      [ref.surface, ref.id],
    );
    return row ? String(row.id) : null;
  }

  /** A turn of the asking chat starts: every reply written so far is in what it reads. */
  async markRead(ref: ChatRef) {
    await this.db.rows(
      `update agent_exchanges e set delivered_at=now() from agent_threads t
        where t.id=e.thread_id and t.asker_surface=$1 and t.asker_chat_id=$2 and e.status in ('answered','failed') and e.delivered_at is null`,
      [ref.surface, ref.id],
    );
  }

  /** The `agent.thread` entries of a projected page, filled with their thread; a line whose thread is gone is dropped. */
  async withThreads(entries: ChatEntry[]): Promise<ChatEntry[]> {
    const views = new Map<string, AgentThreadView | null>();
    const out: ChatEntry[] = [];
    for (const entry of entries) {
      if (entry.widget?.type !== "agent.thread") {
        out.push(entry);
        continue;
      }
      const data = entry.widget.data as { threadId?: unknown; exchangeId?: unknown };
      const key = `${String(data.threadId)}:${String(data.exchangeId)}`;
      if (!views.has(key)) views.set(key, await this.view(String(data.threadId), String(data.exchangeId)));
      const view = views.get(key);
      if (view) out.push({ ...entry, widget: { type: "agent.thread", data: view } });
    }
    return out;
  }

  /** One exchange's line with the whole thread behind it. */
  async view(threadId: string, exchangeId: string): Promise<AgentThreadView | null> {
    const thread = await this.threadRow(threadId);
    if (!thread) return null;
    const exchanges = await this.db.rows<ExchangeRow>(`select * from agent_exchanges where thread_id=$1 order by created_at, id`, [threadId]);
    const current = exchanges.find((exchange) => exchange.id === exchangeId);
    if (!current) return null;
    const asker = { kind: thread.asker_kind as AgentPartyKind, name: thread.asker_name };
    const answerer = { kind: thread.answerer_kind as AgentPartyKind, name: thread.answerer_name };
    const messages: AgentThreadMessage[] = [];
    for (const exchange of exchanges) {
      messages.push({ exchangeId: exchange.id, role: "question", from: asker, text: exchange.question, at: toIso(exchange.created_at)!, failed: false });
      if (exchange.status === "answered" || exchange.status === "failed") {
        messages.push({
          exchangeId: exchange.id, role: "reply", from: answerer, at: toIso(exchange.answered_at)!,
          text: exchange.status === "answered" ? String(exchange.answer ?? "") : String(exchange.error ?? ""), failed: exchange.status === "failed",
        });
      }
    }
    return { threadId, exchangeId, asker, answerer, status: current.status, messages };
  }

  /**
   * A workstream's questions and the runs that answer them, so its
   * transcript shows each question as one line and none of its answer.
   */
  async workstreamThreads(workstreamId: string): Promise<{ answerRuns: Set<string>; answerTasks: Set<string> }> {
    const rows = await this.db.rows<Row>(
      `select e.answer_turn_id,r.task_id from agent_exchanges e join agent_threads t on t.id=e.thread_id
        left join runs r on r.id=e.answer_turn_id
        where t.answerer_kind='workstream' and t.answerer_chat_id=$1 and e.answer_turn_id is not null`,
      [workstreamId],
    );
    return {
      answerRuns: new Set(rows.map((row) => String(row.answer_turn_id))),
      // The follow-up's task row has no run of its own: it is matched by its task.
      answerTasks: new Set(rows.flatMap((row) => (row.task_id ? [String(row.task_id)] : []))),
    };
  }

  private async deliver(exchangeId: string) {
    const exchange = await this.exchange(exchangeId);
    if (!exchange || exchange.status !== "waiting") return;
    const thread = (await this.threadRow(exchange.thread_id))!;
    let sent: { turnId: string | null } | null;
    try {
      sent = await this.answerer(thread.answerer_kind).send(thread, exchange);
    } catch (error) {
      await this.answered(exchangeId, { ok: false, text: error instanceof Error ? error.message : String(error) });
      return;
    }
    if (!sent) return;
    await this.db.rows(`update agent_exchanges set status='asked',answer_turn_id=$2 where id=$1 and status='waiting'`, [exchangeId, sent.turnId]);
    const main = await this.answerer(thread.answerer_kind).mainChat(thread);
    for (const ref of [this.askerRef(thread), main]) if (ref) this.hint(ref);
  }

  private async thread(spec: AgentThreadSpec): Promise<ThreadRow> {
    const find = () => this.db.one<ThreadRow>(
      `select * from agent_threads where asker_surface=$1 and asker_chat_id=$2 and answerer_kind=$3 and answerer_id=$4`,
      [spec.asker.ref.surface, spec.asker.ref.id, spec.answerer.kind, spec.answerer.id],
    );
    const found = await find();
    if (found) {
      // Names follow renames: the next exchange shows the project or workstream as it is called now.
      if (found.asker_name !== spec.asker.name || found.answerer_name !== spec.answerer.name) {
        await this.db.rows(`update agent_threads set asker_name=$2,answerer_name=$3 where id=$1`, [found.id, spec.asker.name, spec.answerer.name]);
        return { ...found, asker_name: spec.asker.name, answerer_name: spec.answerer.name };
      }
      return found;
    }
    const chat = await this.answerer(spec.answerer.kind).chat(spec);
    await this.db.rows(
      `insert into agent_threads(id,project_id,asker_kind,asker_surface,asker_chat_id,asker_name,answerer_kind,answerer_id,answerer_surface,answerer_chat_id,answerer_name)
       values($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) on conflict do nothing`,
      [newId("athread"), spec.projectId, spec.asker.kind, spec.asker.ref.surface, spec.asker.ref.id, spec.asker.name,
        spec.answerer.kind, spec.answerer.id, chat.surface, chat.id, spec.answerer.name],
    );
    return (await find())!;
  }

  private threadRow(id: string) {
    return this.db.one<ThreadRow>(`select * from agent_threads where id=$1`, [id]);
  }

  private exchange(id: string) {
    return this.db.one<ExchangeRow>(`select * from agent_exchanges where id=$1`, [id]);
  }

  private askerRef(thread: ThreadRow): ChatRef {
    return { surface: thread.asker_surface, id: thread.asker_chat_id };
  }

  /** `projectId` is the project the chat belongs to; a PM asking another project's PM crosses two. */
  private async line(ref: ChatRef, thread: ThreadRow, exchangeId: string, projectId = thread.project_id) {
    await this.store.appendChat(ref, null, AGENT_THREAD_EVENT, { threadId: thread.id, exchangeId, projectIds: [projectId] });
  }

  /** A line's state changed without a row of its own: its chat refetches. */
  private hint(ref: ChatRef) {
    this.store.bus.emit("message", { kind: "chat", surface: ref.surface, id: ref.id } satisfies StreamMessage);
  }
}
