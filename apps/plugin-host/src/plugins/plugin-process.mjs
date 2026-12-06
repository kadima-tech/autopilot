// The process an installed plugin runs in. Plain JavaScript, no loader: it is
// started under Node's permission model with file access limited to this file
// and the plugin's own folder, an empty environment and no way to start
// another process, so everything it needs must be reachable from here.
//
// It speaks JSON over the fork channel. The control plane asks it to set the
// plugin up and to run its handlers; the plugin's host object turns each call
// (storage, logging) into a request back to the control plane.

import { pathToFileURL } from "node:url";

let nextId = 1;
const waiting = new Map();
const tools = new Map();
const trackers = new Map();
const harnesses = new Map();
const agents = [];
const workflow = [];
const turns = [];
let plugin = { id: "", version: "" };

function request(method, params) {
  const id = nextId++;
  return new Promise((resolve, reject) => {
    waiting.set(id, { resolve, reject });
    process.send({ kind: "request", id, method, params });
  });
}

const storage = {
  get: (collection, key) => request("storage.get", { collection, key }),
  put: (collection, key, value) => request("storage.put", { collection, key, value }),
  delete: (collection, key) => request("storage.delete", { collection, key }),
  list: (collection) => request("storage.list", { collection }),
};

function log(message) {
  process.send({ kind: "log", message: String(message).slice(0, 2000) });
}

const host = {
  get plugin() {
    return plugin;
  },
  storage,
  tools: {
    register(tool) {
      if (!tool || typeof tool.id !== "string" || typeof tool.handler !== "function") {
        throw new Error("A tool needs an id and a handler");
      }
      tools.set(tool.id, tool);
    },
  },
  trackers: {
    register(tracker) {
      if (!tracker || typeof tracker.id !== "string" || typeof tracker.list !== "function") {
        throw new Error("A tracker needs an id and a list function");
      }
      trackers.set(tracker.id, tracker);
    },
  },
  harnesses: {
    define(definition) {
      if (!definition || typeof definition.id !== "string" || typeof definition.name !== "string") {
        throw new Error("A harness needs an id and a name");
      }
      harnesses.set(definition.id, JSON.parse(JSON.stringify(definition)));
    },
  },
  agents: {
    extend(extension) {
      if (!extension || typeof extension.role !== "string" || typeof extension.instructions !== "string") {
        throw new Error("An agent extension needs a role and instructions");
      }
      agents.push({ role: extension.role, instructions: extension.instructions });
    },
  },
  workflow: {
    handle(handler) {
      if (!handler || typeof handler.agent !== "string" || typeof handler.capability !== "string" || typeof handler.event !== "string" || typeof handler.handle !== "function") {
        throw new Error("A workflow handler needs an agent, a capability, an event and a handle function");
      }
      workflow.push(handler);
    },
  },
  turns: {
    enqueue(input) {
      return request("turns.enqueue", input);
    },
    handle(handler) {
      if (!handler || typeof handler.agent !== "string" || typeof handler.onResult !== "function") {
        throw new Error("A node turn handler needs an agent and an onResult function");
      }
      turns.push(handler);
    },
  },
  log,
};

async function handle(method, params) {
  if (method === "setup") {
    plugin = params.plugin;
    tools.clear();
    trackers.clear();
    harnesses.clear();
    agents.length = 0;
    workflow.length = 0;
    turns.length = 0;
    const module = await import(pathToFileURL(params.entry).href);
    const definition = module.default;
    if (!definition || typeof definition.setup !== "function") {
      throw new Error("The plugin's entry module must default-export an object with setup(host)");
    }
    await definition.setup(host);
    return {
      tools: [...tools.values()].map(({ handler, ...descriptor }) => descriptor),
      trackers: [...trackers.values()].map(({ id, label }) => ({ id, label: String(label ?? id) })),
      harnesses: [...harnesses.values()],
      agents: [...agents],
      workflow: workflow.map(({ agent, capability, event }) => ({ agent, capability, event })),
      turns: turns.map(({ agent }) => ({ agent })),
    };
  }
  if (method === "tracker.list") {
    const tracker = trackers.get(params.id);
    if (!tracker) throw new Error(`This plugin has no tracker "${params.id}"`);
    const tickets = await tracker.list({ projectId: params.projectId, config: params.config ?? {}, storage, log });
    return Array.isArray(tickets) ? tickets : [];
  }
  if (method === "workflow.event") {
    const handler = workflow.find((entry) => entry.agent === params.agent && entry.event === params.event);
    if (!handler) throw new Error(`This plugin has no handler for ${params.event} on ${params.agent}`);
    return (await handler.handle({ projectId: params.projectId, payload: params.payload ?? {}, delivery: params.delivery, log })) ?? null;
  }
  if (method === "turns.result") {
    const handler = turns.find((entry) => entry.agent === params.agent);
    if (!handler) throw new Error(`This plugin has no turn handler for ${params.agent}`);
    return (await handler.onResult(params.result)) ?? null;
  }
  if (method === "tool") {
    const tool = tools.get(params.id);
    if (!tool) throw new Error(`This plugin has no tool "${params.id}"`);
    return (await tool.handler(params.input, { ...params.context, storage, log })) ?? null;
  }
  throw new Error(`Unknown request: ${method}`);
}

process.on("message", (message) => {
  if (message.kind === "response") {
    const entry = waiting.get(message.id);
    if (!entry) return;
    waiting.delete(message.id);
    if (message.error) entry.reject(new Error(message.error));
    else entry.resolve(message.result);
    return;
  }
  if (message.kind === "request") {
    handle(message.method, message.params).then(
      (result) => process.send({ kind: "response", id: message.id, result }),
      (error) =>
        process.send({
          kind: "response",
          id: message.id,
          error: error instanceof Error ? error.message : String(error),
        }),
    );
  }
});

process.on("disconnect", () => process.exit(0));
