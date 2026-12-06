import type { PluginTool } from "@autopilot/plugin-api";
import type { Db } from "../../apps/plugin-host/src/db";
import { createLinearClient, linearConfigForProject, type FetchLike, type LinearClient } from "./linear";

/*
 * The project's Linear connection, passed through to its agents.
 *
 * The key stays on the control plane: an agent sends a GraphQL document and
 * gets Linear's data back. What an agent may do is three tools, granted by
 * role in the tool library like every other tool:
 *
 *   read     queries only; a mutation or subscription is refused
 *   comment  add a comment to one issue
 *   write    any document, mutations included
 *
 * By default an engineer reads and comments, and the project manager (and its
 * breakouts) also writes. The grants can be changed per role or per project.
 */

/** Larger answers are refused with a hint, so one query cannot flood an agent's context. */
export const LINEAR_TOOL_RESULT_MAX = 100_000;

/**
 * The operation types a GraphQL document defines. Only the top level is
 * read, outside strings, comments, selection sets and argument lists, so a
 * field or argument that happens to be called `mutation` is not one.
 */
export function graphqlOperationTypes(document: string): Set<string> {
  const types = new Set<string>();
  let depth = 0;
  let index = 0;
  let startOfDefinition = true;
  while (index < document.length) {
    const char = document[index]!;
    if (char === "#") {
      while (index < document.length && document[index] !== "\n") index++;
      continue;
    }
    if (char === '"') {
      const block = document.startsWith('"""', index);
      index += block ? 3 : 1;
      while (index < document.length) {
        if (block && document.startsWith('"""', index)) {
          index += 3;
          break;
        }
        if (!block && document[index] === "\\") {
          index += 2;
          continue;
        }
        if (!block && document[index] === '"') {
          index += 1;
          break;
        }
        index++;
      }
      continue;
    }
    if (char === "{" || char === "(" || char === "[") {
      // A selection set opened at the top level with no keyword is a query.
      if (depth === 0 && char === "{" && startOfDefinition) types.add("query");
      depth++;
      index++;
      continue;
    }
    if (char === "}" || char === ")" || char === "]") {
      depth = Math.max(0, depth - 1);
      if (depth === 0 && char === "}") startOfDefinition = true;
      index++;
      continue;
    }
    if (/[A-Za-z_]/.test(char)) {
      let end = index + 1;
      while (end < document.length && /[A-Za-z0-9_]/.test(document[end]!)) end++;
      const word = document.slice(index, end);
      if (depth === 0 && startOfDefinition) {
        if (word === "query" || word === "mutation" || word === "subscription") types.add(word);
        startOfDefinition = false;
      }
      index = end;
      continue;
    }
    index++;
  }
  return types;
}

interface GraphqlInput {
  query: string;
  variables: Record<string, unknown>;
}

function record(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : {};
}

function graphqlInput(input: unknown): GraphqlInput | { error: string } {
  const raw = record(input);
  const query = typeof raw.query === "string" ? raw.query.trim() : "";
  if (!query) return { error: "Pass the GraphQL document as query." };
  let variables = raw.variables ?? {};
  if (typeof variables === "string") {
    try {
      variables = JSON.parse(variables);
    } catch {
      return { error: "variables must be a JSON object." };
    }
  }
  if (!variables || typeof variables !== "object" || Array.isArray(variables)) {
    return { error: "variables must be a JSON object." };
  }
  return { query, variables: variables as Record<string, unknown> };
}

function bounded(data: unknown): unknown {
  const size = JSON.stringify(data ?? null).length;
  if (size <= LINEAR_TOOL_RESULT_MAX) return { data };
  return {
    error: `Linear answered with ${size} characters, more than the ${LINEAR_TOOL_RESULT_MAX} an agent is sent. Select fewer fields or pass first: to page.`,
  };
}

const NO_CONNECTION = {
  state: "no_connection",
  error: "This project has no Linear connection with an API key. It is connected in the project's integrations.",
};

