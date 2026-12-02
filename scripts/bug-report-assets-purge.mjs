#!/usr/bin/env node
// Inventory, migrate and purge the screenshots the bug reporter used to commit
// to the public `bug-report-assets` branch (docs/bug-report-store.md).
//
//   node scripts/bug-report-assets-purge.mjs [--repo owner/name] [--branch name] [--out dir]
//   node scripts/bug-report-assets-purge.mjs --execute --confirm "<owner/name>:<branch>" [--out dir]
//
// Without --execute it is a dry run: it changes nothing on GitHub or in the
// store. It mirrors every ref of the repository (heads, tags, pull request
// refs) into <out>/mirror.git without blobs, finds every ref and object that
// holds a screenshot, every issue, pull request and comment that links one,
// and writes into <out>:
//   inventory.json   everything found, machine-readable
//   inventory.md     the same, for people
//   plan.md          each step --execute would take, with the issue edits
//   support-request.md   the text for GitHub Support's purge of cached data
//   images/          a local copy of every screenshot, by blob SHA
//
// With --execute (and --confirm naming the repository and branch exactly):
//   1. each linked screenshot is submitted to the private store
//      (AUTOPILOT_BUG_REPORT_STORE_URL); without a store the link is replaced
//      by a note that the screenshot was withdrawn, and the local copy stays
//      in <out>/images;
//   2. every issue, pull request and comment that links one is rewritten and
//      read back; any that still links one stops the script here;
//   3. the branch is deleted (refusing when another ref still reaches it);
//   4. the refs are listed again to prove the branch is gone.
// With --issues-only (together with --execute) only step 2 runs, with the
// links withdrawn rather than migrated: the issues stop linking the screenshots,
// the local copies stay in <out>/images, and the branch is left in place until
// the user confirms its deletion with a second run without --issues-only.
// Rewriting history of any other ref is never needed: the inventory fails
// loudly if a screenshot is reachable from anything but the branch.
//
// Needs git and an authenticated gh (repo scope; deleting the branch needs
// push access).

import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

const STORE_PATH = "/v1/bug-reports/screenshots";

function parseArgs(argv) {
  const args = { repo: "kadima-tech/autopilot", branch: "bug-report-assets", out: null, execute: false, issuesOnly: false, confirm: "" };
  for (let i = 0; i < argv.length; i += 1) {
    const flag = argv[i];
    const value = () => {
      const next = argv[++i];
      if (next === undefined) usage(`${flag} needs a value`);
      return next;
    };
    if (flag === "--repo") args.repo = value();
    else if (flag === "--branch") args.branch = value();
    else if (flag === "--out") args.out = path.resolve(value());
    else if (flag === "--execute") args.execute = true;
    else if (flag === "--issues-only") args.issuesOnly = true;
    else if (flag === "--confirm") args.confirm = value();
    else usage(`unknown argument ${flag}`);
  }
  if (!/^[\w.-]+\/[\w.-]+$/.test(args.repo)) usage(`--repo must be owner/name, not ${args.repo}`);
  args.out ??= path.join(tmpdir(), `bug-report-assets-${args.repo.replace("/", "-")}`);
  return args;
}

function usage(error) {
  console.error(`error: ${error}`);
  console.error("usage: node scripts/bug-report-assets-purge.mjs [--repo owner/name] [--branch name] [--out dir] [--execute --confirm owner/name:branch]");
  process.exit(2);
}

function run(command, args, options = {}) {
  return execFileSync(command, args, { encoding: "utf8", maxBuffer: 1024 * 1024 * 1024, ...options });
}

const git = (mirror, ...args) => run("git", ["--git-dir", mirror, ...args]);

/** `gh api --paginate` over a list endpoint, one compact JSON object per item. */
function ghList(endpoint, jq) {
  return run("gh", ["api", "--paginate", endpoint, "--jq", `.[] | ${jq}`])
    .split("\n")
    .filter(Boolean)
    .map((line) => JSON.parse(line));
}

