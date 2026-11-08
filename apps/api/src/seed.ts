import { execFile } from "node:child_process";
import { mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import type { Db } from "./db";
import type { RepoManager } from "./domain/repo-manager";

const run = promisify(execFile);

const PROJECT_ID = "proj_notes";
const REPO_ID = "repo_notes";
const RUNTIME_ID = "rt_local";

const FILES: Record<string, string> = {
  "package.json": JSON.stringify(
    {
      name: "notes-api",
      version: "1.0.0",
      private: true,
      type: "module",
      scripts: { test: "node --test", start: "node src/server.js" },
    },
    null,
    2,
  ),
  "README.md": `# notes-api

Small demo service used to exercise the agent execution pipeline.

## Layout

\`\`\`
src/store.js   in-memory note store
src/api.js     request handlers
test/          node:test suites
\`\`\`

## Tests

\`\`\`sh
node --test test/
\`\`\`
`,
  "src/store.js": `export class NoteStore {
  #notes = new Map();
  #nextId = 1;

  create({ title, body = "" }) {
    if (!title || !title.trim()) throw new Error("title is required");
    const id = String(this.#nextId++);
    const note = { id, title: title.trim(), body, createdAt: new Date().toISOString() };
    this.#notes.set(id, note);
    return note;
  }

  get(id) {
    return this.#notes.get(String(id)) ?? null;
  }

  list() {
    return [...this.#notes.values()];
  }

  remove(id) {
    return this.#notes.delete(String(id));
  }
}
`,
  "src/api.js": `import { NoteStore } from "./store.js";

export function createApi(store = new NoteStore()) {
  return {
    store,
    createNote(input) {
      return { status: 201, body: store.create(input) };
    },
    getNote(id) {
      const note = store.get(id);
      return note ? { status: 200, body: note } : { status: 404, body: { error: "not found" } };
    },
    listNotes() {
      return { status: 200, body: store.list() };
    },
  };
}
`,
  "test/store.test.js": `import test from "node:test";
import assert from "node:assert/strict";
import { NoteStore } from "../src/store.js";

test("creates a note with an id", () => {
  const store = new NoteStore();
  const note = store.create({ title: "first" });
  assert.equal(note.title, "first");
  assert.ok(note.id);
});

test("rejects a blank title", () => {
  const store = new NoteStore();
  assert.throws(() => store.create({ title: "  " }));
});

test("lists and removes notes", () => {
  const store = new NoteStore();
  const a = store.create({ title: "a" });
  store.create({ title: "b" });
  assert.equal(store.list().length, 2);
  assert.equal(store.remove(a.id), true);
  assert.equal(store.list().length, 1);
});
`,
};

async function git(args: string[], cwd: string) {
  return run("git", args, {
    cwd,
    env: {
      ...process.env,
      GIT_AUTHOR_NAME: "Seed",
      GIT_AUTHOR_EMAIL: "seed@localhost",
      GIT_COMMITTER_NAME: "Seed",
      GIT_COMMITTER_EMAIL: "seed@localhost",
    },
  });
}

/**
 * Seeds a project, a real git repo, and a local runtime. Idempotent: if a
 * project already exists we leave the database strictly alone.
 */
export async function ensureSeed(db: Db, repos: RepoManager, dataDir: string) {
  const existing = await db.one(`select id from projects limit 1`);
  if (existing) return;

  const seedPath = path.join(dataDir, "seed", "notes-api");
  for (const [rel, content] of Object.entries(FILES)) {
    const target = path.join(seedPath, rel);
    await mkdir(path.dirname(target), { recursive: true });
    await writeFile(target, content, "utf8");
  }

  await git(["init", "-b", "main"], seedPath).catch(async () => {
    await git(["init"], seedPath);
    await git(["checkout", "-b", "main"], seedPath);
  });
  await git(["add", "-A"], seedPath);
  await git(["commit", "-m", "Initial notes API"], seedPath);

  await db.rows(`insert into projects (id, name, slug) values ($1,$2,$3)`, [PROJECT_ID, "Notes API", "notes-api"]);
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, remote_url, default_branch)
     values ($1,$2,$3,$4,$5,$6)`,
    [REPO_ID, PROJECT_ID, "notes-api", repos.mirrorPath(REPO_ID), seedPath, "main"],
  );
  await repos.ensureMirror(REPO_ID, seedPath);

  await db.rows(
    `insert into runtimes (id, name, host, os, arch, capabilities, status, token)
     values ($1,$2,$3,$4,$5,$6::jsonb,'offline',$7)`,
    [
      RUNTIME_ID,
      "local-runtime",
      "localhost",
      process.platform,
      process.arch,
      JSON.stringify({
        adapters: ["scripted", "opencode"],
        models: ["scripted/deterministic", "deepseek/deepseek-chat"],
        cwdWorktrees: true,
      }),
      "dev-local-token",
    ],
  );

  console.log(`[seed] project=${PROJECT_ID} repo=${seedPath} runtime=${RUNTIME_ID}`);
}

export const SEED = { PROJECT_ID, REPO_ID, RUNTIME_ID, TOKEN: "dev-local-token" };
