/*
 * Handlers a node container registers for an event type.
 *
 * The dispatcher matches `agent` and `event`. It never matches a plugin id,
 * so two plugins that provide the same capability are interchangeable: the
 * project lists one container, and only that container's handler runs.
 */

import type { WorkflowDelivery } from "@autopilot/contracts";
import type { Db } from "../db";

export interface WorkflowDispatchContext {
  db: Db;
  projectId: string;
  payload: Record<string, unknown>;
  delivery: WorkflowDelivery;
}

export interface WorkflowHandler {
  agent: string;
  capability: string;
  event: string;
  handle(ctx: WorkflowDispatchContext): Promise<unknown>;
}

const builtin: WorkflowHandler[] = [];
let fromPlugins: WorkflowHandler[] = [];

/** A built-in surface registers the handler for its own container. */
export function registerWorkflowHandler(handler: WorkflowHandler): void {
  if (builtin.some((existing) => existing.agent === handler.agent && existing.event === handler.event)) return;
  builtin.push(handler);
}

/** Replaced on every plugin reload. Built-in module handlers stay. */
export function setPluginWorkflowHandlers(handlers: WorkflowHandler[]): void {
  fromPlugins = handlers;
}

export function workflowHandlers(agent: string, event: string): WorkflowHandler[] {
  return [...builtin, ...fromPlugins].filter((handler) => handler.agent === agent && handler.event === event);
}
