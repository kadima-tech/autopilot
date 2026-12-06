/*
 * The material a run was given, recorded once when the control plane leases
 * the run. This is a read model on the run itself: no second permissions
 * model, no second run store. It captures the project instructions, prompt,
 * pinned design, attachments, harness/model, advertised tool grants, the
 * commands and tools it could use without asking, credential presence
 * (never a value) and repository reach that the worker actually received at
 * that moment.
 */

import { readFile } from "node:fs/promises";
import path from "node:path";
import type {
  DesignHandoffReference,
  LeaseBilling,
  LeaseBrokerCapability,
  LeaseCredential,
  RunContextAccessGrant,
  RunContextDesign,
  RunContextSnapshot,
  RunContextToolGrant,
  RunContextWithheldTool,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { projectAccessInventory } from "./access-inventory";
import {
  playbookEntries,
  playbookMissingLabels,
  playbookRecords,
  projectPlaybook,
} from "./project-playbook";
import { toolApprovalPolicy } from "./tool-approval-policy";
import type { ResolvedToolGrants } from "./tools";

type Row = Record<string, any>;

/** The engineering tools a workstream run can expect the shared library to offer. */
const EXPECTED_WORKSTREAM_TOOLS = [
  { id: "pr.open", name: "Open pull request" },
  { id: "image.add", name: "Publish image" },
  { id: "memory.propose", name: "Propose memory" },
  { id: "discovery.record", name: "Record discovery" },
  { id: "playbook.record", name: "Record playbook entry" },
  { id: "investigate", name: "Investigate a computer or an app on it" },
] as const;

export interface RunContextAttachmentInput {
  id: string;
  name: string;
  mimeType: string;
  size: number;
  readable: boolean;
  reason: string | null;
}

export interface RunContextRepositoryInput {
  repo: Row | null;
  providerId: string | null;
  providerLabel: string | null;
  branch: string;
  baseBranch: string;
  baseSha: string | null;
  mode: string;
  push: boolean;
  openChangeRequest: boolean;
  forgeCredential: boolean;
}

export interface CaptureRunContextInput {
  runId: string;
  projectId: string;
  /** The project configuration the prompt was built from. */
  configuration: unknown;
  task: { title: string; objective: string; risk: string; design?: DesignHandoffReference | null };
  promptParts: string[];
  tools: ResolvedToolGrants;
  attachments: RunContextAttachmentInput[];
  design: DesignHandoffReference | null | undefined;
  adapter: string;
  model: string | null;
  profileId: string | null;
  runtimeId: string | null;
  resumeSession: boolean;
  conflictFix: boolean;
  billing: LeaseBilling | null;
  credential: LeaseCredential | null;
  broker: LeaseBrokerCapability | null;
  repository: RunContextRepositoryInput;
}

/** Read the stored file body for a materialised design; a missing path is not fatal to capture. */
async function designBody(file: string, inline: string | undefined): Promise<string | null> {
  if (typeof inline === "string") return inline;
  if (!path.isAbsolute(file)) return null;
  try {
    return await readFile(file, "utf8");
  } catch {
    return null;
  }
}

async function designSnapshot(design: DesignHandoffReference | null | undefined): Promise<RunContextDesign | null> {
  if (!design) return null;
  return {
    reviewId: design.reviewId,
    versionId: design.versionId,
    version: design.version,
    title: design.title,
    mode: design.mode,
    format: design.format,
    path: design.path,
    relativePath: design.relativePath ?? null,
    body: await designBody(design.path, design.body),
    asset: design.mock
      ? {
          path: design.mock.path,
          body: await designBody(design.mock.path, design.mock.body),
        }
      : null,
  };
}

/** The project instructions exactly as they reached the run. */
function instructions(configuration: unknown) {
  const playbook = projectPlaybook(configuration);
  return {
    playbook,
    entries: playbookEntries(playbook, playbookRecords(configuration)),
    missing: playbookMissingLabels(playbook),
  };
}

/** Tools the library held but this run did not get, each with a reason. */
async function withheldTools(
  db: Db,
  input: CaptureRunContextInput,
): Promise<RunContextWithheldTool[]> {
  const advertised = new Set(input.tools.grants.map((grant) => grant.id));
  const out = new Map<string, RunContextWithheldTool>();
  for (const grant of input.tools.effective) {
    if (advertised.has(grant.key)) continue;
    out.set(grant.key, {
      id: grant.key,
      name: grant.name,
      reason:
        grant.key === "pr.open" && !input.repository.repo?.remote_url
          ? "This run has no review remote, so it could not open a change request."
          : grant.handler
            ? "This run has no endpoint for this tool."
            : "This tool has no runtime handler.",
    });
  }

  const revoked = await db.rows<Row>(
    `select g.revoked_at, d.key, d.name
       from tool_grants g
       join tool_definitions d on d.id = g.tool_id
      where g.revoked_at is not null
        and ((g.scope_kind = 'role' and g.scope_id = $1) or (g.scope_kind = 'project' and g.scope_id = $2))
      order by d.key asc, g.revoked_at desc`,
    ["engineering", input.projectId],
  );
  for (const row of revoked) {
    const key = String(row.key);
    if (advertised.has(key)) continue;
    out.set(key, {
      id: key,
      name: String(row.name ?? key),
      reason: `Access was revoked${row.revoked_at ? ` on ${String(row.revoked_at).slice(0, 10)}` : ""} before this run started.`,
    });
  }

  // A tool the library never granted is still visibly absent from what a run
  // could reach; name only the engineering set, never the whole library.
  const definitions = await db.rows<Row>(
    `select key, name from tool_definitions where key = any($1)`,
    [EXPECTED_WORKSTREAM_TOOLS.map((tool) => tool.id)],
  );
  const names = new Map(definitions.map((row) => [String(row.key), String(row.name)]));
  for (const expected of EXPECTED_WORKSTREAM_TOOLS) {
    if (advertised.has(expected.id) || out.has(expected.id)) continue;
    out.set(expected.id, {
      id: expected.id,
      name: names.get(expected.id) ?? expected.name,
      reason: "Not granted to the engineering role for this project.",
    });
  }
  return [...out.values()].sort((a, b) => a.id.localeCompare(b.id));
}

function grantedTools(tools: ResolvedToolGrants): RunContextToolGrant[] {
  const effective = new Map(tools.effective.map((grant) => [grant.key, grant]));
  return tools.grants.flatMap((grant) => {
    const def = effective.get(grant.id);
    if (!def) return [];
    return [
      {
        id: grant.id,
        name: def.name,
        permission: def.permission,
        version: grant.version ?? def.version,
        scope: def.scopeKind,
        usage: grant.usage ?? null,
      },
    ];
  });
}

async function accessGrants(db: Db, projectId: string): Promise<RunContextAccessGrant[]> {
  const grants = await projectAccessInventory(db, projectId);
  return grants.map((grant) => ({
    id: grant.id,
    environment: grant.environment,
    identity: grant.identity,
    kind: grant.kind,
    scope: grant.readScope,
    state: grant.state,
    stateLabel: grant.stateLabel,
    revokedAt: grant.revokedAt,
    lastUsedAt: grant.lastUsedAt,
  }));
}

/**
 * Persist the run's starting context, once.
 *
 * A retry that re-leases the same run keeps the first capture: the record is
 * what the worker was first given, not a later reading of live settings.
 */
export async function captureRunContextSnapshot(db: Db, input: CaptureRunContextInput): Promise<void> {
  const [profile, runtime] = await Promise.all([
    input.profileId
      ? db.one<Row>(`select name from harness_profiles where id = $1`, [input.profileId])
      : Promise.resolve(null),
    input.runtimeId
      ? db.one<Row>(`select name from runtimes where id = $1`, [input.runtimeId])
      : Promise.resolve(null),
  ]);
  const project = instructions(input.configuration);
  const design = await designSnapshot(input.design);
  const repo = input.repository.repo;
  const snapshot: RunContextSnapshot = {
    capturedAt: new Date().toISOString(),
    prompt: {
      title: input.task.title,
      risk: input.task.risk,
      objective: input.task.objective,
      parts: input.promptParts,
      pluginInstructions: [...input.tools.instructions],
      pluginTools: input.tools.grants.flatMap((grant) =>
        grant.usage ? [{ id: grant.id, usage: grant.usage }] : [],
      ),
    },
    projectInstructions: {
      entries: project.entries,
      recordOffered: input.tools.grants.some((grant) => grant.id === "playbook.record"),
      missing: project.missing,
    },
    harness: {
      adapter: input.adapter,
      model: input.model ?? null,
      profileId: input.profileId,
      profileName: profile ? String(profile.name ?? "") || null : null,
      runtimeId: input.runtimeId,
      runtimeName: runtime ? String(runtime.name ?? "") || null : null,
      resumeSession: input.resumeSession,
      conflictFix: input.conflictFix,
    },
    tools: {
      granted: grantedTools(input.tools),
      withheld: await withheldTools(db, input),
      approvals: await toolApprovalPolicy(db, input.projectId, input.configuration),
    },
    credentials: {
      billing: input.billing
        ? { mode: input.billing.mode, label: input.billing.label, source: input.billing.source }
        : null,
      harness: input.credential
        ? {
            present: true,
            kind: input.credential.kind,
            envVar: input.credential.envVar,
            profileId: input.credential.profileId,
          }
        : input.profileId
          ? { present: false, kind: null, envVar: null, profileId: input.profileId }
          : null,
      broker: input.broker
        ? {
            present: true,
            accountId: input.broker.accountId,
            harnessId: input.broker.harnessId,
          }
        : null,
      access: await accessGrants(db, input.projectId),
    },
    repository: {
      id: repo ? String(repo.id) : null,
      name: repo ? String(repo.name ?? "") || null : null,
      remote: repo && typeof repo.remote_url === "string" ? repo.remote_url : null,
      provider: input.repository.providerId,
      providerLabel: input.repository.providerLabel,
      branch: input.repository.branch,
      baseBranch: input.repository.baseBranch,
      baseSha: input.repository.baseSha,
      mode: input.repository.mode,
      pushBranch: repo ? input.repository.branch : null,
      read: Boolean(repo),
      push: Boolean(repo) && input.repository.push,
      openChangeRequest: input.repository.openChangeRequest,
      forgeCredential: input.repository.forgeCredential,
    },
    design,
    attachments: input.attachments,
  };
  await db.rows(`update runs set context_snapshot = $2::jsonb where id = $1 and context_snapshot is null`, [
    input.runId,
    JSON.stringify(snapshot),
  ]);
}
