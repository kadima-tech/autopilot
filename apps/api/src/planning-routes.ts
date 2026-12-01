import type { FastifyInstance, FastifyReply } from "fastify";
import { z } from "zod";
import { ChatDeliveryMode } from "@autopilot/contracts";
import { ChatError, type ChatEngine } from "./domain/chat/engine";
import { messageSchema, type PlanningService } from "./domain/planning";

export function registerPlanningRoutes(app: FastifyInstance, planning: PlanningService, engine: ChatEngine) {
  const respond = async (reply: FastifyReply, fn: () => Promise<unknown>) => {
    try { return await fn(); } catch(err) {
      const error=err instanceof Error?err.message:String(err);
      return reply.code(err instanceof ChatError?err.status:/not found/i.test(error)?404:/token/i.test(error)?401:400).send({ok:false,error});
    }
  };
  app.get<{Params:{projectId:string}}>("/api/projects/:projectId/planning",(req,reply)=>respond(reply,async()=>({conversations:await planning.list(req.params.projectId),settings:await planning.settings(req.params.projectId),plan:await planning.plan(req.params.projectId),breakouts:await planning.listBreakouts(req.params.projectId),initiatives:await planning.initiatives(req.params.projectId)})));
  app.post<{Params:{projectId:string}}>("/api/projects/:projectId/planning",(req,reply)=>respond(reply,async()=>{
    const body=z.object({title:z.string().trim().min(1).max(160).default("Project manager")}).parse(req.body??{});
    return {ok:true,conversation:await planning.create(req.params.projectId,body.title)};
  }));
  /** The design canvas's agent conversation: one per project (or, with designTaskId, one per design ticket), opened the first time and returned after; `fresh` replaces a ticket's with a new one. */
  app.post<{Params:{projectId:string}}>("/api/projects/:projectId/planning/canvas",(req,reply)=>respond(reply,async()=>{
    const body=z.object({title:z.string().trim().min(1).max(160).default("Design canvas"),designTaskId:z.string().trim().min(1).max(64).optional(),fresh:z.boolean().optional()}).parse(req.body??{});
    return {ok:true,conversation:await planning.openCanvas(req.params.projectId,body.title,body.designTaskId,body.fresh)};
  }));
  app.put<{Params:{projectId:string}}>("/api/projects/:projectId/planning/settings",(req,reply)=>respond(reply,async()=>({ok:true,settings:await planning.saveSettings(req.params.projectId,req.body)})));
  app.get<{Params:{id:string};Querystring:{before?:string}}>("/api/planning/conversations/:id",(req,reply)=>respond(reply,()=>planning.detail(req.params.id,req.query.before?z.coerce.number().int().positive().parse(req.query.before):undefined)));
  /** Open one focused breakout from a PM conversation; the link is recorded there. */
  app.post<{Params:{id:string}}>("/api/planning/conversations/:id/breakouts",(req,reply)=>respond(reply,async()=>({ok:true,breakout:await planning.openBreakout(req.params.id,req.body)})));
  /** Start a refinement working session (a breakout holding the notes and their drafts). Creates no ticket. */
  app.post<{Params:{id:string}}>("/api/planning/conversations/:id/refinements",(req,reply)=>respond(reply,async()=>({ok:true,...await planning.startRefinementSession(req.params.id,req.body)})));
  /** Open an existing refinement session on its working surface, moving an inline session without duplicating it. */
  app.post<{Params:{id:string;sessionId:string}}>("/api/planning/conversations/:id/refinements/:sessionId/open",(req,reply)=>respond(reply,async()=>({ok:true,...await planning.openRefinementSession(req.params.id,req.params.sessionId)})));
  /** Send the reviewed summary back to the PM thread. Nothing is applied here. */
  app.post<{Params:{id:string}}>("/api/planning/breakouts/:id/return",(req,reply)=>respond(reply,async()=>({ok:true,breakout:await planning.returnBreakout(req.params.id,req.body)})));
  /** Alias of chat.send for a PM or breakout conversation. */
  app.post<{Params:{id:string}}>("/api/planning/conversations/:id/messages",(req,reply)=>respond(reply,async()=>{
    const body=messageSchema.parse(req.body);
    const {mode}=z.object({mode:ChatDeliveryMode.optional()}).parse(req.body??{});
    const result=await engine.send(await planning.chatRefFor(req.params.id),{text:body.text,attachments:body.attachments,requestKey:body.requestId,adapter:body.adapter,model:body.model,profileId:body.profileId,mode});
    const {duplicate:_duplicate,...turn}=result;
    return {ok:true,...turn};
  }));
  /** Alias of chat.stop. */
  app.post<{Params:{id:string}}>("/api/planning/conversations/:id/stop",(req,reply)=>respond(reply,async()=>{
    await engine.stop(await planning.chatRefFor(req.params.id));return {ok:true};
  }));
  app.post<{Params:{id:string;actionId:string}}>("/api/planning/conversations/:id/actions/:actionId",(req,reply)=>respond(reply,async()=>{
    const detail=await planning.detail(req.params.id);
    if(!detail.actions.some(a=>a.id===req.params.actionId))throw new Error("Action not found in this conversation");
    const input=z.object({decision:z.enum(["apply","dismiss"])}).parse(req.body);
    return input.decision==="apply"?planning.applyAction(req.params.actionId):planning.dismiss(req.params.actionId);
  }));
  /**
   * Bulk approve/reject refinement proposals by manual UI selection.
   *
   * It calls the same applyAction/dismiss path as a single proposal, so bulk
   * decisions have the same effect and each approval creates exactly one
   * ticket. The PM's `refine` tool uses the same service method for chat
   * instructions.
   */
  app.post<{Params:{id:string;sessionId:string}}>("/api/planning/conversations/:id/refinements/:sessionId/decisions",(req,reply)=>respond(reply,async()=>{
    const input=z.object({
      decision:z.enum(["apply","dismiss"]),
      actionIds:z.array(z.string().min(1)).min(1).optional(),
    }).parse(req.body??{});
    const detail=await planning.detail(req.params.id);
    if(!detail.refinements.some(session=>session.id===req.params.sessionId))throw new Error("Refinement session not found in this conversation");
    return planning.decideRefinement(
      req.params.id,
      req.params.sessionId,
      input.decision==="apply"?"approve":"reject",
      input.actionIds,
    );
  }));
  app.post("/api/planning/tools",(req,reply)=>respond(reply,async()=>{
    const auth=String(req.headers.authorization??"");
    return planning.tool(auth.startsWith("Bearer ")?auth.slice(7).trim():"",req.body);
  }));
}
