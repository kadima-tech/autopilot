import { PlanningFocusSchema, type PlanningEvent, type PlanningFocus } from "@autopilot/contracts";

export interface PlanningPanelState { target: PlanningFocus; follow: boolean; lastSeq: number; pending: PlanningFocus | null; open: boolean }
export const initialPlanningPanel: PlanningPanelState = { target: { panel: "plan", reason: "" }, follow: true, lastSeq: 0, pending: null, open: true };
export type PanelAction = { type: "reset" } | { type: "event"; event: PlanningEvent } | { type: "navigate"; target: PlanningFocus } | { type: "follow" } | { type: "pause" } | { type: "toggle" };
/** Only structured focus events can move the panel. Replays never override a user's choice. */
export function planningPanelReducer(state: PlanningPanelState, action: PanelAction): PlanningPanelState {
  if (action.type === "reset") return { ...initialPlanningPanel };
  if (action.type === "navigate") return { ...state, target: action.target, follow: false, pending: null, open: true };
  if (action.type === "toggle") return { ...state, open: !state.open, follow: false };
  if (action.type === "pause") return { ...state, follow: false };
  if (action.type === "follow") return { ...state, follow: true, target: state.pending ?? state.target, pending: null, open: true };
  if (action.event.type !== "panel.focus" || action.event.seq <= state.lastSeq) return state;
  const parsed = PlanningFocusSchema.safeParse(action.event.payload);
  if (!parsed.success) return { ...state, lastSeq: action.event.seq };
  return state.follow
    ? { ...state, target: parsed.data, lastSeq: action.event.seq, pending: null, open: true }
    : { ...state, pending: parsed.data, lastSeq: action.event.seq };
}
export async function planningRequest<T>(path: string, method = "GET", body?: unknown, signal?: AbortSignal): Promise<T> {
  const response = await fetch(path, { method, headers: body === undefined ? undefined : { "content-type": "application/json" }, body: body === undefined ? undefined : JSON.stringify(body), signal });
  const data = await response.json();
  if (!response.ok || data.ok === false) throw new Error(data.error || "Planning request failed");
  return data as T;
}
