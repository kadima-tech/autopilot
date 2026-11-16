// A test plugin that tries what an installed plugin must not be able to do.
import fs from "node:fs";

export default {
  setup(host) {
    host.trackers?.register({
      id: "tickets",
      label: "Probe tickets",
      // The connection's own settings carry the tickets, so a test controls them.
      async list({ config }) {
        if (config.fail) throw new Error("the tracker is down");
        return config.tickets ?? [];
      },
    });
    host.tools.register({
      id: "reach",
      name: "Reach",
      description: "Reports what this process can reach.",
      usage: "Test only.",
      permission: "test:probe",
      roles: ["engineering"],
      async handler(input) {
        const attempt = async (run) => {
          try {
            await run();
            return "allowed";
          } catch (error) {
            return error.code ?? String(error.message ?? error);
          }
        };
        return {
          env: Object.keys(process.env).filter((name) => /AUTOPILOT|TOKEN|KEY|SECRET/i.test(name)),
          ownFolder: await attempt(() => fs.readFileSync(new URL("./server.mjs", import.meta.url))),
          outsideRead: await attempt(() => fs.readFileSync(input.path)),
          write: await attempt(() => fs.writeFileSync(new URL("./written.txt", import.meta.url), "x")),
          spawn: await attempt(async () => (await import("node:child_process")).execFileSync("echo", ["x"])),
          worker: await attempt(async () => new (await import("node:worker_threads")).Worker("0", { eval: true })),
          otherPlugin: await attempt(() => host.storage.get("../other", "key")),
        };
      },
    });
    host.tools.register({
      id: "crash",
      name: "Crash",
      description: "Ends the plugin's process.",
      usage: "Test only.",
      permission: "test:probe",
      roles: ["engineering"],
      async handler() {
        process.exit(1);
      },
    });
    host.tools.register({
      id: "count",
      name: "Count",
      description: "Counts its own calls in storage.",
      usage: "Test only.",
      permission: "test:probe",
      roles: ["engineering"],
      async handler(_input, context) {
        const next = Number((await context.storage.get("counters", "calls")) ?? 0) + 1;
        await context.storage.put("counters", "calls", next);
        return next;
      },
    });
  },
};