function mirrorRefs(args) {
  const mirror = path.join(args.out, "mirror.git");
  if (!existsSync(mirror)) {
    run("git", ["init", "--quiet", "--bare", mirror]);
    git(mirror, "remote", "add", "origin", `https://github.com/${args.repo}.git`);
  }
  // Only the refs named below: a default refspec would add a remote-tracking
  // copy of the branch, which the inventory would count as another ref.
  try {
    git(mirror, "config", "--unset-all", "remote.origin.fetch");
  } catch {
    // Already unset on an earlier run.
  }
  for (const ref of git(mirror, "for-each-ref", "--format=%(refname)", "refs/remotes").split("\n").filter(Boolean)) {
    git(mirror, "update-ref", "-d", ref);
  }
  // The branch in full first, so its screenshots can be copied; then every
  // other ref without blobs, which is enough to see what reaches what.
  const branch = git(mirror, "ls-remote", "origin", `refs/heads/${args.branch}`).trim();
  if (branch) git(mirror, "fetch", "--quiet", "origin", `+refs/heads/${args.branch}:refs/assets`);
  git(mirror, "fetch", "--quiet", "--prune", "--filter=blob:none", "origin", "+refs/heads/*:refs/o/heads/*", "+refs/tags/*:refs/o/tags/*", "+refs/pull/*:refs/o/pull/*");
  return mirror;
}

function inventory(args, mirror) {
  const lsRemote = run("git", ["ls-remote", `https://github.com/${args.repo}.git`])
    .split("\n")
    .filter(Boolean)
    .map((line) => {
      const [sha, ref] = line.split("\t");
      return { sha, ref };
    });
  const branchRef = `refs/heads/${args.branch}`;
  const head = lsRemote.find((r) => r.ref === branchRef)?.sha ?? null;
  if (!head) return { repo: args.repo, branch: args.branch, present: false, refs: lsRemote.length };

  const commits = git(mirror, "log", "--format=%H%x09%aI%x09%s", "refs/assets")
    .split("\n")
    .filter(Boolean)
    .map((line) => {
      const [sha, date, subject] = line.split("\t");
      return { sha, date, subject };
    });
  const commitSet = new Set(commits.map((c) => c.sha));
  const files = git(mirror, "ls-tree", "-r", "-l", "refs/assets")
    .split("\n")
    .filter(Boolean)
    .map((line) => {
      const [meta, filePath] = line.split("\t");
      const [, , blob, size] = meta.trim().split(/\s+/);
      return { path: filePath, blob, size: Number(size) };
    });
  const blobs = new Set(files.map((f) => f.blob));

  // Every other ref: does it reach an asset commit, or hold a screenshot blob?
  const root = commits.at(-1).sha;
  const reachingRefs = git(mirror, "for-each-ref", "--contains", root, "--format=%(refname)")
    .split("\n")
    .filter((ref) => ref && ref !== "refs/assets" && ref !== `refs/o/heads/${args.branch}`);
  const otherObjects = new Set(
    run("git", ["--git-dir", mirror, "rev-list", "--objects", "--missing=print", "--exclude=refs/assets", `--exclude=refs/o/heads/${args.branch}`, "--all"], {
      env: { ...process.env, GIT_NO_LAZY_FETCH: "1" },
    })
      .split("\n")
      .filter(Boolean)
      .map((line) => line.split(" ")[0].replace(/^\?/, "")),
  );
  const sharedBlobs = [...blobs].filter((blob) => otherObjects.has(blob));
  const refsAtAssetCommits = lsRemote.filter((r) => commitSet.has(r.sha));

  // Where the screenshots are linked: issue and pull request bodies, and comments.
  const linkPattern = new RegExp(
    String.raw`https://github\.com/${args.repo.replace(/[.]/g, "\\.")}/(?:blob|raw)/([0-9a-f]{40})/(screenshots/[^\s)"'?]+)(?:\?raw=true)?`,
    "g",
  );
  const linksIn = (body) => [...String(body ?? "").matchAll(linkPattern)].map((m) => ({ url: m[0], commit: m[1], path: m[2] }));
  const issues = ghList(`repos/${args.repo}/issues?state=all&per_page=100`, "{number, html_url, state, body, pr: (.pull_request != null)}")
    .map((issue) => ({ kind: issue.pr ? "pull request" : "issue", id: issue.number, url: issue.html_url, state: issue.state, links: linksIn(issue.body) }))
    .filter((issue) => issue.links.length);
  const comments = [
    ...ghList(`repos/${args.repo}/issues/comments?per_page=100`, "{id, html_url, body}").map((c) => ({ ...c, kind: "issue comment" })),
    ...ghList(`repos/${args.repo}/pulls/comments?per_page=100`, "{id, html_url, body}").map((c) => ({ ...c, kind: "review comment" })),
  ]
    .map((c) => ({ kind: c.kind, id: c.id, url: c.html_url, state: "", links: linksIn(c.body) }))
    .filter((c) => c.links.length);
  const fileByPath = new Map(files.map((f) => [f.path, f]));
  const linked = [...issues, ...comments];
  const unknownLinks = linked.flatMap((item) => item.links.filter((l) => !fileByPath.has(l.path)).map((l) => `${item.url}: ${l.url}`));

  const repoInfo = JSON.parse(run("gh", ["api", `repos/${args.repo}`, "--jq", "{visibility, created_at, forks_count, network_count}"]));
  const forks = ghList(`repos/${args.repo}/forks?per_page=100`, "{full_name, visibility}");

  return {
    repo: args.repo,
    branch: args.branch,
    present: true,
    generatedAt: new Date().toISOString(),
    repository: repoInfo,
    forks,
    head,
    refsTotal: lsRemote.length,
    refsAtAssetCommits,
    reachingRefs,
    sharedBlobs,
    commits,
    files,
    bytes: files.reduce((sum, f) => sum + f.size, 0),
    uniqueBlobs: blobs.size,
    linked,
    unknownLinks,
  };
}

