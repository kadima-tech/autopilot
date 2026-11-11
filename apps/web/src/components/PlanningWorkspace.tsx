import { useCallback, useEffect, useLayoutEffect, useReducer, useRef, useState, type FormEvent, type KeyboardEvent } from "react";
import type { NoteRefinementSession, PlanningAction, PlanningBreakout, PlanningConversation, PlanningDetail, PlanningEvent, PlanningFocus, PlanningSettings, PlanningPlan, ProjectTaskSummary, ProjectTaskView } from "@autopilot/contracts";
import { PROJECT_NOTE_STATUS_LABELS, projectHarnessPolicy, HARNESS_DEFAULT_MODEL } from "@autopilot/contracts";
import { catalogForAdapter, modelSupport } from "../lib/models";
import { readyHarnesses, store, type UiState } from "../lib/store";
import { initialPlanningPanel, planningPanelReducer, planningRequest, planningHistoryEntry, planningConversationEntries, isActivePlanningWorker, isLivePlanningAction } from "../lib/planning";
import { handlePlanningComposerKey, sendPlanningReply } from "../lib/planningComposer";
import { relativeTime } from "../lib/api";
import { noteQuote } from "../lib/notes";
import { Markdown } from "./Markdown";
import { NotesWorkspace } from "./NotesWorkspace";
import { PaneResizer } from "./PaneResizer";
import { ProjectTaskBoard } from "./ProjectTaskBoard";
import { ImageGallery } from "./ImageGallery";
import { ModelPicker } from "./ModelPicker";
import * as I from "./icons";

const policyLabels: Record<PlanningSettings["autonomy"], string> = { review: "Review changes", board: "Manage board", delegate: "Delegate within limits" };
const statusLabels: Record<string,string> = { backlog:"Backlog",planned:"Planned",in_progress:"In Progress",in_review:"In Review",done:"Done",cancelled:"Cancelled" };

/**
 * The design decision a proposal carries. It is shown before approval so the
 * user decides on the ticket and its design pass in one gesture; older pending
 * proposals without a recorded decision simply render nothing.
 */
function designDecisionForAction(action: PlanningAction["action"]): { decision: "required" | "not_required"; reason: string } | null {
  if (action.kind !== "create_task" && action.kind !== "update_task" && action.kind !== "refine_note") return null;
  if (!action.designDecision) return null;
  return { decision: action.designDecision, reason: action.designReason ?? "" };
}

function DesignDecisionBadge({ action }: { action: PlanningAction["action"] }) {
  const decision = designDecisionForAction(action);
  if (!decision) return null;
  return <p className="design-decision" data-design-decision={decision.decision}>
    <strong>Design:</strong> {decision.decision === "required" ? "Required" : "Not required"} — {decision.reason}
  </p>;
}
const conversationBase = (id: string) => `/api/planning/conversations/${encodeURIComponent(id)}`;
type PlanningTab = "conversation" | "decisions" | "history" | "breakouts" | "notes";
const PLANNING_TABS: Array<{ value: PlanningTab; label: string }> = [
  { value: "conversation", label: "Conversation" },
  { value: "decisions", label: "Decisions" },
  { value: "history", label: "History" },
  { value: "breakouts", label: "Breakouts" },
  { value: "notes", label: "Notes" },
];

export function PlanningWorkspace({ state }: { state: UiState }) {
  const projectId = state.projectId !== "all" ? state.projectId : state.boardFilters.projectIds.length === 1 ? state.boardFilters.projectIds[0] : null;
  const [allBoard,setAllBoard] = useState(false);
  if (!projectId) return allBoard ? <div className="planning-board-expanded"><button className="btn tiny" onClick={()=>setAllBoard(false)}>← Project manager</button><ProjectTaskBoard state={state}/></div> : <section className="planning-project-picker"><I.IconChat size={26}/><h2>Plan with your project manager</h2><p>Choose a project to discuss priorities, organize tasks, and coordinate workers.</p><div>{state.projects.map(p=><button key={p.id} className="btn" onClick={()=>store.set({projectId:p.id})}>{p.name}<I.IconChevronRight size={12}/></button>)}</div><button className="btn tiny" onClick={()=>setAllBoard(true)}>Open all-projects board</button></section>;
  return <PlanningProject key={projectId} projectId={projectId} state={state}/>;
}

