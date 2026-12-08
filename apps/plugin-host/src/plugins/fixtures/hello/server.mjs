// The Hello example as it was before plugins became WebAssembly: the Node
// plugin host still runs JavaScript plugins until it is removed.
// An example server plugin. It runs in its own process: it can read only this
// folder, and reaches the control plane only through `host`.
//
// For editor types, a TypeScript plugin can import `definePlugin` from
// `@autopilot/plugin-api` and compile to a file like this one.

export default {
  setup(host) {
    // Tell the engineering agent when to use the tools below. Needs the
    // "agents:extend" permission; a host without agent extensions has no `agents`.
    host.agents?.extend({
      role: "engineering",
      instructions:
        "This project keeps notes between runs. Before you start, read them with the recall tool; when you learn something a later run will need, keep it with the remember tool.",
    });
    host.tools.register({
      id: "remember",
      name: "Remember a note",
      description: "Keeps a short note for this project so a later run can read it.",
      usage: 'Keep a fact a later run will need. Input: {"text": "..."}.',
      permission: "notes:write",
      parameters: [{ name: "text", type: "string", description: "The note", required: true }],
      roles: ["engineering", "pm"],
      async handler(input, context) {
        const text = String(input?.text ?? "").trim();
        if (!text) throw new Error("A note needs text");
        const notes = (await context.storage.get("notes", context.projectId)) ?? [];
        notes.push({ text, role: context.role });
        await context.storage.put("notes", context.projectId, notes);
        return { saved: notes.length };
      },
    });
    host.tools.register({
      id: "recall",
      name: "Recall notes",
      description: "Reads the notes kept for this project.",
      usage: "Read the notes earlier runs kept for this project. No input.",
      permission: "notes:read",
      roles: ["engineering", "pm"],
      async handler(_input, context) {
        return { notes: (await context.storage.get("notes", context.projectId)) ?? [] };
      },
    });
  },
};
