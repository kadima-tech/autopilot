import { execFile } from "node:child_process";
import { mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import { SEED_PROJECT } from "@autopilot/contracts/database";
import type { Db } from "./db";
import type { RepoManager } from "./domain/repo-manager";

const run = promisify(execFile);

const { project, repo, runtime, files: FILES } = SEED_PROJECT;
const PROJECT_ID = project.id;
const REPO_ID = repo.id;
const RUNTIME_ID = runtime.id;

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

  await git(["init", "-b", repo.defaultBranch], seedPath).catch(async () => {
    await git(["init"], seedPath);
    await git(["checkout", "-b", repo.defaultBranch], seedPath);
  });
  await git(["add", "-A"], seedPath);
  await git(["commit", "-m", repo.commitMessage], seedPath);

  await db.rows(`insert into projects (id, name, slug) values ($1,$2,$3)`, [PROJECT_ID, project.name, project.slug]);
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, remote_url, default_branch)
     values ($1,$2,$3,$4,$5,$6)`,
    [REPO_ID, PROJECT_ID, repo.name, repos.mirrorPath(REPO_ID), seedPath, repo.defaultBranch],
  );
  await repos.ensureMirror(REPO_ID, seedPath);

  await db.rows(
    `insert into runtimes (id, name, host, os, arch, capabilities, status, token)
     values ($1,$2,$3,$4,$5,$6::jsonb,'offline',$7)`,
    [
      RUNTIME_ID,
      runtime.name,
      runtime.host,
      process.platform,
      process.arch,
      JSON.stringify(runtime.capabilities),
      runtime.token,
    ],
  );

  console.log(`[seed] project=${PROJECT_ID} repo=${seedPath} runtime=${RUNTIME_ID}`);
}

export const SEED = { PROJECT_ID, REPO_ID, RUNTIME_ID, TOKEN: runtime.token };