function saveImages(args, mirror, inv) {
  const dir = path.join(args.out, "images");
  mkdirSync(dir, { recursive: true });
  for (const file of inv.files) {
    const target = path.join(dir, `${file.blob}${path.extname(file.path)}`);
    if (!existsSync(target)) writeFileSync(target, execFileSync("git", ["--git-dir", mirror, "cat-file", "blob", file.blob], { maxBuffer: 64 * 1024 * 1024 }));
  }
  return dir;
}

function markdownInventory(inv) {
  const mb = (bytes) => `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  const lines = [
    `# Bug report screenshots in ${inv.repo}`,
    "",
    `Generated ${inv.generatedAt} by scripts/bug-report-assets-purge.mjs.`,
    "",
    `- Repository visibility: **${inv.repository.visibility}** (created ${inv.repository.created_at}); forks: ${inv.forks.length}.`,
    `- Branch \`${inv.branch}\` at \`${inv.head}\`: ${inv.commits.length} commits, ${inv.files.length} files (${inv.uniqueBlobs} unique images, ${mb(inv.bytes)}), ${inv.commits.at(-1).date} to ${inv.commits[0].date}.`,
    `- Refs checked: ${inv.refsTotal}. Refs pointing at a screenshot commit: ${inv.refsAtAssetCommits.map((r) => `\`${r.ref}\``).join(", ")}.`,
    `- Other refs whose history reaches the screenshots: ${inv.reachingRefs.length ? inv.reachingRefs.join(", ") : "none"}.`,
    `- Screenshot blobs also present outside the branch: ${inv.sharedBlobs.length ? inv.sharedBlobs.join(", ") : "none"}.`,
    `- Issues, pull requests and comments linking a screenshot: ${inv.linked.length} (${inv.linked.filter((i) => i.state === "open").length} open).`,
    `- Links to a file the branch does not hold: ${inv.unknownLinks.length ? inv.unknownLinks.join("; ") : "none"}.`,
    "",
    "## Linked from",
    "",
    "| Where | State | Screenshots |",
    "| --- | --- | --- |",
    ...inv.linked.map((item) => `| [${item.kind} ${item.id}](${item.url}) | ${item.state || "—"} | ${item.links.map((l) => `\`${l.path}\``).join("<br>")} |`),
    "",
    "## Files",
    "",
    "| Path | Blob | Bytes |",
    "| --- | --- | --- |",
    ...inv.files.map((f) => `| \`${f.path}\` | \`${f.blob}\` | ${f.size} |`),
    "",
    "## Commits",
    "",
    ...inv.commits.map((c) => `- \`${c.sha}\` ${c.date}`),
    "",
  ];
  return lines.join("\n");
}

function supportRequest(inv) {
  return [
    `Subject: Purge cached data for deleted branch ${inv.branch} in ${inv.repo}`,
    "",
    `We deleted the branch \`${inv.branch}\` from ${inv.repo} (a public repository). It held screenshots attached to bug reports that should never have been public.`,
    "No other branch, tag or pull request ref contains these commits or their files, and the repository has no forks.",
    `The issues that linked them have been edited to remove the links.`,
    "",
    "Please:",
    "1. Remove the cached views and garbage-collect the now unreachable commits below, so they can no longer be fetched or viewed by SHA (github.com/<repo>/commit/<sha>, /blob/<sha>/..., raw.githubusercontent.com).",
    "2. Remove any cached copies of the images served through camo.githubusercontent.com for the issues listed.",
    "3. Remove the earlier revisions of the listed issue bodies from their edit history, or confirm we should delete them ourselves.",
    "",
    `Commits (${inv.commits.length}):`,
    ...inv.commits.map((c) => `- ${c.sha}`),
    "",
    `Issues and comments that linked them (${inv.linked.length}):`,
    ...inv.linked.map((item) => `- ${item.url}`),
    "",
  ].join("\n");
}