/** The three Linear tools, working through each calling project's own connection. */
export function linearAgentTools(db: Db, fetchImpl: FetchLike = (input, init) => fetch(input, init)): PluginTool[] {
  const client = async (projectId: string): Promise<LinearClient | null> => {
    const config = await linearConfigForProject(db, projectId);
    return config ? createLinearClient(config, fetchImpl) : null;
  };
  const available = async ({ projectId }: { projectId: string }) => Boolean(await linearConfigForProject(db, projectId));
  const variablesParameter = {
    name: "variables",
    type: "object" as const,
    description: "The document's variables.",
    required: false,
  };

  return [
    {
      id: "read",
      name: "Read Linear",
      description: "Query the project's Linear workspace (issues, comments, projects, cycles, teams) with its existing connection. Read only.",
      usage:
        'autopilot tool autopilot.linear.read \'{"query":"query($id: String!) { issue(id: $id) { identifier title description state { name } comments { nodes { body user { name } } } } }","variables":{"id":"ENG-12"}}\' — runs a GraphQL query against Linear\'s API with the project\'s connection and returns {data}. An issue id may be its identifier (ENG-12). Mutations are refused here.',
      permission: "linear:read",
      parameters: [
        { name: "query", type: "string", description: "A GraphQL query document (no mutations).", required: true },
        variablesParameter,
      ],
      roles: ["engineering", "pm", "breakout"],
      available,
      async handler(input, context) {
        const parsed = graphqlInput(input);
        if ("error" in parsed) return parsed;
        const types = graphqlOperationTypes(parsed.query);
        if (types.has("mutation") || types.has("subscription")) {
          return {
            state: "refused",
            error: "This tool only reads. Changing Linear needs the autopilot.linear.write tool, which this agent is not granted; to leave a note on an issue use autopilot.linear.comment.",
          };
        }
        const linear = await client(context.projectId);
        if (!linear) return NO_CONNECTION;
        return bounded(await linear.query(parsed.query, parsed.variables));
      },
    },
    {
      id: "comment",
      name: "Comment on a Linear issue",
      description: "Add a comment to one issue in the project's Linear workspace.",
      usage:
        'autopilot tool autopilot.linear.comment \'{"issue":"ENG-12","body":"Markdown comment"}\' — posts the comment as the project\'s Linear connection and returns {issue, comment:{id,url}}.',
      permission: "linear:comment",
      parameters: [
        { name: "issue", type: "string", description: "The issue's identifier (ENG-12) or id.", required: true },
        { name: "body", type: "string", description: "The comment, in Markdown.", required: true },
      ],
      roles: ["engineering", "pm", "breakout"],
      available,
      async handler(input, context) {
        const raw = record(input);
        const issue = typeof raw.issue === "string" ? raw.issue.trim() : "";
        const body = typeof raw.body === "string" ? raw.body.trim() : "";
        if (!issue || !body) return { error: "Pass the issue (ENG-12 or its id) and the comment body." };
        const linear = await client(context.projectId);
        if (!linear) return NO_CONNECTION;
        const found = await linear.query<{ issue: { id: string; identifier: string } | null }>(
          /* graphql */ `query CommentIssue($id: String!) { issue(id: $id) { id identifier } }`,
          { id: issue },
        );
        if (!found?.issue?.id) return { state: "not_found", error: `Linear has no issue "${issue}" this connection can see.` };
        const created = await linear.query<{ commentCreate: { success: boolean; comment: { id: string; url: string } | null } }>(
          /* graphql */ `mutation AgentComment($input: CommentCreateInput!) {
            commentCreate(input: $input) { success comment { id url } }
          }`,
          { input: { issueId: found.issue.id, body } },
        );
        if (!created?.commentCreate?.success || !created.commentCreate.comment) {
          throw new Error("Linear did not create the comment");
        }
        context.log(`commented on ${found.issue.identifier}`);
        return { issue: found.issue.identifier, comment: created.commentCreate.comment };
      },
    },
    {
      id: "write",
      name: "Change Linear",
      description:
        "Run any GraphQL query or mutation against the project's Linear workspace with its existing connection: create, update and move issues, projects and cycles.",
      usage:
        'autopilot tool autopilot.linear.write \'{"query":"mutation($id: String!, $input: IssueUpdateInput!) { issueUpdate(id: $id, input: $input) { success issue { identifier state { name } } } }","variables":{"id":"ENG-12","input":{"title":"New title"}}}\' — runs a GraphQL query or mutation against Linear\'s API with the project\'s connection and returns {data}. Issues synced to the board follow on the next sync.',
      permission: "linear:write",
      parameters: [
        { name: "query", type: "string", description: "A GraphQL query or mutation document.", required: true },
        variablesParameter,
      ],
      roles: ["pm", "breakout"],
      available,
      async handler(input, context) {
        const parsed = graphqlInput(input);
        if ("error" in parsed) return parsed;
        const linear = await client(context.projectId);
        if (!linear) return NO_CONNECTION;
        const result = await linear.query(parsed.query, parsed.variables);
        if (graphqlOperationTypes(parsed.query).has("mutation")) context.log("ran a Linear mutation");
        return bounded(result);
      },
    },
  ];
}

