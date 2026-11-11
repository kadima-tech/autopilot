import type { FastifyInstance, FastifyReply } from "fastify";
import { z } from "zod";
import type { PlanningService } from "./domain/planning";
import type { WorkerHub } from "./domain/worker-hub";

export function registerPlanningRoutes(app: FastifyInstance, planning: PlanningService, hub: WorkerHub) {
  const respond = async (reply: FastifyReply, fn: () => Promise<unknown>) => {
    try { return await fn(); } catch(err) {
      const error=err instanceof Error?err.message:String(err);
      return reply.code(/not found/i.test(error)?404:/token/i.test(error)?401:400).send({ok:false,error});
    }
  };
  app.get<{Params:{projectId:string}}>("/api/projects/:projectId/planning",(req,reply)=>respond(reply,async()=>({conversations:await planning.list(req.params.projectId),settings:await planning.settings(req.params.projectId),plan:await planning.plan(req.params.projectId),breakouts:await planning.breakouts(req.params.projectId)})));
  app.post<{Params:{projectId:string}}>("/api/projects/:projectId/planning",(req,reply)=>respond(reply,async()=>{
    const body=z.object({title:z.string().trim().min(1).max(160).default("Project manager")}).parse(req.body??{});
    return {ok:true,conversation:await planning.create(req.params.projectId,body.title)};
  }));
  app.put<{Params:{projectId:string}}>("/api/projects/:projectId/planning/settings",(req,reply)=>respond(reply,async()=>({ok:true,settings:await planning.saveSettings(req.params.projectId,req.body)})));
  /**
   * Open a breakout from one PM conversation. The problem is its first user
   * message; the response may carry a warning when no harness is online, but
   * the breakout itself is still created and can be sent to later.
   */
  app.post<{Params:{projectId:string}}>("/api/projects/:projectId/planning/breakouts",(req,reply)=>respond(reply,async()=>{
    const result=await planning.createBreakout(req.params.projectId,req.body);hub.wake();return {ok:true,...result};
  }));
  app.get<{Params:{id:string};Querystring:{before?:string}}>("/api/planning/conversations/:id",(req,reply)=>respond(reply,()=>planning.detail(req.params.id,req.query.before?z.coerce.number().int().positive().parse(req.query.before):undefined)));
  app.post<{Params:{id:string}}>("/api/planning/conversations/:id/messages",(req,reply)=>respond(reply,async()=>{
    const result=await planning.message(req.params.id,req.body);hub.wake();return {ok:true,...result};
  }));
  /**
   * Return a breakout's reviewed findings to its PM thread. Selected ticket
   * proposals stay pending; this route never creates a ticket or starts work.
   */
  app.post<{Params:{id:string}}>("/api/planning/conversations/:id/breakout/return",(req,reply)=>respond(reply,async()=>({...await planning.returnBreakout(req.params.id,req.body)})));
  app.post<{Params:{id:string}}>("/api/planning/conversations/:id/stop",(req,reply)=>respond(reply,async()=>{
    const t=await planning.cancel(req.params.id);if(t)hub.cancelPlanningRun(t.id,t.runtime_id);return {ok:true};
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