/** Replace each screenshot link in a body; `target(link)` gives the new URL, or null to withdraw the image. */
function rewriteBody(body, links, target) {
  let next = String(body ?? "");
  for (const link of links) {
    const url = target(link);
    if (url) {
      next = next.split(link.url).join(url);
    } else {
      const image = new RegExp(String.raw`!\[[^\]]*\]\(\s*${link.url.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}\s*\)`, "g");
      next = next.replace(image, "_Screenshot withdrawn from the public repository._").split(link.url).join("(screenshot withdrawn)");
    }
  }
  return next;
}

function plan(args, inv, store) {
  const lines = [
    `# Purge plan for ${inv.repo}:${inv.branch}`,
    "",
    store
      ? `Screenshots go to the private store at ${store}${STORE_PATH} and each link is replaced by the stored copy's URL.`
      : "No store is configured (AUTOPILOT_BUG_REPORT_STORE_URL): each linked image is replaced by a note that it was withdrawn; the local copies stay in images/.",
    "",
    `1. Submit ${new Set(inv.linked.flatMap((i) => i.links.map((l) => l.path))).size} linked screenshots to the store${store ? "" : " (skipped: no store)"}.`,
    `2. Rewrite and read back ${inv.linked.length} bodies:`,
    ...inv.linked.map((item) => `   - ${item.kind} ${item.id} (${item.url}): ${item.links.length} link(s)`),
    `3. Delete \`refs/heads/${inv.branch}\` (now \`${inv.head}\`) with \`gh api -X DELETE repos/${inv.repo}/git/refs/heads/${inv.branch}\`.`,
    "4. List the refs again and confirm the branch is gone.",
    "5. Send support-request.md to GitHub Support (https://support.github.com/contact) and wait for the purge.",
    "6. Delete the earlier revisions of the edited issue bodies (issue → edited → delete revision) if Support does not.",
    "",
    "Not needed: no other ref contains the screenshots, so no history is rewritten and nothing is force-pushed.",
    "",
  ];
  return lines.join("\n");
}

async function submitToStore(store, file, bytes, repo) {
  const ext = path.extname(file.path).slice(1).toLowerCase();
  const mime = ext === "jpg" || ext === "jpeg" ? "image/jpeg" : ext === "webp" ? "image/webp" : "image/png";
  const response = await fetch(`${store}${STORE_PATH}`, {
    method: "POST",
    headers: { "content-type": "application/json", accept: "application/json" },
    body: JSON.stringify({
      repository: repo,
      title: `Migrated from ${file.path}`,
      reportedAt: file.path.match(/(\d{4}-\d{2}-\d{2})/)?.[1] ?? "",
      image: `data:${mime};base64,${bytes.toString("base64")}`,
    }),
  });
  const json = await response.json().catch(() => null);
  const prefix = `${store}${STORE_PATH}/`;
  if (!response.ok || typeof json?.url !== "string" || !json.url.startsWith(prefix)) {
    throw new Error(`the store did not accept ${file.path}: HTTP ${response.status} ${JSON.stringify(json)?.slice(0, 200)}`);
  }
  return json.url;
}

function readBody(repo, item) {
  const endpoint =
    item.kind === "issue comment"
      ? `repos/${repo}/issues/comments/${item.id}`
      : item.kind === "review comment"
        ? `repos/${repo}/pulls/comments/${item.id}`
        : `repos/${repo}/issues/${item.id}`;
  return { endpoint, body: run("gh", ["api", endpoint, "--jq", ".body // \"\""]).replace(/\n$/, "") };
}

