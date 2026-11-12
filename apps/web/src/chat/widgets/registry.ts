import { createElement, type ComponentType, type ReactNode } from "react";
import type { ChatEntry, PlanningFocus, WidgetKind } from "@autopilot/contracts";
import { FallbackWidget } from "./FallbackWidget";

/** Where a widget asks its surface to navigate; the surface decides what that means. */
export type WidgetTarget =
  | { kind: "conversation"; id: string }
  | { kind: "task"; id: string }
  | { kind: "focus"; focus: PlanningFocus }
  | { kind: "design.canvas" }
  | { kind: "design.option"; id: string; mode: "expand" | "reference" };

/** Everything a widget may do beyond rendering its data. Widgets never reach for the store. */
export interface WidgetCtx {
  decide(targetId: string, decision: string, ids?: string[]): unknown;
  busy: boolean;
  open(target: WidgetTarget): void;
}

export interface WidgetProps<Data = unknown> {
  entry: ChatEntry;
  data: Data;
  ctx: WidgetCtx;
}

export type WidgetRenderer = (props: WidgetProps) => ReactNode;

export type WidgetRegistry = Partial<Record<WidgetKind, WidgetRenderer>>;

export const INERT_WIDGET_CTX: WidgetCtx = {
  decide: () => undefined,
  busy: false,
  open: () => undefined,
};

/**
 * Adapts a typed widget component to the registry. `read` narrows the entry's
 * untyped data; data it rejects renders the fallback instead of throwing.
 */
export function defineWidget<Data>(
  Component: ComponentType<WidgetProps<Data>>,
  read: (data: unknown, entry: ChatEntry) => Data | null,
): WidgetRenderer {
  return function RegisteredWidget({ entry, data, ctx }: WidgetProps) {
    const parsed = read(data, entry);
    return parsed === null
      ? createElement(FallbackWidget, { entry })
      : createElement(Component, { entry, data: parsed, ctx });
  };
}

export function widgetFor(registry: WidgetRegistry, kind: WidgetKind): WidgetRenderer {
  return registry[kind] ?? FallbackWidget;
}

/** Renders a `kind: "widget"` entry through the registry; any other entry renders nothing. */
export function renderWidget(entry: ChatEntry, registry: WidgetRegistry, ctx: WidgetCtx): ReactNode {
  if (entry.kind !== "widget" || !entry.widget) return null;
  return createElement(widgetFor(registry, entry.widget.type), { entry, data: entry.widget.data, ctx });
}

export function asRecord(data: unknown): Record<string, any> | null {
  return data && typeof data === "object" && !Array.isArray(data) ? (data as Record<string, any>) : null;
}
