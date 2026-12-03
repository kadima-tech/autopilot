import path from "node:path";
import { randomBytes } from "node:crypto";
import {
  AGENT_REPLY_EVENT, leaseChat, projectHarnessAccount, projectHarnessPolicy, SUPERVISOR_ID, VOICE_CHAT_ID,
  type ChatRef, type LeaseToolGrant, type SupervisorOverview, type VoiceVia,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { newId } from "./ids";
import type { EventStore } from "./store";
import { loadHarnessFallbackOrder } from "./app-settings";
import { checkHarnessAccess, harnessAvailability, resolveHarness } from "./chat/harness-resolver";
import { configuredAccounts, rejectedAccounts, usableAccount, withoutRejected, type HarnessAccounts } from "./accounts";
import { spokenTurnFailure, voiceRoute, type VoicePortfolio } from "./voice-fast";
import { profilePayload } from "./harness-profiles";
import { credentialUnavailableReason, leaseCredentialFor } from "./harness-credentials";
import { billChatTurn } from "./credential-broker";
import { HARNESS_SPECS, withFallbackOrder } from "./chat/specs";
import { ActiveTurns, claimTurn, fenceTurn, finishTurn, noteWaiting, queuedTurns, runningTurns, expiredTurns } from "./chat/turn-store";
import type { TurnSource, LeaseFence, LeaseEventMessage, LeaseCompleteMessage, LeaseGrant } from "./chat/turn-source";
import { ChatError, type ChatSendInput } from "./chat/engine";
import { toIso } from "../db";
import { agentStreamRows } from "./chat/agent-stream";
import { effectiveConfiguration } from "./app-settings";
import type { AgentThreads } from "./agent-threads";

type Row = Record<string, any>;
const SURFACES = ["supervisor"] as const;

/** The chats on the supervisor surface: the Head of Product's and the voice agent's. */
export const SUPERVISOR_CHAT_IDS: readonly string[] = [SUPERVISOR_ID, VOICE_CHAT_ID];
export const supervisorRef = (id: string): ChatRef => ({ surface: "supervisor", id });
/**
 * The latest message of a Head of Product turn, for the prompt beside its
 * context file: the user's, or a PM's reply to a question it asked.
 */
export function headOfProductMessage(transcript: Row[]): { message?: string } {
  const latest = transcript.at(-1);
  if (!latest?.text) return {};
  if (latest.type === "user.message") return { message: `The user's message:\n${String(latest.text)}` };
  if (latest.type === AGENT_REPLY_EVENT) return { message: `A reply to a question you asked (from an agent, not the user):\n${String(latest.text)}\n\nCarry on with what you asked it for, and tell the user what it means for them.` };
  return {};
}
export const supervisorBusyMessage = (voice: boolean) =>
  `${voice ? "The voice agent" : "The Head of Product"} is still responding. Wait or stop this turn before sending.`;

/**
 * What the voice chat adds to a supervisor turn, and the tools both of the
 * surface's chats call. Without it a voice message gets the sourced fallback
 * and the Head of Product answers from its context alone.
 */
export interface VoiceTurns {
  /** The tool grants of one chat on the surface; the voice chat's by default. */
  grants(chatId?: string): LeaseToolGrant[];
  /** What a voice turn's agent is given: the instruction, then the message, what it is about and the conversation. */
  objective(turn: Row, transcript: Row[], overview: SupervisorOverview): Promise<string>;
  /** Answer a message without the agent when a fast tier can; otherwise the turn data for the agent's turn. */
  answer(input: ChatSendInput, portfolio: VoicePortfolio): Promise<{ turnId: string } | { escalated: Record<string, unknown> }>;
  /** The overview read for a turn's message, kept for its lease and tool calls. */
  queued(turnId: string, overview: SupervisorOverview): void;
  overview(turnId: string): Promise<SupervisorOverview>;
  ended(turnId: string): void;
}

/** Conversation turns on the supervisor surface, using the shared harness resolver, runner,
 * turn store and lease fence. Both chats work through the grants their lease carries: the
 * Head of Product reads projects and instructs their PMs, the voice agent also acts on
 * the user's spoken confirmation. */
export class SupervisorAgent implements TurnSource {
  readonly surface = "supervisor" as const;
  readonly handles = SURFACES;
  private active = new ActiveTurns();
  private voice: VoiceTurns | null = null;
  /**
   * The Rust server leases, fences, expires and recovers these turns
   * (`AUTOPILOT_WORKER_HUB=rust` with `AUTOPILOT_PLUGIN_HOST=rust`,
   * `supervisor_turns.rs`). A turn queued here is a row it still leases.
   */
  serverOwned = false;
  constructor(private db: Db, private store: EventStore, private overview: () => Promise<SupervisorOverview>, private dataDir: string, private threads?: AgentThreads) {}
  attachVoice(voice: VoiceTurns) { this.voice = voice; }
  get voiceTurns() { return this.voice; }
  activeTotal() { return this.active.size; }
  activeForRuntime(id: string) { return this.active.forRuntime(id); }

  /** `turnData` is what the voice chat's fast tiers recorded before handing the message to the agent. */
  async enqueue(ref: ChatRef, input: ChatSendInput, overview: SupervisorOverview, turnData: Record<string, unknown> = {}): Promise<{turnId: string} | null> {
    const voice = ref.id === VOICE_CHAT_ID;
    if (voice && !this.voice) return null;
    const runtimes = await this.db.rows<Row>(`select name,capabilities from runtimes where status='online' and capabilities->>'supervisorChat'='true'
      and (not $1::boolean or capabilities->>'voiceChat'='true') order by last_seen desc`,[voice]);
    const spec = withFallbackOrder(HARNESS_SPECS.planning, await loadHarnessFallbackOrder(this.db));
    const policy = projectHarnessPolicy(await effectiveConfiguration(this.db, {}));
    const accounts = await configuredAccounts(this.db);
    // The harness and model chosen in the composer (the engine fills in the one kept for this chat).
    const request = { adapter: input.adapter, model: input.model };
    const resolve = (usable: HarnessAccounts) => resolveHarness(spec, policy, request, harnessAvailability(runtimes, usable));
    // A harness whose every account was refused is passed over while another harness can take the turn.
    let resolved = resolve(withoutRejected(accounts, await rejectedAccounts(this.db)));
    if ("error" in resolved) resolved = resolve(accounts);
    // An explicit choice runs as chosen or the send is refused; it is never routed elsewhere.
    if ("error" in resolved && input.adapter) throw new ChatError(resolved.error, 400);
    // Still offer sourced reporting without an online agent. Never pretend the
    // fallback is an AI response, and never send a role to a worker that predates it.
    if ("error" in resolved) return null;
    const { adapter, model } = resolved;
    const profileId = input.profileId ?? null;
    if (profileId) {
      if (input.adapter !== adapter) throw new ChatError("Choose the harness for this account before sending.", 400);
      const access = await checkHarnessAccess(HARNESS_SPECS.planning, policy, { adapter, profileId }, id => profilePayload(this.db, id), accounts);
      if ("error" in access) throw new ChatError(access.error, 400);
    }
    const turnId = newId("sturn");
    const projectIds = overview.projects.map(p=>p.id);
    const events = await this.db.tx(async db => {
      const inserted = await db.one(`insert into chat_turns(id,surface,chat_id,request_key,adapter,model,profile_id,data)
        values($1,'supervisor',$2,$3,$4,$5,$6,$7::jsonb) on conflict do nothing returning id`,
        [turnId,ref.id,input.requestKey,adapter,model??"",profileId,JSON.stringify({projectIds,...(input.voice?{voice:input.voice}:{}),...turnData})]);
      if (!inserted) throw new ChatError(supervisorBusyMessage(voice),409);
      return [await this.store.appendChat(ref,turnId,"user.message",{text:input.text,projectIds,...(input.voice?{origin:input.voice.origin}:{})},{db}),
        // Sent before the agent starts, so the app can say why this message is taking the slow path.
        ...(voice ? [await this.store.appendChat(ref,turnId,"voice.route",{tier:2,...voiceRoute(turnData),projectIds},{db})] : []),
        await this.store.appendChat(ref,turnId,"turn.status",{status:"queued",projectIds},{db})];
    });
    this.store.publishChat(events);
    if (voice) this.voice?.queued(turnId,overview);
    return {turnId};
  }
  async claimNext(runtimeId: string, adapters: string[]): Promise<LeaseGrant | null> {
    if (this.serverOwned) return null;
    const runtime = await this.db.one<Row>(`select capabilities from runtimes where id=$1`,[runtimeId]);
    if (runtime?.capabilities?.supervisorChat !== true) return null;
    for (const turn of await queuedTurns(this.db,SURFACES)) {
      if (!adapters.includes(turn.adapter)) continue;
      const voice = turn.chat_id === VOICE_CHAT_ID ? this.voice : null;
      if (turn.chat_id === VOICE_CHAT_ID && (!voice || runtime.capabilities.voiceChat !== true)) continue;
      // The turn runs on a configured account like every other agent, resolved when it
      // is leased so it follows the accounts as they are now.
      const projectConfiguration = await effectiveConfiguration(this.db, {});
      const policy = projectHarnessPolicy(projectConfiguration);
      const accounts = await configuredAccounts(this.db);
      const account = await checkHarnessAccess(HARNESS_SPECS.planning, policy,
        // An account chosen in the composer is used as chosen; otherwise the app's account for the harness.
        { adapter: turn.adapter, profileId: turn.profile_id ? String(turn.profile_id)
          : usableAccount(projectHarnessAccount(policy, turn.adapter), accounts.get(turn.adapter) ?? [], await rejectedAccounts(this.db)) },
        id => profilePayload(this.db, id), accounts);
      if ("error" in account) { await this.finish(turn.id,"failed","",account.error); continue; }
      const { profile, profileId } = account;
      // A runtime that cannot open the credential leaves the turn for one that can.
      const delivered = await leaseCredentialFor(this.db, runtimeId, profileId);
      if (!delivered.ok) {
        const reason = credentialUnavailableReason(delivered.error);
        await noteWaiting(this.db, turn.id, reason,
          async () => this.store.publishChat([await this.event(turn.id,"turn.status",{status:"queued",waiting:reason})]));
        continue;
      }
      const leaseId = newId("slease");
      // The Head of Product's tools are served by the same service as the voice chat's.
      const grants = voice ? voice.grants() : this.voice?.grants(SUPERVISOR_ID) ?? [];
      const token = grants.length ? randomBytes(32).toString("hex") : null;
      const claimed = await claimTurn(this.db,turn.id,runtimeId,leaseId,{token});
      if (!claimed) continue;
      this.active.set(turn.id,runtimeId);
      try {
        await this.db.rows(`update chat_turns set profile_id=$2 where id=$1`,[turn.id,profileId]);
        const billed = await billChatTurn(this.db, { turnId: turn.id, leaseId, adapter: turn.adapter, profileId,
          profileSettings: profile?.settings, projectConfiguration });
        if (!billed.ok) throw new Error(billed.error);
        const overview = voice ? await voice.overview(turn.id) : await this.overview();
        // Context is resolved fresh at lease time. Historical messages are
        // retained only while every project they concern is still visible.
        const ids = overview.projects.map(p=>p.id);
        if ((turn.data?.projectIds??[]).some((id:string)=>!ids.includes(id))) {
          throw new Error("Project access changed while this question was queued. Ask again.");
        }
        // Every reply to the Head of Product's questions written so far is in what this turn reads.
        await this.threads?.markRead(supervisorRef(String(turn.chat_id)));
        // A streamed draft (`final:false`) is never part of the conversation the next turn reads.
        const transcript = (await this.db.rows<Row>(`select type,payload->>'text' as text,payload->>'origin' as origin from events e
          where e.chat_surface='supervisor' and e.chat_id=$1 and e.type in ('user.message','agent.message','${AGENT_REPLY_EVENT}')
            and coalesce(e.payload->>'final','true')<>'false'
            and not exists(select 1 from jsonb_array_elements_text(e.payload->'projectIds') as scope(id) where not (scope.id=any($2::text[])))
          order by e.seq desc limit 80`,[turn.chat_id,ids])).reverse();
        await this.db.rows(`update chat_turns set data=data||$2::jsonb where id=$1`,[turn.id,JSON.stringify({projectIds:ids})]);
        await this.event(turn.id,"turn.status",{status:"running"});
        return {type:"lease",purpose:"supervisor",runId:turn.id,
          workstreamId:turn.chat_id,leaseId,epoch:claimed.epoch,adapter:turn.adapter,model:turn.model,
          resumeSessionId:null,profile,credential:billed.billing.mode==="subscription"?null:delivered.credential,
          billing:billed.billing,...(billed.broker?{broker:billed.broker}:{}),
          ...(voice&&token
            ? {chat:leaseChat("supervisor",{voice:true,toolGrants:voice.grants()}),tools:{openChangeUrl:null,imageUrl:"",token},
               task:{title:"Voice",risk:"low" as const,objective:await voice.objective(turn,transcript,overview)}}
            : {chat:leaseChat("supervisor",grants.length?{toolGrants:grants}:{}),tools:token?{openChangeUrl:null,imageUrl:"",token}:null,
               task:{title:"Head of Product",risk:"low" as const,objective:JSON.stringify({portfolio:overview,transcript:transcript.map(({type,text})=>({type,text}))}),
                 // The portfolio goes to a file; what the user just asked is in the prompt itself.
                 ...headOfProductMessage(transcript)}}),
          workspace:{path:path.resolve(this.dataDir,"supervisor",turn.id),branch:"",baseBranch:"",baseRef:"",repoPath:""}};
      } catch(error) { await this.finish(turn.id,"failed","",String(error)); throw error; }
    }
    return null;
  }
  private async event(turnId: string, type: string, payload: Record<string,unknown>) {
    const turn = await this.db.one<Row>(`select chat_id,data from chat_turns where id=$1 and surface='supervisor'`,[turnId]);
    return this.store.appendChat(supervisorRef(String(turn?.chat_id??SUPERVISOR_ID)),turnId,type,{...payload,projectIds:turn?.data?.projectIds??[]});
  }
  async onHeartbeat(runtime: string, message: LeaseFence) { await fenceTurn(this.db,SURFACES,runtime,message); }
  async onEvent(runtime: string, message: LeaseEventMessage) {
    const turn = await fenceTurn(this.db,SURFACES,runtime,message);
    const { type, payload } = message.event;
    const text = payload && typeof payload === "object" ? (payload as { text?: unknown }).text : undefined;
    // The Head of Product's answer is published only at completion, after scope is
    // rechecked. Speech has to start before that, so a voice draft goes out as it grows.
    if (turn.chat_id === VOICE_CHAT_ID && type === "agent.message" && typeof text === "string" && text) {
      await this.event(turn.id,"agent.message",{text:text.slice(0,100000),final:false});
    }
    for (const row of agentStreamRows(type,payload)) await this.event(turn.id,row.type,row.payload);
  }
  async onComplete(runtime: string, message: LeaseCompleteMessage) {
    const turn = await fenceTurn(this.db,SURFACES,runtime,message);
    // Only the ids matter here; the overview's reports are not worth reading again.
    const visible = (await this.db.rows<Row>(`select id from projects`)).map(p=>String(p.id));
    if ((turn.data?.projectIds??[]).some((id:string)=>!visible.includes(id))) {
      await this.finish(turn.id,"failed","","Project access changed while this answer was prepared. Ask again for a current report.");
    } else await this.finish(turn.id,message.status,message.summary??"",message.error);
    return supervisorRef(String(turn.chat_id));
  }
  private async finish(id: string, status: "completed"|"failed"|"cancelled", summary: string, error?: string) {
    const turn = await finishTurn(this.db,id,status,{summary:summary||null,error:error??null});
    this.active.delete(id);
    this.voice?.ended(id);
    if (!turn) return;
    let via: VoiceVia | null = null;
    if (turn.chat_id === VOICE_CHAT_ID && status !== "cancelled") {
      const agent = Date.parse(toIso(turn.finished_at)!) - Date.parse(toIso(turn.created_at)!);
      via = { tier: 2, ms: Math.max(0, Math.round(Number(turn.data?.timings?.fast ?? 0) + agent)), ...voiceRoute(turn.data) };
      await this.db.rows(`update chat_turns set data=jsonb_set(data,'{timings}',coalesce(data->'timings','{}'::jsonb)||$2::jsonb) where id=$1`,
        [id, JSON.stringify({ agent, total: via.ms })]);
    }
    // A failed voice turn whose cause the user can act on says so itself, in place of the app's generic line.
    const said = status === "completed" ? summary : status === "failed" && via ? spokenTurnFailure(String(turn.adapter), error) : null;
    if (said) await this.event(id,"agent.message",{text:said,final:true,...(via?{via}:{})});
    await this.event(id,"turn.status",{status,error:error??null});
    // A PM's reply that arrived while this turn ran starts the next one.
    await this.threads?.wake(supervisorRef(String(turn.chat_id)));
  }
  /**
   * Start a Head of Product turn for the PMs' replies it has not read, unless
   * one is running. It runs on the harness of its latest turn and starts from
   * no message of the user's; the replies are in what it reads.
   */
  async continueWithReplies(ref: ChatRef) {
    if (ref.id !== SUPERVISOR_ID || !this.threads) return;
    const reply = await this.threads.unread(ref);
    if (!reply) return;
    const latest = await this.db.one<Row>(`select adapter,model,profile_id from chat_turns where surface='supervisor' and chat_id=$1 order by created_at desc, id desc limit 1`,[ref.id]);
    if (!latest) return;
    const projectIds = (await this.overview()).projects.map(p=>p.id);
    const turnId = newId("sturn");
    const events = await this.db.tx(async db => {
      // The partial unique index refuses a second live turn: a running one reads the reply when it ends.
      const inserted = await db.one(`insert into chat_turns(id,surface,chat_id,request_key,adapter,model,profile_id,data)
        values($1,'supervisor',$2,$3,$4,$5,$6,$7::jsonb) on conflict do nothing returning id`,
        [turnId,ref.id,`agent-reply:${reply}`,latest.adapter,latest.model??"",latest.profile_id??null,JSON.stringify({projectIds,continuation:"agent_reply"})]);
      if (!inserted) return [];
      return [await this.store.appendChat(ref,turnId,"turn.status",{status:"queued",projectIds},{db})];
    });
    this.store.publishChat(events);
  }
  async cancel(id: string) {
    const turn = await this.db.one<Row>(`select runtime_id from chat_turns where id=$1 and surface='supervisor' and status in ('queued','running')`,[id]);
    if (!turn) return null;
    await this.finish(id,"cancelled","","Stopped by user");
    return {runtimeId:turn.runtime_id??null,released:true};
  }
  async recover() {
    if (this.serverOwned) return 0;
    const turns = await runningTurns(this.db,SURFACES);
    for (const t of turns) await this.finish(t.id,"failed","","The platform restarted while the supervisor was responding. Ask again.");
    return turns.length;
  }
  async expire() {
    if (this.serverOwned) return [];
    const turns = await expiredTurns(this.db,SURFACES);
    for (const t of turns) await this.finish(t.id,"failed","","Supervisor runtime stopped heartbeating. Ask again.");
    return turns.map(t=>({runtimeId:String(t.runtime_id),ref:supervisorRef(String(t.chat_id))}));
  }
}
