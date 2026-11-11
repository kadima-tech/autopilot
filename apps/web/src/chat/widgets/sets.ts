import type { ChatSurface, ImageOutput } from "@autopilot/contracts";
import type { DiffPayload } from "../../lib/api";
import { ApprovalNote } from "./ApprovalNote";
import { ChangeNote } from "./ChangeNote";
import { DiffWidget } from "./DiffWidget";
import { FileChanged } from "./FileChanged";
import { GitCommit } from "./GitCommit";
import { ImageWidget } from "./ImageWidget";
import { asRecord, defineWidget, type WidgetRegistry } from "./registry";
import { RunProgress } from "./RunProgress";
import { RunStatus, type RunStatusData } from "./RunStatus";
import { TestResult } from "./TestResult";
import { ToolCall } from "./ToolCall";

const RUN_STATUSES = new Set(["completed", "failed", "stalled", "cancelled"]);

function readRunStatus(data: unknown): RunStatusData | null {
  const record = asRecord(data);
  return record && RUN_STATUSES.has(record.status) && asRecord(record.payload) ? (record as RunStatusData) : null;
}

function readImage(data: unknown): { image: ImageOutput | null } | null {
  const record = asRecord(data);
  return record && "image" in record ? { image: (record.image as ImageOutput | null) ?? null } : null;
}

function readDiff(data: unknown): DiffPayload | null {
  const record = asRecord(data);
  return record && typeof record.patch === "string" ? (record as DiffPayload) : null;
}

function readCommit(data: unknown): Record<string, any> | null {
  const record = asRecord(data);
  return record && typeof record.sha === "string" ? record : null;
}

export const engineeringWidgets: WidgetRegistry = {
  "approval": defineWidget(ApprovalNote, asRecord),
  "run.status": defineWidget(RunStatus, readRunStatus),
  "run.progress": defineWidget(RunProgress, asRecord),
  "tool.call": defineWidget(ToolCall, asRecord),
  "diff": defineWidget(DiffWidget, readDiff),
  "file.changed": defineWidget(FileChanged, asRecord),
  "git.commit": defineWidget(GitCommit, readCommit),
  "test.result": defineWidget(TestResult, asRecord),
  "image": defineWidget(ImageWidget, readImage),
  "change": defineWidget(ChangeNote, asRecord),
};

export const WIDGET_SETS: Record<ChatSurface, WidgetRegistry> = {
  workstream: engineeringWidgets,
  planning: {},
  breakout: {},
  design: {},
};