function PlanningProject({ projectId, state }: { projectId: string; state: UiState }) {
  const project=state.projects.find(p=>p.id===projectId);
  const [conversations,setConversations]=useState<PlanningConversation[]>([]);
  const [breakouts,setBreakouts]=useState<PlanningBreakout[]>([]);
  const [selected,setSelected]=useState<string|null>(null);
  const [detail,setDetail]=useState<PlanningDetail|null>(null);
  const [projectPlan,setProjectPlan]=useState<PlanningPlan|null>(null);
  const [projectSettings,setProjectSettings]=useState<PlanningSettings|null>(null);
  const [notesCount,setNotesCount]=useState<number|null>(null);
  const [error,setError]=useState<string|null>(null);
  const [busy,setBusy]=useState(false);
  // Drafts are per conversation: switching into a breakout and back must not
  // throw away the message the user had started in either thread.
  const [drafts,setDrafts]=useState<Record<string,string>>({});
  const draftKey=selected??"new";
  const draft=drafts[draftKey]??"";
  const setDraft=(value:string)=>setDrafts(current=>({...current,[draftKey]:value}));
  const [history,setHistory]=useState(false);
  const [newTitle,setNewTitle]=useState<string|null>(null);
  const [newBreakout,setNewBreakout]=useState<{title:string;problem:string}|null>(null);
  const [returnOpen,setReturnOpen]=useState(false);
  const [settingsOpen,setSettingsOpen]=useState(false);
  // A per-message choice, so a failed model can be swapped without rewriting
  // the project setting. Null means the next turn follows project settings.
  const [runChoice,setRunChoice]=useState<{adapter:string;model:string}|null>(null);
  const [before,setBefore]=useState<number|undefined>();
  const [tab,setTab]=useState<PlanningTab>(state.planningTab ?? "conversation");
  const [panel,dispatch]=useReducer(planningPanelReducer,initialPlanningPanel);
  const [expandedBoard,setExpandedBoard]=useState(false);
  const [width,setWidth]=useState(()=>{try{return Math.max(280,Math.min(600,Number(localStorage.getItem("autopilot.planning-context-width"))||360));}catch{return 360;}});
  const [bodyWidth,setBodyWidth]=useState(1100);
  const body=useRef<HTMLDivElement>(null);
  const transcript=useRef<HTMLDivElement>(null);
  // The board replaces the transcript in the same component, so the draft
  // survives for free. Scroll position lives on the DOM node that unmounts, so
  // remember it before opening and put it back when the chat returns.
  const conversationScroll=useRef(0);
  const transcriptPinned=useRef(true);
  const requestKey=useRef<string|null>(null);
  const sending=useRef(false);
  const selectedRef=useRef(selected); selectedRef.current=selected;
  const active=detail?.turn ? ["queued","running"].includes(detail.turn.status) : false;
  const externalSurface=detail?.conversation.kind==="mcp";
  const tasks=state.projectTasks.filter(t=>t.projectId===projectId);
  const workers=state.workstreams.filter(w=>w.projectId===projectId&&isActivePlanningWorker(w));

  // The store carries tab/note selection so a ticket's "From note" backlink can
  // set them while this workspace is (re)mounting.
  useEffect(()=>{ if(state.planningTab && state.planningTab!==tab) setTab(state.planningTab); },[state.planningTab,projectId]);
  useEffect(()=>{ if(state.planningTab!==tab) store.set({planningTab:tab}); },[tab,state.planningTab]);
  // The requested note is a one-shot navigation signal; selecting another note
  // afterwards must not be undone by a later remount of this tab.
  useEffect(()=>{ if(state.planningNoteId) store.set({planningNoteId:null}); },[state.planningNoteId]);
  const onTabKeyDown=(event:KeyboardEvent<HTMLButtonElement>)=>{
    const keys=["ArrowLeft","ArrowRight","Home","End"];
    if(!keys.includes(event.key))return;
    event.preventDefault();
    const index=PLANNING_TABS.findIndex(item=>item.value===tab);
    const nextIndex=event.key==="Home"?0:event.key==="End"?PLANNING_TABS.length-1:event.key==="ArrowRight"?(index+1)%PLANNING_TABS.length:(index-1+PLANNING_TABS.length)%PLANNING_TABS.length;
    setTab(PLANNING_TABS[nextIndex]!.value);
    const buttons=event.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>('[role="tab"]');
    buttons?.[nextIndex]?.focus();
  };
  const discussNote=(draft:{title:string;body:string})=>{setTab("conversation");setDraft(noteQuote(draft));};
  /**
   * Refinement entry stays in the one PM conversation: it names the selected
   * notes in the existing composer and never sends a message itself.
   */
  const refineNotes=(notes:Array<{id:string;title:string}>)=>{
    setTab("conversation");
    setDraft([
      notes.length===1?"Refine this note into planned work:":"Refine these notes in one refinement session:",
      ...notes.map(note=>`- "${note.title}" (${note.id})`),
      "",
      "Propose one high-level ticket per independently valuable outcome. Wait for my approval before creating anything.",
    ].join("\n"));
  };

  useEffect(()=>{ if(!state.projectTasksLoaded) void store.refreshProjectTasks(); },[state.projectTasksLoaded]);
  useEffect(()=>{const node=body.current;if(!node||typeof ResizeObserver==="undefined")return;const observer=new ResizeObserver(entries=>setBodyWidth(entries[0].contentRect.width));observer.observe(node);return()=>observer.disconnect();},[]);
  const loadConversations=useCallback(async(signal?:AbortSignal)=>{
    const data=await planningRequest<{conversations:PlanningConversation[];settings:PlanningSettings;plan:PlanningPlan|null;breakouts?:PlanningBreakout[]}>(`/api/projects/${encodeURIComponent(projectId)}/planning`,"GET",undefined,signal);
    setConversations(data.conversations);setProjectSettings(data.settings);setProjectPlan(data.plan);setBreakouts(data.breakouts??[]);
    if(!selectedRef.current) {
      let saved:string|null=null;try{saved=localStorage.getItem(`autopilot.planning-conversation:${projectId}`);}catch{}
      setSelected(data.conversations.find(c=>c.id===saved)?.id??data.conversations[0]?.id??null);
    }
  },[projectId]);
  useEffect(()=>{const controller=new AbortController();void loadConversations(controller.signal).catch(e=>{if(!controller.signal.aborted)setError(e.message);});return()=>controller.abort();},[loadConversations,state.planningVersion]);
  const refresh=useCallback(async(signal?:AbortSignal)=>{
    if(!selected)return;
    const data=await planningRequest<PlanningDetail>(conversationBase(selected)+(before?`?before=${before}`:""),"GET",undefined,signal);
    if(signal?.aborted||selectedRef.current!==selected)return;
    setDetail(data);setProjectSettings(data.settings);setProjectPlan(data.plan);
    for(const event of data.events)if(event.type==="panel.focus")dispatch({type:"event",event});
  },[selected,before]);
  useEffect(()=>{
    setDetail(null);setBefore(undefined);transcriptPinned.current=true;dispatch({type:"reset"}); // New history selection starts in the plan.
    // Re-mount the focus state via a fresh conversation cursor below; old events are never shared across projects.
    try{if(selected)localStorage.setItem(`autopilot.planning-conversation:${projectId}`,selected);}catch{}
  },[selected,projectId]);
  useEffect(()=>{const controller=new AbortController();void refresh(controller.signal).catch(e=>{if(!controller.signal.aborted)setError(e.message);});return()=>controller.abort();},[refresh,state.planningVersion,state.connection]);
  useEffect(()=>{if(!active)return;const timer=setInterval(()=>void refresh().catch(()=>{}),4000);return()=>clearInterval(timer);},[active,refresh]);
  useEffect(()=>{if(panel.follow&&panel.target.reason)setExpandedBoard(false);},[panel.target,panel.follow]);
  useEffect(()=>{const node=transcript.current;if(node&&transcriptPinned.current)node.scrollTop=node.scrollHeight;},[detail?.events.length,detail?.events.at(-1)?.seq]);
  useLayoutEffect(()=>{if(expandedBoard)return;const node=transcript.current;if(node)node.scrollTop=conversationScroll.current;},[expandedBoard]);
  const safeWidth=Math.min(width,Math.max(280,bodyWidth-430));
  const settings=projectSettings??detail?.settings;
  const harnessPolicy=projectHarnessPolicy(project?.configuration);
  const pmHarnesses=readyHarnesses(state).filter(harness=>harnessPolicy.allowedHarnesses===null||harnessPolicy.allowedHarnesses.includes(harness.adapter));
  const runAdapter=runChoice?.adapter??settings?.adapter??"";
  const runModel=runChoice?.model??settings?.model??"";
  // The model is only shown once an adapter is known: either the explicit
  // per-turn choice or the configured project one. An empty adapter means the
  // project default is still unresolved, so the model field stays disabled.
  const effectiveRunAdapter=runAdapter||settings?.adapter||harnessPolicy.defaultHarness||"";
  const runCatalog=catalogForAdapter(state,effectiveRunAdapter);
  const runModelState=runModel&&effectiveRunAdapter?modelSupport(effectiveRunAdapter,runModel,runCatalog):null;
  const runModelBlocked=runModelState?.state==="unsupported";
  const chooseAdapter=(next:string)=>{requestKey.current=null;setRunChoice(next===(settings?.adapter??"")?null:{adapter:next,model:HARNESS_DEFAULT_MODEL});};
  const chooseModel=(next:string)=>{requestKey.current=null;setRunChoice({adapter:runAdapter||effectiveRunAdapter,model:next});};
  const pending=detail?.actions.filter(a=>a.status==="pending")??[];
  /** Refinement proposals render in their session card; board changes stay in ActionList. */
  const genericPending=pending.filter(a=>a.action.kind!=="refine_note");
  const perform=async(fn:()=>Promise<unknown>)=>{setError(null);setBusy(true);try{await fn();await refresh();}catch(e){setError(e instanceof Error?e.message:String(e));}finally{setBusy(false);}};
  const create=async(title:string)=>{
    const result=await planningRequest<{conversation:PlanningConversation}>(`/api/projects/${encodeURIComponent(projectId)}/planning`,"POST",{title});
    selectedRef.current=result.conversation.id;setSelected(result.conversation.id);setConversations(list=>[result.conversation,...list]);setHistory(false);setNewTitle(null);return result.conversation.id;
  };
  /**
   * Open one breakout from the current PM thread. The server records the link
   * event in that thread before this switches the surface, so the PM keeps its
   * own transcript and gains a findable card.
   */
  const createBreakout=async(title:string,problem:string)=>{
    if(!selected)throw new Error("Open a project-manager conversation first.");
    const result=await planningRequest<{breakout:PlanningBreakout}>(conversationBase(selected)+"/breakouts","POST",{title,problem});
    setNewBreakout(null);
    await loadConversations();
    selectedRef.current=result.breakout.conversationId;
    setSelected(result.breakout.conversationId);
    setTab("conversation");setBefore(undefined);transcriptPinned.current=true;
  };
  const openBreakoutConversation=(conversationId:string)=>{
    selectedRef.current=conversationId;setSelected(conversationId);setHistory(false);setTab("conversation");setBefore(undefined);transcriptPinned.current=true;
  };
  const backToPmThread=()=>{const parentId=detail?.breakout?.parentConversationId;if(parentId)openBreakoutConversation(parentId);};
  const sendReturn=async(input:{summary:string;noteIds:string[];actionIds:string[]})=>{
    if(!detail?.breakout)return;
    const parentId=detail.breakout.parentConversationId;
    await planningRequest(`/api/planning/breakouts/${encodeURIComponent(detail.breakout.id)}/return`,"POST",input);
    setReturnOpen(false);
    await loadConversations();
    // Sending findings is the return gesture: land on the PM thread so the user
    // sees the linked breakout card and can keep planning from the overview.
    selectedRef.current=parentId;setSelected(parentId);setTab("conversation");setBefore(undefined);
  };
  const send=async()=>{
    if(sending.current)return;
    if(!draft.trim()||busy||active)return;
    if(runModelBlocked){setError(runModelState?.message??"Choose a model this harness currently reports.");return;}
    setBusy(true);setError(null);
    try {
      const result=await sendPlanningReply({
        text:draft,busy,active,
        inFlight:sending,
        requestKey,
        adapter:runAdapter||undefined,
        model:runModel||(runAdapter?HARNESS_DEFAULT_MODEL:undefined),
        createRequestId:()=>crypto.randomUUID(),
        resolveConversation:async()=>selected??await create("Project manager"),
        post:(id,body)=>planningRequest(conversationBase(id)+"/messages","POST",body),
      });
      if(result.status==="sent") {
        setBefore(undefined);transcriptPinned.current=true;
        setDraft("");setTab("conversation");
        const data=await planningRequest<PlanningDetail>(conversationBase(result.conversationId));setDetail(data);
      } else if(result.status==="failed") setError(result.error);
    } catch(e) { setError(e instanceof Error?e.message:String(e)); }
    finally { setBusy(false); }
  };
  const navigate=(target:PlanningFocus)=>dispatch({type:"navigate",target});
  const openFullBoard=()=>{conversationScroll.current=transcript.current?.scrollTop??0;setExpandedBoard(true);};
  const closeFullBoard=()=>setExpandedBoard(false);
  const act=(action:PlanningAction,decision:"apply"|"dismiss")=>perform(async()=>{
    await planningRequest(conversationBase(action.conversationId)+`/actions/${encodeURIComponent(action.id)}`,"POST",{decision});
    await store.refreshProjectTasks();await store.refreshSnapshot();
  });
  const decideRefinement=(sessionId:string,decision:"apply"|"dismiss",actionIds?:string[])=>perform(async()=>{
    await planningRequest(conversationBase(selected!)+`/refinements/${encodeURIComponent(sessionId)}/decisions`,"POST",{decision,...(actionIds?.length?{actionIds}:{})});
    await store.refreshProjectTasks();await store.refreshSnapshot();
  });

  const visibleEvents=detail?.events.filter(e=>["user.message","agent.message","action.proposed","action.result","panel.focus","refinement.started","breakout.opened","breakout.returned"].includes(e.type))??[];
  const conversationEntries=detail?planningConversationEntries(visibleEvents,detail.refinements??[],{includeSessionsWithoutEvents:!before}):[];
  const renderConversationEvent=(event:PlanningEvent)=>{
    if(event.type==="user.message")return <div className="planning-user-message" key={`event-${event.seq}`}><Markdown text={String(event.payload.text??"")}/></div>;
    if(event.type==="agent.message")return <div className="planning-agent-message" key={`event-${event.seq}`}><span className="planning-message-label">{detail?.breakout?"BREAKOUT AGENT":"PROJECT MANAGER"}</span><Markdown text={String(event.payload.text??"")}/></div>;
    if(event.type==="panel.focus")return <button className="planning-focus-link" key={`event-${event.seq}`} onClick={()=>navigate(event.payload as PlanningFocus)}><I.IconPanel size={12}/> {event.payload.reason} <I.IconChevronRight size={11}/></button>;
    if(event.type==="breakout.opened"||event.type==="breakout.returned"){
      const ownBreakout=detail?.breakout??null;
      const linked=breakouts.find(item=>item.id===event.payload.breakoutId)??detail?.breakouts.find(item=>item.id===event.payload.breakoutId)??(ownBreakout?.id===event.payload.breakoutId?ownBreakout:null);
      // A returned breakout is one card at its return point, not the opening
      // card plus a second card with the same, now-returned state. Inside the
      // breakout itself the banner already shows the return, so the card would
      // only repeat it.
      if(event.type==="breakout.opened"&&linked?.status==="returned")return null;
      if(event.type==="breakout.returned"&&detail?.breakout)return null;
      const fallback:PlanningBreakout={id:String(event.payload.breakoutId),"projectId":projectId,parentConversationId:String(event.payload.parentConversationId??detail?.breakout?.parentConversationId??selected),"parentConversationTitle":String(event.payload.parentConversationTitle??""),"conversationId":String(event.payload.conversationId??selected),"title":String(event.payload.title??"Breakout"),"problem":String(event.payload.problem??""),"status":event.type==="breakout.returned"?"returned":"open","summary":event.type==="breakout.returned"?String(event.payload.summary??""):null,"noteIds":Array.isArray(event.payload.noteIds)?event.payload.noteIds: [],"actionIds":Array.isArray(event.payload.actionIds)?event.payload.actionIds: [],createdAt:event.createdAt,updatedAt:event.createdAt,returnedAt:event.type==="breakout.returned"?event.createdAt:null};
      return <BreakoutCard key={`event-${event.seq}`} breakout={linked??fallback} busy={busy} onOpen={openBreakoutConversation}/>;
    }
    if(event.type==="refinement.started"){
      const session=detail?.refinements?.find(item=>item.id===event.payload.sessionId);
      return session?<RefinementSessionCard key={`event-${event.seq}`} session={session} actions={detail?.actions??[]} busy={busy} onDecide={decideRefinement}/>:null;
    }
    if(event.type==="action.proposed")return detail?.actions.filter(a=>a.id===event.payload.actionId&&isLivePlanningAction(a)&&a.action.kind!=="refine_note").map(a=><ActionList tasks={tasks} key={`event-${event.seq}-${a.id}`} actions={[a]} busy={busy} onDecision={act}/>);
    return <button className="planning-action-link" key={`event-${event.seq}`} onClick={()=>navigate({panel:"decision",actionId:event.payload.actionId,reason:"Review the action outcome"})}>{planningHistoryEntry(event,detail?.actions??[],tasks)?.title} <I.IconChevronRight size={11}/></button>;
  };

  const contextFocus=panel.target;
  const scopedState={...state,boardFilters:{...state.boardFilters,projectIds:[projectId],query:""}};
  if(expandedBoard)return <div className="planning-board-expanded"><button className="btn tiny" aria-label="Back to project manager conversation" onClick={closeFullBoard}>← Back to conversation</button><ProjectTaskBoard state={scopedState}/></div>;
  return <div className="planning-room" ref={body} style={{gridTemplateColumns:panel.open?`minmax(0,1fr) var(--splitter-width) ${safeWidth}px`:"minmax(0,1fr)"}}>
    <section className="planning-conversation" id="planning-conversation">
      <header className="detail-head">
        {tab==="notes"?<div className="detail-title-row"><div className="grow"><div className="detail-title">Notes</div><div className="detail-sub"><span className="pill note-raw">Rough notes</span><span>{project?.name}</span>{notesCount!==null?<span className="count">{notesCount}</span>:null}<span className="hint">Capture an idea before it becomes a ticket.</span></div></div><button className="btn tiny" onClick={()=>dispatch({type:"toggle"})}>{panel.open?"Hide context":"Show context"}</button></div>
        :detail?.breakout?<div className="planning-breakout-head">
          <div className="detail-title-row"><div className="grow"><div className="detail-title"><button type="button" className="btn tiny planning-back-link" aria-label="Back to PM thread" onClick={backToPmThread}>← PM thread</button>{detail.breakout.title}</div><div className="detail-sub"><span className="pill breakout">Breakout</span><span>{project?.name}</span><span className={`pill breakout-${detail.breakout.status}`}>{detail.breakout.status==="returned"?"Returned to PM":"Open"}</span><span className="hint">Linked from {detail.breakout.parentConversationTitle||"the PM thread"}</span></div></div><div className="planning-chat-actions">{detail.breakout.status==="open"?<button type="button" className="btn tiny primary" onClick={()=>setReturnOpen(true)}>Return findings</button>:<button type="button" className="btn tiny" onClick={backToPmThread}>Back to PM thread</button>}<button type="button" className="btn tiny" onClick={()=>dispatch({type:"toggle"})}>{panel.open?"Hide context":"Show context"}</button></div></div>
          <p className="planning-breakout-problem"><strong>Problem:</strong> {detail.breakout.problem}</p>
          {detail.breakout.status==="returned"?<div className="planning-breakout-returned" role="status"><strong>Findings returned to the PM thread</strong>{detail.breakout.summary?<Markdown text={detail.breakout.summary}/>:null}<span className="hint">Nothing was created or started by returning. Pending ticket proposals still need explicit approval.</span></div>:null}
        </div>
        :<div className="detail-title-row"><div className="grow"><div className="detail-title">{detail?.conversation.title??"Project manager"}<button className="icon-btn" title="Conversation history" aria-label="Conversation history" onClick={()=>setHistory(!history)}><I.IconLayers size={14}/></button></div><div className="detail-sub"><span className="pill">{externalSurface?"External agents":"Project manager"}</span><span>{project?.name}</span><button className="planning-policy" onClick={()=>setSettingsOpen(true)}>{settings?policyLabels[settings.autonomy]:"Project settings"} ▾</button></div></div><div className="planning-chat-actions">{!externalSurface?<button type="button" className="btn tiny" aria-label="New breakout session for a focused problem" onClick={()=>setNewBreakout({title:"",problem:""})}><I.IconPlus size={12}/>Breakout</button>:null}<button type="button" className="btn tiny planning-full-board" title="Open the full planning board for this project" aria-label={`Open full planning board for ${project?.name??"this project"}`} onClick={openFullBoard}><I.IconLayers size={12}/>Full board</button><button className="icon-btn" aria-label="New PM conversation" onClick={()=>setNewTitle("")}><I.IconPlus size={14}/></button><button className="btn tiny" onClick={()=>dispatch({type:"toggle"})}>{panel.open?"Hide context":"Show context"}</button></div></div>}
        <nav className="tabs-strip" role="tablist" aria-label="Planning workspace">
          {PLANNING_TABS.map(item=><button key={item.value} role="tab" aria-selected={tab===item.value} data-active={tab===item.value} onClick={()=>setTab(item.value)} onKeyDown={onTabKeyDown}>{item.label}{item.value==="decisions"&&pending.length>0?<span className="count attention">{pending.length}</span>:null}</button>)}
        </nav>
      </header>
      {history&&tab!=="notes"&&<div className="planning-history" role="dialog" aria-label="PM conversation history"><div className="row"><strong>Conversations</strong><span className="grow"/><button className="icon-btn" aria-label="Close history" onClick={()=>setHistory(false)}>×</button></div>{conversations.length?conversations.map(c=><button key={c.id} data-active={c.id===selected} onClick={()=>{setSelected(c.id);setHistory(false);}}><span>{c.kind==="breakout"?`Breakout · ${c.title}`:c.title}</span><small>{relativeTime(c.updatedAt)}</small></button>):<p className="hint">Your first message starts a conversation.</p>}<button className="btn tiny" onClick={()=>{setHistory(false);setNewTitle("");}}>+ New conversation</button></div>}
      {error&&<div className="planning-error" role="alert">{error}<button className="icon-btn" aria-label="Dismiss error" onClick={()=>setError(null)}>×</button></div>}
      {panel.pending&&tab!=="notes"&&<div className="planning-focus-suggestion" role="status">The PM suggests: {panel.pending.reason}<button className="btn tiny" onClick={()=>dispatch({type:"follow"})}>Open suggestion</button></div>}
      {tab==="notes"?<NotesWorkspace state={state} projectId={projectId} initialNoteId={state.planningNoteId} onDiscuss={discussNote} onRefine={detail?.breakout?undefined:refineNotes} onCountChange={setNotesCount}/>:<>
      <div className="planning-transcript" ref={transcript} aria-label={detail?.breakout?"Breakout conversation messages":"PM conversation messages"} onScroll={e=>{const node=e.currentTarget;transcriptPinned.current=node.scrollHeight-node.clientHeight-node.scrollTop<120;}}>
        {tab==="conversation"?<>
          {before?<div className="planning-history-page"><span className="hint">Earlier messages</span><button className="btn tiny" onClick={()=>{setBefore(undefined);transcriptPinned.current=true;}}>Back to latest</button></div>:null}
          {detail?.hasMoreEvents?<button className="btn tiny" onClick={()=>{dispatch({type:"pause"});transcriptPinned.current=false;setBefore(detail.events[0]?.seq);}}>Earlier messages</button>:null}
          {!detail?.events.some(e=>e.type==="user.message")&&(detail?.breakout?<div className="planning-welcome planning-breakout-welcome"><h2>Focus on the problem</h2><p>This breakout has its own conversation and a narrower agent. Findings return to the PM thread when you review them.</p><p className="hint">Notes are captured in the project. Ticket proposals still need explicit approval; no worker starts from a breakout.</p></div>:<div className="planning-welcome"><h2>What should move forward?</h2><p>Your project manager can discuss priorities, organize the board, and coordinate workers.</p><div className="planning-prompts">{["What needs my decision?","Help me plan the next release","Triage the project backlog"].map(text=><button className="btn tiny" key={text} onClick={()=>setDraft(text)}>{text}</button>)}</div><p className="hint">Uses an available project harness. Changes follow the project's autonomy setting.</p></div>)}
          {conversationEntries.map(entry=>entry.kind==="event"?renderConversationEvent(entry.event):<RefinementSessionCard key={entry.key} session={entry.session} actions={detail?.actions??[]} busy={busy} onDecide={decideRefinement}/>)}
          {!before&&genericPending.filter(a=>!detail?.events.some(e=>e.type==="action.proposed"&&e.payload.actionId===a.id)).map(a=><ActionList tasks={tasks} key={a.id} actions={[a]} busy={busy} onDecision={act}/>)}
          {active&&<div className="planning-progress" role="status"><span className="dot"/>{detail?.turn?.status==="queued"?"Waiting for runtime capacity…":String(detail?.events.filter(e=>e.type==="agent.progress").at(-1)?.payload.message??"Project manager is working…")}</div>}
          {detail?.turn?.error&&<div className="planning-error" role="status">{detail.turn.error} {detail.turn.status==="failed"?`Last attempt: ${detail.turn.adapter} / ${detail.turn.model}. Change the model below if that is what failed, then send a follow-up.`:""}</div>}
        </>:tab==="breakouts"?<div className="planning-breakouts">
          <div className="row"><div><h2>Breakouts</h2><p className="hint">Focused conversations in this project. Each breakout links back to the PM thread that opened it.</p></div><span className="grow"/>{detail?.breakout?<button type="button" className="btn tiny" onClick={backToPmThread}>Back to PM thread</button>:<button type="button" className="btn tiny" onClick={()=>setNewBreakout({title:"",problem:""})}><I.IconPlus size={12}/>New breakout</button>}</div>
          <BreakoutList breakouts={breakouts} busy={busy} onOpen={openBreakoutConversation}/>
        </div>:tab==="decisions"?<><div className="refinement-decisions">{detail?.refinements?.map(session=><RefinementSessionCard key={session.id} session={session} actions={detail.actions} busy={busy} onDecide={decideRefinement}/>)}</div><ActionList tasks={tasks} actions={genericPending} selectedId={undefined} busy={busy} onDecision={act}/></>:<div className="planning-activity">{before?<button className="btn tiny" onClick={()=>setBefore(undefined)}>Back to latest</button>:null}{detail?.hasMoreEvents?<button className="btn tiny" onClick={()=>setBefore(detail.events[0]?.seq)}>Earlier history</button>:null}{detail?.events.map(e=>{const entry=planningHistoryEntry(e,detail.actions,tasks);return entry?<div key={e.seq}><strong>{entry.title}</strong>{entry.description?<small>{entry.description}</small>:null}<time>{relativeTime(e.createdAt)}</time></div>:null;})}{!detail?.events.length?<p className="hint">The PM’s decisions, plan updates and project changes will appear here.</p>:null}</div>}
      </div>
      {externalSurface?<div className="planning-composer"><span className="hint">External MCP proposals appear here for approval. Use a project-manager conversation to chat.</span></div>:null}
      <form className="planning-composer" style={externalSurface?{display:"none"}:undefined} onSubmit={e=>{e.preventDefault();void send();}}><textarea aria-label={detail?.breakout?"Message the breakout agent":"Message project manager"} placeholder={detail?.breakout?"Message the breakout agent…":"Message the project manager…"} title="Return sends · Shift+Return adds a line" value={draft} onChange={e=>{setDraft(e.target.value);requestKey.current=null;}} disabled={busy} onKeyDown={e=>handlePlanningComposerKey({key:e.key,shiftKey:e.shiftKey,isComposing:e.nativeEvent.isComposing,keyCode:e.keyCode,preventDefault:()=>e.preventDefault()},()=>{void send();})}/><div><button type="button" className="btn tiny" onClick={()=>setSettingsOpen(true)}>Project settings</button><label className="planning-run-choice" title="Overrides project settings for following messages"><span>Harness</span><select aria-label="PM harness" value={runAdapter} disabled={busy} onChange={event=>chooseAdapter(event.target.value)}><option value="">Project default</option>{pmHarnesses.map(harness=><option key={harness.id} value={harness.adapter}>{harness.name}</option>)}{runAdapter&&!pmHarnesses.some(harness=>harness.adapter===runAdapter)?<option value={runAdapter}>{runAdapter} (offline)</option>:null}</select></label><ModelPicker className="planning-run-choice" label="Model" adapter={effectiveRunAdapter} catalog={runCatalog} value={runModel} onChange={chooseModel} allowNotSet notSetLabel="Not set — use harness default" disabled={busy||!effectiveRunAdapter} onRefresh={()=>store.refreshHarnessModels(effectiveRunAdapter)} compact/><span className="hint">{project?.name} · {settings?policyLabels[settings.autonomy]:"Review changes"}</span><span className="grow"/>{active?<button type="button" className="btn tiny danger" disabled={busy} onClick={()=>void perform(()=>planningRequest(conversationBase(selected!)+"/stop","POST",{}))}>Stop</button>:<button className="btn tiny primary" type="submit" disabled={busy||!draft.trim()||runModelBlocked}>{busy?"Sending…":"Send ↑"}</button>}</div></form>
      </>}
    </section>
    {panel.open&&<><PaneResizer label="Resize PM conversation" controls="planning-conversation" value={Math.max(0,bodyWidth-safeWidth-7)} min={Math.max(280,bodyWidth-607)} max={Math.max(430,bodyWidth-287)} defaultValue={Math.max(430,bodyWidth-367)} onChange={value=>{const next=Math.max(280,Math.min(600,bodyWidth-value-7));setWidth(next);try{localStorage.setItem("autopilot.planning-context-width",String(next));}catch{}}}/><aside className="planning-context" aria-label="Project context panel"><header><div className="row"><strong>Project context</strong><span className="grow"/><button className="btn tiny" aria-pressed={panel.follow} onClick={()=>dispatch({type:panel.follow?"pause":"follow"})}>{panel.follow?"Following PM":"Follow PM"}</button></div><nav className="tabs-strip" aria-label="Project context views">{(["plan","board","workers"] as const).map(value=><button key={value} data-active={contextFocus.panel===value} onClick={()=>navigate({panel:value,reason:""})}>{value[0].toUpperCase()+value.slice(1)}</button>)}{contextFocus.panel==="task"||contextFocus.panel==="decision"?<button data-active="true">{contextFocus.panel==="task"?"Task":"Decision"}</button>:null}</nav></header>{contextFocus.reason&&<div className="planning-focus-reason" role="status"><I.IconPanel size={12}/><span>PM focus: {contextFocus.reason}</span></div>}
      <PlanningContext state={state} projectId={projectId} focus={contextFocus} tasks={tasks} actions={genericPending} busy={busy} onDecision={act} onFocus={navigate} onExpandBoard={()=>{dispatch({type:"navigate",target:{panel:"board",reason:""}});openFullBoard();}} plan={projectPlan}/>
    </aside></>}
    {newTitle!==null&&<div className="overlay" onKeyDown={e=>{if(e.key==="Escape")setNewTitle(null);}}><form className="modal planning-modal" role="dialog" aria-modal="true" aria-label="New PM conversation" onSubmit={e=>{e.preventDefault();void perform(()=>create(newTitle.trim()||"Project manager"));}}><div className="modal-head">New conversation<button type="button" className="icon-btn" aria-label="Close new conversation" onClick={()=>setNewTitle(null)}>×</button></div><div className="modal-body"><label htmlFor="pm-conversation-title">Topic</label><input id="pm-conversation-title" autoFocus value={newTitle} onChange={e=>setNewTitle(e.target.value)} placeholder="Project manager" maxLength={160}/><p className="hint">Project context is shared. Each conversation keeps its own transcript.</p><button className="btn primary" disabled={busy}>Create conversation</button></div></form></div>}
    {newBreakout!==null&&<div className="overlay" onKeyDown={e=>{if(e.key==="Escape")setNewBreakout(null);}}><form className="modal planning-modal" role="dialog" aria-modal="true" aria-label="New breakout session" onSubmit={e=>{e.preventDefault();const title=newBreakout.title.trim()||"Focused breakout";if(!newBreakout.problem.trim()){setError("Describe the problem this breakout should focus on.");return;}void perform(()=>createBreakout(title,newBreakout.problem.trim()));}}><div className="modal-head">New breakout<button type="button" className="icon-btn" aria-label="Close new breakout" onClick={()=>setNewBreakout(null)}>×</button></div><div className="modal-body"><p className="hint">A breakout is a second conversation inside this project. It has its own agent with narrower tools, and it links back to this PM thread.</p><label htmlFor="breakout-title">Title</label><input id="breakout-title" autoFocus value={newBreakout.title} onChange={e=>setNewBreakout({...newBreakout,title:e.target.value})} placeholder="Focused breakout" maxLength={160}/><label htmlFor="breakout-problem">Problem to focus on</label><textarea id="breakout-problem" value={newBreakout.problem} onChange={e=>setNewBreakout({...newBreakout,problem:e.target.value})} placeholder="What should this focused session settle?" maxLength={10000} rows={5}/><p className="hint">One breakout per problem. Findings return as notes, a summary or pending ticket proposals; nothing is created or started automatically.</p><button className="btn primary" disabled={busy||!newBreakout.problem.trim()}>{busy?"Opening…":"Open breakout"}</button></div></form></div>}
    {returnOpen&&detail?.breakout&&detail.breakout.status==="open"&&<BreakoutReturnDialog breakout={detail.breakout} events={detail.events} actions={detail.actions} busy={busy} onClose={()=>setReturnOpen(false)} onReturn={returnInput=>perform(()=>sendReturn(returnInput))}/>}
    {settingsOpen&&<PlanningSettingsDialog projectId={projectId} settings={settings} state={state} onClose={()=>setSettingsOpen(false)} onSave={()=>{requestKey.current=null;setRunChoice(null);void refresh();void loadConversations();}}/>}
  </div>;
}

/**
 * One breakout link, as the PM thread and the project Breakouts tab show it.
 *
 * The card is a link back to the same project, not a second surface: opening it
 * selects the breakout conversation in this workspace, and the parent PM thread
 * stays one click away.
 */
export function BreakoutCard({breakout,busy,onOpen}:{breakout:PlanningBreakout;busy:boolean;onOpen:(conversationId:string)=>void}) {
  const returned=breakout.status==="returned";
  return <article className="planning-breakout-card" data-breakout-status={breakout.status} data-breakout-id={breakout.id}>
    <div className="row"><span className="pill breakout">Breakout</span><strong>{breakout.title}</strong><span className={`pill breakout-${breakout.status}`}>{returned?"Returned to PM":"Open"}</span><span className="grow"/><button type="button" className="btn tiny" disabled={busy} onClick={()=>onOpen(breakout.conversationId)}>Open breakout</button></div>
    <p className="planning-breakout-card-problem">{breakout.problem}</p>
    {returned?<div className="planning-breakout-card-summary"><strong>Returned findings</strong>{breakout.summary?<p>{breakout.summary}</p>:null}<span className="hint">{breakout.noteIds.length} {breakout.noteIds.length===1?"note":"notes"} · {breakout.actionIds.length} ticket {breakout.actionIds.length===1?"proposal":"proposals"} returned. Nothing was created or started by returning.</span></div>:<span className="hint">Focused conversation still open. Findings have not returned to this PM thread yet.</span>}
    <span className="hint">Linked from {breakout.parentConversationTitle||"the PM thread"}</span>
  </article>;
}

/** Every breakout in the project, so a focused session stays findable later. */
export function BreakoutList({breakouts,busy,onOpen}:{breakouts:PlanningBreakout[];busy:boolean;onOpen:(conversationId:string)=>void}) {
  if(!breakouts.length)return <div className="planning-breakouts-empty"><p>No breakouts yet.</p><p className="hint">Open one from a PM conversation when a problem needs focused work without derailing the overview.</p></div>;
  return <div className="planning-breakouts-list" aria-label="Project breakouts">{breakouts.map(breakout=><BreakoutCard key={breakout.id} breakout={breakout} busy={busy} onOpen={onOpen}/>)}</div>;
}

/**
 * The compact return dialog.
 *
 * It never calls the PM directly and never applies anything: the user reviews
 * the summary, the notes and the pending proposals, then sends that record back
 * to the PM thread. Ticket approval remains a separate explicit gesture.
 */
export function BreakoutReturnDialog({breakout,events,actions,busy,onClose,onReturn}:{breakout:PlanningBreakout;events:PlanningEvent[];actions:PlanningAction[];busy:boolean;onClose:()=>void;onReturn:(input:{summary:string;noteIds:string[];actionIds:string[]})=>unknown}) {
  const latest=events.filter(event=>event.type==="agent.message").at(-1);
  const [summary,setSummary]=useState(String(latest?.payload.text??""));
  const notes=events.filter(event=>event.type==="notes.created").flatMap(event=>Array.isArray(event.payload.created)?event.payload.created as Array<{noteId?:string;title?:string}>:[]).filter(note=>typeof note.noteId==="string").map(note=>({id:String(note.noteId),title:String(note.title??"Untitled note")}));
  const uniqueNotes=[...new Map(notes.map(note=>[note.id,note])).values()];
  const proposals=actions.filter(action=>action.status==="pending"&&action.action.kind==="create_task"&&"title" in action.action).map(action=>({id:action.id,title:String((action.action as {title?:string}).title??"Proposed ticket")}));
  const [noteIds,setNoteIds]=useState<Set<string>>(new Set(uniqueNotes.map(note=>note.id)));
  const [actionIds,setActionIds]=useState<Set<string>>(new Set(proposals.map(proposal=>proposal.id)));
  const toggle=(setter:typeof setNoteIds,id:string)=>setter(current=>{const next=new Set(current);if(next.has(id))next.delete(id);else next.add(id);return next;});
  return <div className="overlay" onKeyDown={event=>{if(event.key==="Escape")onClose();}}><form className="modal planning-modal planning-breakout-return" role="dialog" aria-modal="true" aria-label="Return breakout findings" onSubmit={event=>{event.preventDefault();if(!summary.trim())return;void onReturn({summary:summary.trim(),noteIds:[...noteIds],actionIds:[...actionIds]});}}>
    <div className="modal-head">Return findings to PM<button type="button" className="icon-btn" aria-label="Close return findings" onClick={onClose}>×</button></div>
    <div className="modal-body">
      <p className="hint">Sending adds one summary to <strong>{breakout.parentConversationTitle||"the PM thread"}</strong>. No ticket is created and no worker starts until you approve a proposal.</p>
      <label htmlFor="breakout-return-summary">Summary</label>
      <textarea id="breakout-return-summary" aria-label="Return summary" value={summary} onChange={event=>setSummary(event.target.value)} rows={6} maxLength={30000} autoFocus/>
      <fieldset><legend>Notes to reference</legend>{uniqueNotes.length?uniqueNotes.map(note=><label key={note.id} className="planning-return-choice"><input type="checkbox" checked={noteIds.has(note.id)} onChange={()=>toggle(setNoteIds,note.id)}/><span>{note.title}</span></label>):<p className="hint">No notes were captured in this breakout.</p>}</fieldset>
      <fieldset><legend>Pending ticket proposals to return</legend>{proposals.length?proposals.map(proposal=><label key={proposal.id} className="planning-return-choice"><input type="checkbox" checked={actionIds.has(proposal.id)} onChange={()=>toggle(setActionIds,proposal.id)}/><span>{proposal.title}</span></label>):<p className="hint">No ticket proposals are pending in this breakout.</p>}<p className="hint">Returned proposals stay pending; approving one is a separate action.</p></fieldset>
      <div className="row"><button type="button" className="btn tiny" onClick={onClose}>Cancel</button><span className="grow"/><button type="submit" className="btn primary" disabled={busy||!summary.trim()}>{busy?"Returning…":"Return to PM thread"}</button></div>
    </div>
  </form></div>;
}

export function ProjectPlan({plan}:{plan:PlanningPlan|null}) {
  return <section className="planning-current-plan" aria-label="Current project plan"><div className="row"><strong>Current plan</strong><span className="grow"/>{plan?<time className="hint">Updated {relativeTime(plan.updatedAt)}</time>:null}</div>{plan?<Markdown text={plan.body}/>:<p className="hint">Discuss the project’s goals and priorities with the PM to build a shared plan. It will stay up to date here as you decide what comes next.</p>}</section>;
}

/**
 * One refinement session in the conversation: its note scope, per-note state
 * and the one-ticket proposals grouped by note. The session is server-backed,
 * so this is the same card after a reload.
 *
 * No proposal is created or applied by rendering this card. Approval and
 * rejection call the same bulk decision path for one or many proposals; no
 * ticket is created until the user explicitly clicks or asks the PM in chat.
 */
export function RefinementSessionCard({session,actions,busy,onDecide}:{session:NoteRefinementSession;actions:PlanningAction[];busy:boolean;onDecide:(sessionId:string,decision:"apply"|"dismiss",actionIds?:string[])=>unknown}) {
  const pending=session.notes.flatMap(note=>note.proposals.filter(proposal=>proposal.status==="pending"));
  const signature=pending.map(proposal=>proposal.actionId).join(",");
  const [selected,setSelected]=useState<Set<string>>(new Set());
  useEffect(()=>{setSelected(new Set(signature?signature.split(","):[]));},[signature]);
  const actionFor=(actionId:string)=>actions.find(action=>action.id===actionId);
  const toggle=(actionId:string)=>setSelected(current=>{
    const next=new Set(current);
    if(next.has(actionId))next.delete(actionId);else next.add(actionId);
    return next;
  });
  const selectedIds=pending.map(proposal=>proposal.actionId).filter(id=>selected.has(id));
  const decide=(decision:"apply"|"dismiss",ids?:string[])=>onDecide(session.id,decision,ids);
  return <section className="refinement-session" aria-label="Note refinement session" data-session-id={session.id}>
    <header className="refinement-session-head">
      <div className="row"><strong>Refinement session</strong><span className={`pill refinement-${session.status}`}>{session.status==="completed"?"Completed":"In refinement"}</span><span className="grow"/><span className="hint">{session.notes.length} {session.notes.length===1?"note":"notes"}</span></div>
      <p className="hint">One proposal per high-level ticket. Nothing is created until you approve it.</p>
    </header>
    <div className="refinement-notes">
      {session.notes.map(note=><article key={note.noteId} className="refinement-note" data-note-state={note.state}>
        <div className="row">
          <strong>{note.title||"Untitled note"}</strong>
          <span className={`pill note-${note.noteStatus}`}>{PROJECT_NOTE_STATUS_LABELS[note.noteStatus]??note.noteStatus}</span>
          <span className={`pill refinement-state-${note.state}`}>{note.state}</span>
        </div>
        {note.state==="dismissed"?<p className="hint">Dismissed from this session: {note.reason||"no reason recorded"}. No ticket was created; the note is recoverable in Notes.</p>:null}
        {note.producedTickets.length>0?<div className="refinement-ticket-links"><span className="hint">Produced tickets:</span>{note.producedTickets.map(ticket=><button key={ticket.id} className="btn tiny" onClick={()=>store.openProjectTask(ticket.id)}>{ticket.title} <I.IconArrowRight size={11}/></button>)}</div>:null}
        {note.proposals.length?<div className="refinement-proposals">{note.proposals.map(proposal=>{
          const action=actionFor(proposal.actionId);
          const refinement=action?.action.kind==="refine_note"?action.action:null;
          return <article key={proposal.actionId} className="refinement-proposal" data-proposal-status={proposal.status}>
            <div className="row">
              {proposal.status==="pending"?<input type="checkbox" aria-label={`Select proposal ${proposal.title}`} checked={selected.has(proposal.actionId)} onChange={()=>toggle(proposal.actionId)}/>:null}
              <strong>{proposal.title}</strong>
              <span className="tag">{proposal.intent==="update"?"Update linked ticket":"New ticket"}</span>
              <span className="grow"/>
              <span className="hint">{proposal.status}</span>
            </div>
            {refinement?<>
              <p>{refinement.outcome}</p>
              <DesignDecisionBadge action={refinement}/>
              <details><summary>Boundaries and acceptance criteria</summary><p><strong>Boundaries</strong></p><p>{refinement.boundaries}</p><p><strong>Acceptance criteria</strong></p><p>{refinement.acceptanceCriteria}</p></details>
            </>:null}
            {proposal.status==="pending"?<div className="row"><button className="btn tiny primary" disabled={busy} onClick={()=>decide("apply",[proposal.actionId])}>Approve proposal</button><button className="btn tiny" disabled={busy} onClick={()=>decide("dismiss",[proposal.actionId])}>Reject</button></div>:null}
            {proposal.taskId?<button className="btn tiny" onClick={()=>store.openProjectTask(proposal.taskId!)}>Open ticket <I.IconArrowRight size={11}/></button>:null}
          </article>;
        })}</div>:<p className="hint">No proposal yet for this note.</p>}
      </article>)}
    </div>
    {pending.length?<footer className="refinement-session-foot">
      <span className="hint">{selectedIds.length} of {pending.length} selected</span>
      <span className="grow"/>
      <button className="btn tiny primary" disabled={busy||selectedIds.length===0} onClick={()=>decide("apply",selectedIds)}>Approve selected</button>
      <button className="btn tiny" disabled={busy||selectedIds.length===0} onClick={()=>decide("dismiss",selectedIds)}>Reject selected</button>
      <button className="btn tiny" disabled={busy} onClick={()=>decide("apply")}>Approve all</button>
      <button className="btn tiny" disabled={busy} onClick={()=>decide("dismiss")}>Reject all</button>
    </footer>:null}
  </section>;
}

export function ActionList({actions,selectedId,busy,onDecision,tasks=[]}:{actions:PlanningAction[];tasks?:{id:string;title:string}[];selectedId?:string;busy:boolean;onDecision:(action:PlanningAction,decision:"apply"|"dismiss")=>unknown}) {
  const ref=useRef<HTMLDivElement>(null);
  useEffect(()=>{if(selectedId)ref.current?.querySelector<HTMLElement>(`[data-action-id="${CSS.escape(selectedId)}"]`)?.scrollIntoView({block:"nearest"});},[selectedId]);
  return <div className="planning-actions" ref={ref}>{!actions.length?<p className="hint">No proposed changes yet. Ask your project manager to prepare a plan.</p>:actions.map(action=><article key={action.id} data-action-id={action.id} data-focused={action.id===selectedId}><div className="row"><span className="tag">{action.action.kind.replaceAll("_"," ")}</span><span className="grow"/><span className="hint">{action.status}</span></div><strong>{"title" in action.action&&action.action.title?action.action.title:"taskId" in action.action?tasks.find(t=>t.id===(action.action as {taskId:string}).taskId)?.title??action.action.taskId:"Project change"}</strong><p>{action.reason}</p>{action.actor?<p className="hint">Requested by {action.actor.name} · external MCP client</p>:null}<DesignDecisionBadge action={action.action}/>{"objective" in action.action&&action.action.objective?<details><summary>Objective</summary><Markdown text={action.action.objective}/></details>:null}{"outcome" in action.action&&action.action.outcome?<><p>{action.action.outcome}</p><details><summary>Boundaries and acceptance criteria</summary><p><strong>Boundaries</strong></p><p>{action.action.boundaries}</p><p><strong>Acceptance criteria</strong></p><p>{action.action.acceptanceCriteria}</p></details></>:null}{"status" in action.action&&action.action.status&&action.action.kind!=="refine_note"?<p className="hint">Move to {statusLabels[action.action.status]}</p>:null}{action.action.kind==="refine_note"?<p className="hint">Pending only: no ticket exists until you approve this proposal.</p>:null}{action.action.kind==="update_task"&&action.action.status==="in_progress"?<p className="hint">This board update does not start a worker.</p>:null}{action.status==="pending"?<div className="row"><button className="btn tiny primary" disabled={busy} onClick={()=>onDecision(action,"apply")}>{action.action.kind==="delegate"?"Approve worker start":action.action.kind==="refine_note"?(action.action.intent==="update"?"Update ticket":"Create ticket"):"Apply change"}</button><button className="btn tiny" disabled={busy} onClick={()=>onDecision(action,"dismiss")}>Dismiss</button></div>:null}{action.result?.error&&<p className="error-text">{String(action.result.error)}</p>}</article>)}</div>;
}

export function PlanningContext({state,projectId,focus,tasks,actions,busy,onDecision,onFocus,onExpandBoard,plan}:{state:UiState;projectId:string;focus:PlanningFocus;tasks:ProjectTaskSummary[];actions:PlanningAction[];busy:boolean;onDecision:(a:PlanningAction,d:"apply"|"dismiss")=>unknown;onFocus:(focus:PlanningFocus)=>void;onExpandBoard:()=>void;plan:PlanningPlan|null}) {
  const [task,setTask]=useState<ProjectTaskView|null>(null);
  const [taskError,setTaskError]=useState<string|null>(null);
  const container=useRef<HTMLDivElement>(null);
  useEffect(()=>{setTask(null);setTaskError(null);if(!focus.taskId)return;const controller=new AbortController();void planningRequest<{task:ProjectTaskView}>(`/api/project-tasks/${encodeURIComponent(focus.taskId)}`,"GET",undefined,controller.signal).then(value=>setTask(value.task)).catch(e=>{if(!controller.signal.aborted)setTaskError(e.message);});return()=>controller.abort();},[focus.taskId,state.projectTasks]);
  useEffect(()=>{if(focus.workstreamId)container.current?.querySelector<HTMLElement>(`[data-worker-id="${CSS.escape(focus.workstreamId)}"]`)?.scrollIntoView({block:"nearest"});},[focus.workstreamId]);
  const workers=state.workstreams.filter(w=>w.projectId===projectId&&isActivePlanningWorker(w));
  if(focus.panel==="plan")return <ProjectPlan plan={plan}/>;
  if(focus.panel==="decision")return <ActionList tasks={tasks} actions={actions} selectedId={focus.actionId} busy={busy} onDecision={onDecision}/>;
  if(focus.panel==="board") {
    const boardState={...state,boardFilters:{...state.boardFilters,projectIds:[projectId],query:""}};
    return <div className="planning-context-board"><div className="row"><strong>{tasks.length} planning tasks</strong><span className="grow"/><button className="btn tiny" onClick={onExpandBoard}>Open full board</button><button className="btn tiny" onClick={()=>store.set({projectTaskNew:true,projectTaskNewStatus:"backlog",projectTaskEditId:null})}><I.IconPlus size={11}/> New task</button></div><ProjectTaskBoard state={boardState} compact onOpenTask={task=>onFocus({panel:"task",taskId:task.id,reason:""})}/></div>;
  }
  if(focus.panel==="workers")return <div className="planning-worker-list" ref={container}>{!workers.length?<p className="hint">No active or waiting workers. Completed work is available from its task on the board.</p>:workers.map(w=><article key={w.id} data-worker-id={w.id} data-focused={focus.workstreamId===w.id}><span className={`pill ${w.status}`}>{w.status.replaceAll("_"," ")}</span><strong>{w.title}</strong>{w.attentions.map(a=><p key={a.id} className="planning-worker-attention">{a.title}</p>)}<button className="btn tiny" onClick={()=>store.focusWorkstream(w.id)}>Open Engineering <I.IconChevronRight size={11}/></button></article>)}</div>;
  return <div className="planning-task-context">{taskError?<p className="error-text">{taskError}</p>:task?<><div className="row"><span className={`pill ${task.status}`}>{statusLabels[task.status]}</span><span className="hint">{task.externalIdentifier??"Local task"}</span></div><h2>{task.title}</h2>{task.externalState?<p className="hint">{task.externalSource}: {task.externalState.name}</p>:null}<Markdown text={task.objective||"No objective recorded."}/><div className="row"><button className="btn tiny" onClick={()=>store.set({projectTaskEditId:task.id})}>Edit task</button>{task.kind === "design" ? <button className="btn tiny primary" onClick={() => store.openDesignTask(task.id)}>Open Design</button> : <button className="btn tiny primary" disabled={task.status==="cancelled"||task.status==="done"} onClick={()=>store.set({composerOpen:true,composerTaskId:task.id})}>Spawn worker</button>}</div><h3>Workstreams</h3>{task.workstreams.map(w=><article key={w.id}><strong>{w.title}</strong><p className="hint">{w.status.replaceAll("_"," ")}</p>{w.resultSummary?<Markdown text={w.resultSummary}/>:null}<ImageGallery images={w.resultImages} compact/><button className="btn tiny" onClick={()=>store.focusWorkstream(w.id)}>Open Engineering</button></article>)}{!task.workstreams.length?<p className="hint">No workers started for this task.</p>:null}</>:<p className="hint">Loading task…</p>}</div>;
}

function PlanningSettingsDialog({projectId,settings,state,onClose,onSave}:{projectId:string;settings:PlanningSettings|undefined;state:UiState;onClose:()=>void;onSave:()=>void}) {
  const [draft,setDraft]=useState<PlanningSettings>(settings??{autonomy:"review",maxWorkers:2});
  const [error,setError]=useState<string|null>(null);
  const [busy,setBusy]=useState(false);
  useEffect(()=>{if(settings)return;const controller=new AbortController();void planningRequest<{settings:PlanningSettings}>(`/api/projects/${encodeURIComponent(projectId)}/planning`,"GET",undefined,controller.signal).then(data=>setDraft(data.settings)).catch(e=>{if(!controller.signal.aborted)setError(e.message);});return()=>controller.abort();},[projectId,settings]);
  const project=state.projects.find(row=>row.id===projectId);
  const policy=projectHarnessPolicy(project?.configuration);
  const allowed=readyHarnesses(state).filter(harness=>policy.allowedHarnesses===null||policy.allowedHarnesses.includes(harness.adapter));
  const pmCatalog=catalogForAdapter(state,draft.adapter??"");
  const workerCatalog=catalogForAdapter(state,draft.workerAdapter??"");
  const pmModel={state:modelSupport(draft.adapter??"",draft.model,pmCatalog),catalog:pmCatalog};
  const workerModel={state:modelSupport(draft.workerAdapter??"",draft.workerModel,workerCatalog),catalog:workerCatalog};
  const blocked=[pmModel,workerModel].find(entry=>entry.state.state==="unsupported");
  const selectPmHarness=(next:string)=>setDraft({...draft,adapter:next||undefined,model:next?HARNESS_DEFAULT_MODEL:undefined});
  const selectWorkerHarness=(next:string)=>setDraft({...draft,workerAdapter:next||undefined,workerModel:next?HARNESS_DEFAULT_MODEL:undefined});
  const save=async(event:FormEvent)=>{
    event.preventDefault();
    if(blocked){setError(blocked.state.message??"Choose a supported model.");return;}
    setError(null);setBusy(true);
    try{
      await planningRequest(`/api/projects/${encodeURIComponent(projectId)}/planning/settings`,"PUT",draft);
      onSave();onClose();
    }catch(error){setError(error instanceof Error?error.message:String(error));}
    finally{setBusy(false);}
  };
  return <div className="overlay" onKeyDown={e=>{if(e.key==="Escape")onClose();}}>
    <form className="modal planning-modal" role="dialog" aria-modal="true" aria-label="Project manager settings" onSubmit={save}>
      <div className="modal-head">Project manager settings<button type="button" className="icon-btn" aria-label="Close PM settings" onClick={onClose}>×</button></div>
      <div className="modal-body">
        <p className="hint">These settings apply only to this project. Pending proposals remain reviewable.</p>
        {([ ["review","Prepare changes for review","Ask before board changes and worker starts."],["board","Manage the board","Organize tasks directly; ask before starting workers."],["delegate","Manage and delegate within limits","Organize tasks and start eligible workers within project limits."] ] as const).map(([value,title,hint])=><label className="planning-policy-option" key={value}><input type="radio" name="pm-policy" checked={draft.autonomy===value} onChange={()=>setDraft({...draft,autonomy:value})}/><span><strong>{title}</strong><small>{hint}</small></span></label>)}
        <label className="field">Project planning instructions<textarea value={draft.instructions??""} maxLength={6000} onChange={e=>setDraft({...draft,instructions:e.target.value})} placeholder="For visual work, prepare a design pass before implementation. For research, return a findings brief."/></label>
        <label className="field">PM harness
          <select value={draft.adapter??""} onChange={e=>selectPmHarness(e.target.value)}>
            <option value="">Project default / available harness</option>
            {allowed.map(h=><option key={h.id} value={h.adapter}>{h.name}</option>)}
            {draft.adapter&&!allowed.some(h=>h.adapter===draft.adapter)?<option value={draft.adapter}>{draft.adapter} (offline)</option>:null}
          </select>
        </label>
        <div className="field">
          <ModelPicker adapter={draft.adapter??""} catalog={pmModel.catalog} value={draft.model} label="PM model" allowNotSet notSetLabel="Not set — use harness default" disabled={!draft.adapter} onChange={next=>setDraft({...draft,model:next||undefined})} onRefresh={()=>store.refreshHarnessModels(draft.adapter??"")}/>
          {!draft.adapter?<span className="hint">Choose a PM harness to select its model.</span>:null}
        </div>
        <label className="field">Default task harness
          <select aria-label="Default task harness" value={draft.workerAdapter??""} onChange={e=>selectWorkerHarness(e.target.value)}>
            <option value="">Use project default</option>
            {allowed.map(h=><option key={h.id} value={h.adapter}>{h.name}</option>)}
            {draft.workerAdapter&&!allowed.some(h=>h.adapter===draft.workerAdapter)?<option value={draft.workerAdapter}>{draft.workerAdapter} (offline)</option>:null}
          </select>
          <small>Used when the PM starts engineering work. Separate from the PM harness.</small>
        </label>
        <div className="field">
          <ModelPicker adapter={draft.workerAdapter??""} catalog={workerModel.catalog} value={draft.workerModel} label="Default task model" allowNotSet notSetLabel="Not set — use task harness default" disabled={!draft.workerAdapter} onChange={next=>setDraft({...draft,workerModel:next||undefined})} onRefresh={()=>store.refreshHarnessModels(draft.workerAdapter??"")}/>
          {!draft.workerAdapter?<span className="hint">Choose a task harness to select its model.</span>:null}
        </div>
        <label className="field">Maximum active workers<input type="number" min={1} max={8} value={draft.maxWorkers} onChange={e=>setDraft({...draft,maxWorkers:Number(e.target.value)})}/></label>
        <p className="hint">The existing execution risk gates and PR review still apply. Moving a task to In Progress through the PM does not start a worker; delegation is a separate action.</p>
        {error?<p className="error-text" role="alert">{error}</p>:null}
        <button className="btn primary" disabled={busy||Boolean(blocked)}>Save project settings</button>
      </div>
    </form>
  </div>;
}