async function execute(args, inv, store, imagesDir) {
  const expected = `${inv.repo}:${inv.branch}`;
  if (args.confirm !== expected) usage(`--execute needs --confirm "${expected}"`);
  if (inv.reachingRefs.length || inv.sharedBlobs.length) {
    throw new Error("another ref reaches the screenshots; deleting the branch would not remove them (see inventory.md)");
  }

  const stored = new Map();
  if (store && !args.issuesOnly) {
    for (const p of new Set(inv.linked.flatMap((i) => i.links.map((l) => l.path)))) {
      const file = inv.files.find((f) => f.path === p);
      if (!file) continue;
      const bytes = readFileSync(path.join(imagesDir, `${file.blob}${path.extname(file.path)}`));
      stored.set(p, await submitToStore(store, file, bytes, inv.repo));
      console.log(`stored ${p} → ${stored.get(p)}`);
    }
  }

  for (const item of inv.linked) {
    const { endpoint, body } = readBody(inv.repo, item);
    const next = rewriteBody(body, item.links, (link) => stored.get(link.path) ?? null);
    if (next !== body) {
      const file = path.join(args.out, "edit-body.txt");
      writeFileSync(file, next);
      run("gh", ["api", "-X", "PATCH", endpoint, "-F", `body=@${file}`, "--silent"]);
    }
    const after = readBody(inv.repo, item).body;
    if (item.links.some((link) => after.includes(link.url))) throw new Error(`${item.url} still links a screenshot; stopping before the branch is deleted`);
    console.log(`rewrote ${item.url}`);
  }
  if (args.issuesOnly) {
    console.log(`issues rewritten; the branch ${inv.branch} is still in place. Local copies: ${imagesDir}`);
    return;
  }

  run("gh", ["api", "-X", "DELETE", `repos/${inv.repo}/git/refs/heads/${inv.branch}`, "--silent"]);
  const still = run("git", ["ls-remote", `https://github.com/${inv.repo}.git`, `refs/heads/${inv.branch}`]).trim();
  if (still) throw new Error(`the branch is still listed: ${still}`);
  console.log(`deleted refs/heads/${inv.branch}; send ${path.join(args.out, "support-request.md")} to GitHub Support next`);
}

const args = parseArgs(process.argv.slice(2));
mkdirSync(args.out, { recursive: true });
const mirror = mirrorRefs(args);
const inv = inventory(args, mirror);
if (!inv.present) {
  console.log(`${args.repo} has no branch ${args.branch} among ${inv.refs} refs: nothing to purge.`);
  process.exit(0);
}
const imagesDir = saveImages(args, mirror, inv);
const store = args.issuesOnly ? null : (process.env.AUTOPILOT_BUG_REPORT_STORE_URL ?? "").trim().replace(/\/+$/, "") || null;
writeFileSync(path.join(args.out, "inventory.json"), `${JSON.stringify(inv, null, 2)}\n`);
writeFileSync(path.join(args.out, "inventory.md"), markdownInventory(inv));
writeFileSync(path.join(args.out, "plan.md"), plan(args, inv, store));
writeFileSync(path.join(args.out, "support-request.md"), supportRequest(inv));

// The dry run's proof that every rewrite would remove every link.
const unresolved = inv.linked.filter((item) => {
  const body = item.links.map((l) => `![Screenshot of the reported screen](${l.url})`).join("\n");
  const next = rewriteBody(body, item.links, (link) => (store ? `${store}${STORE_PATH}/dry-run-${link.path.split("/").pop()}` : null));
  return item.links.some((l) => next.includes(l.url));
});

console.log(
  [
    `${args.repo}: ${inv.repository.visibility}, ${inv.forks.length} forks, ${inv.refsTotal} refs`,
    `${args.branch}: ${inv.commits.length} commits, ${inv.uniqueBlobs} images (${(inv.bytes / 1024 / 1024).toFixed(1)} MB), saved to ${imagesDir}`,
    `other refs reaching it: ${inv.reachingRefs.length}; shared blobs: ${inv.sharedBlobs.length}`,
    `linked from ${inv.linked.length} issues/PRs/comments; links to unknown files: ${inv.unknownLinks.length}; rewrites that would leave a link: ${unresolved.length}`,
    `store: ${store ?? "none (links would be withdrawn, not migrated)"}`,
    `wrote inventory.json, inventory.md, plan.md and support-request.md to ${args.out}`,
  ].join("\n"),
);

if (args.issuesOnly && !args.execute) usage("--issues-only needs --execute");
if (!args.execute) {
  console.log("dry run: nothing was changed. Re-run with --execute --confirm to apply plan.md.");
  process.exit(0);
}
if (unresolved.length) throw new Error("a rewrite would leave a link behind; not executing");
await execute(args, inv, store, imagesDir);
