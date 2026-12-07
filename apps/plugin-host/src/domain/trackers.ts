import type { TrackerLabels } from "@autopilot/contracts";
import type { Db } from "../db";
import type { ProjectIntegrationDriver } from "./project-integrations";
import type { TicketImage, TicketImageFetch } from "./ticket-images";

type Row = Record<string, any>;

/** What one tracker connection did in a sync pass. Each tracker adds its own counters. */
export interface TrackerSyncSummary {
  integrationId: string;
  projectId: string;
  provider: string;
  errors: string[];
}

export interface TrackerSyncOptions {
  integrationId?: string;
  fetchImpl?: any;
  env?: NodeJS.ProcessEnv;
  maxIssues?: number;
  notify?: () => void;
}

/** The outcome of claiming a ticket for this install before work starts on it. */
export interface TrackerClaim {
  ok: boolean;
  claimed: boolean;
  /** Whether a failed claim must stop the start: true for a ticket this tracker owns. */
  required: boolean;
  error: string | null;
}

/** The ticket a change request delivers against, with the phrases its tracker closes or references it by. */
export interface DeliveryTicket {
  provider: string;
  /** What the title and body show (`#42`, `acme/web#42`, `ENG-123`). */
  reference: string;
  /** What the tracker's own closing phrase accepts. */
  key: string;
  url: string | null;
  /** `owner/repo` when the ticket lives in a repository, else null. */
  repository: string | null;
  /** The line that closes the ticket when the change merges, and the one that only references it. */
  closes: string;
  partOf: string;
}

/** How a workstream started from a tracker's ticket is tied back to it. */
export interface TrackerWorkLink {
  branch: string;
  /** Stored on the workstream as its `external_id`. */
  externalId: string;
}

/**
 * A tracker: a service whose tickets a project's board is kept in step with.
 * A plugin registers one; everything the control plane does with a tracker
 * (validating a connection, syncing, claiming a ticket, wording a pull
 * request) goes through this interface, never a tracker's name.
 */
export interface TrackerDriver<Config = any> extends ProjectIntegrationDriver<Config> {
  /** "The Linear ticket", "The GitHub issue": the subject of a sentence about one. */
  ticketNoun: string;
  /**
   * Its auto-start setting also governs cards that came from no tracker.
   * Linear's does: a project that turned automatic start off there means it
   * for the whole board.
   */
  governsLocalCards?: boolean;
  /** Whether moving a card to In Progress may start a worker under this connection's settings. */
  autoStart(config: Config): boolean;
  syncProject(db: Db, projectId: string, options: TrackerSyncOptions): Promise<{ integrations: TrackerSyncSummary[]; errors: string[] }>;
  syncAll(db: Db, options: Omit<TrackerSyncOptions, "integrationId" | "maxIssues">): Promise<{ integrations: number; errors: string[] }>;
  claim(db: Db, taskId: string, options: { notify?: () => void }): Promise<TrackerClaim>;
  /** The ticket a planning task carries, when it is one of this tracker's. */
  ticket?(task: Row, repositorySlug: string | null): DeliveryTicket | null;
  /** The branch and link for a workstream started from this tracker's ticket; null keeps the platform's own. */
  workLink?(task: Row, title: string, workstreamId: string): TrackerWorkLink | null;
  /**
   * The images a ticket's description embeds, downloaded with this tracker's
   * credential so a run can open them (see `ticket-images.ts`). Best effort:
   * an image it cannot fetch is left out, never an error.
   */
  ticketImages?(db: Db, task: Row, markdown: string, options?: { fetchImpl?: TicketImageFetch; env?: NodeJS.ProcessEnv }): Promise<TicketImage[]>;
}

let drivers = new Map<string, TrackerDriver>();

/** Replace the trackers in effect. Called whenever the plugins in effect change. */
export function setTrackers(next: TrackerDriver[]): void {
  drivers = new Map(next.map((driver) => [driver.provider, driver]));
}

export function trackerDriver(provider: string | null | undefined): TrackerDriver | undefined {
  return provider ? drivers.get(provider) : undefined;
}

export function trackers(): TrackerDriver[] {
  return [...drivers.values()];
}

/** The trackers in effect with the name each is shown under. */
export function trackerLabels(): TrackerLabels {
  return Object.fromEntries([...drivers.values()].map((driver) => [driver.provider, driver.label]));
}

/**
 * The tracker whose settings and claim apply to a card: the one the card came
 * from, else the one that governs cards from no tracker.
 */
export function trackerForTask(task: Row): TrackerDriver | undefined {
  return trackerDriver(task.external_source) ?? (task.external_source ? undefined : trackers().find((driver) => driver.governsLocalCards));
}

/** The local values of a card that a tracker sync compares with its snapshot. */
export interface TrackerLocalRow {
  title: string;
  objective: string;
  status: string;
  assignee_id: string | null;
}

/**
 * The condition a tracker's pull adds to its `update ... where id = $1`, so
 * it only writes over the local values it read. A sync reads the board once
 * and then talks to the tracker for seconds; a card the user moved meanwhile
 * must not be overwritten with the remote state it was compared against. A
 * skipped pull is decided again on the next pass, from the fresh row. Its
 * placeholders start at `$${first}`; append `params` to the update's own.
 */
export function unchangedLocalGuard(task: TrackerLocalRow, first: number): { sql: string; params: unknown[] } {
  const at = (offset: number) => `$${first + offset}`;
  return {
    sql: `and title is not distinct from ${at(0)} and objective is not distinct from ${at(1)}
          and status = ${at(2)} and assignee_id is not distinct from ${at(3)}`,
    params: [task.title, task.objective, task.status, task.assignee_id ?? null],
  };
}
