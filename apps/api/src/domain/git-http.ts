import { execFile, spawn } from "node:child_process";
import { createHash, timingSafeEqual } from "node:crypto";
import { existsSync } from "node:fs";
import { chmod, mkdir, writeFile } from "node:fs/promises";
import type { IncomingMessage, ServerResponse } from "node:http";
import path from "node:path";
import { promisify } from "node:util";
import { gitConfigEnv, type GitConfigEntry } from "@autopilot/contracts";

const run = promisify(execFile);

/** What one lease token may do on one repository's mirror. */
export interface GitGrant {
  repoId: string;
  runId: string;
  /** The workstream branch; advertised to pushes so they send only new objects. */
  branchRef: string;
  /** Refs advertised to (and fetchable by) the worker. */
  readRefs: string[];
  /** The only ref a push may create or move. */
  pushRef: string;
  /** Fetch only: a checkout lease's token can never push. */
  readOnly?: boolean;
}

/** Compare two tokens in constant time. */
export function sameToken(left: string, right: string): boolean {
  const a = createHash("sha256").update(left).digest();
  const b = createHash("sha256").update(right).digest();
  return timingSafeEqual(a, b);
}

export type GitAuthorizer = (token: string, repoId: string) => GitGrant | null | Promise<GitGrant | null>;

export type GitService = "git-upload-pack" | "git-receive-pack";

/**
 * Rejects every ref update except the lease's push ref, and every deletion.
 *
 * Git's own `receive.hideRefs` also refuses hidden refs, but the workstream
 * branch must stay advertised so a push sends only new objects, so the branch
 * itself is guarded here.
 */
const PRE_RECEIVE = `#!/bin/sh
# Installed by Autopilot for pushes through /api/git (apps/api/src/domain/git-http.ts).
if [ -z "$AUTOPILOT_PUSH_REF" ]; then
  echo "autopilot: this repository accepts pushes only through a lease" >&2
  exit 1
fi
status=0
while read -r old new ref; do
  if [ "$ref" != "$AUTOPILOT_PUSH_REF" ]; then
    echo "autopilot: this lease may push only $AUTOPILOT_PUSH_REF, not $ref" >&2
    status=1
  fi
  case "$new" in
    *[!0]*) ;;
    *) echo "autopilot: deleting $ref is not allowed" >&2; status=1 ;;
  esac
done
exit $status
`;

/** Where `git http-backend` lives, or null when this git has none. */
export async function findHttpBackend(): Promise<string | null> {
  try {
    const { stdout } = await run("git", ["--exec-path"]);
    const backend = path.join(stdout.trim(), "git-http-backend");
    return existsSync(backend) ? backend : null;
  } catch {
    return null;
  }
}

function presentedToken(req: IncomingMessage): string | null {
  const header = String(req.headers.authorization ?? "");
  if (header.startsWith("Bearer ")) return header.slice(7).trim() || null;
  if (header.startsWith("Basic ")) {
    // Git credential helpers speak Basic; the password is the token.
    const decoded = Buffer.from(header.slice(6).trim(), "base64").toString("utf8");
    const colon = decoded.indexOf(":");
    return (colon >= 0 ? decoded.slice(colon + 1) : decoded) || null;
  }
  return null;
}

/**
 * Smart-HTTP access to the control plane's bare mirrors for `git` transport
 * workers, through `git http-backend`.
 *
 * Every request needs a lease token, which scopes it to one repository:
 * fetches see only the lease's refs, pushes may write only its push ref, and
 * the token stops working when the lease ends, expires or is re-granted.
 * Only the smart protocol's three paths are served; the dumb protocol's raw
 * file access is never reachable.
 */
export class GitHttpBackend {
  constructor(
    private readonly reposDir: string,
    private readonly hooksDir: string,
    private readonly backend: string,
    private readonly authorize: GitAuthorizer,
  ) {}

  static async create(dataDir: string, authorize: GitAuthorizer): Promise<GitHttpBackend | null> {
    const backend = await findHttpBackend();
    if (!backend) return null;
    const hooksDir = path.join(path.resolve(dataDir), "git-hooks");
    await mkdir(hooksDir, { recursive: true });
    const hook = path.join(hooksDir, "pre-receive");
    await writeFile(hook, PRE_RECEIVE, "utf8");
    await chmod(hook, 0o755);
    return new GitHttpBackend(path.join(path.resolve(dataDir), "repos"), hooksDir, backend, authorize);
  }

  /**
   * Serve one request for `<repoId>.git/<rest>`. Returns false when the path is
   * not part of the smart protocol, so the caller can 404.
   */
  async handle(req: IncomingMessage, res: ServerResponse, repo: string, rest: string, query: string): Promise<boolean> {
    const repoId = /^([A-Za-z0-9_.-]+)\.git$/.exec(repo)?.[1];
    const service = this.serviceFor(req.method ?? "", rest, query);
    if (!repoId || repoId.startsWith(".") || !service) return false;

    const token = presentedToken(req);
    const grant = token ? await this.authorize(token, repoId) : null;
    if (!grant) {
      res.writeHead(401, { "WWW-Authenticate": 'Basic realm="autopilot"', "Content-Type": "text/plain" });
      res.end("A current lease token for this repository is required.\n");
      return true;
    }
    if (grant.readOnly && service === "git-receive-pack") {
      res.writeHead(403, { "Content-Type": "text/plain" });
      res.end("This lease may only fetch.\n");
      return true;
    }
    if (!existsSync(path.join(this.reposDir, `${repoId}.git`))) {
      res.writeHead(404, { "Content-Type": "text/plain" });
      res.end("No such repository.\n");
      return true;
    }
    await this.proxy(req, res, repoId, rest, query, service, grant);
    return true;
  }

  private serviceFor(method: string, rest: string, query: string): GitService | null {
    if (method === "GET" && rest === "info/refs") {
      const service = new URLSearchParams(query).get("service");
      return service === "git-upload-pack" || service === "git-receive-pack" ? service : null;
    }
    if (method === "POST" && (rest === "git-upload-pack" || rest === "git-receive-pack")) return rest;
    return null;
  }

  private config(service: GitService, grant: GitGrant): GitConfigEntry[] {
    const config: GitConfigEntry[] = [
      ["http.getanyfile", "false"],
      ["http.uploadpack", "true"],
      ["http.receivepack", service === "git-receive-pack" ? "true" : "false"],
      ["core.hooksPath", this.hooksDir],
      ["uploadpack.hideRefs", "refs/"],
      ["receive.hideRefs", "refs/"],
      ["receive.advertisePushOptions", "false"],
    ];
    for (const ref of grant.readRefs) config.push(["uploadpack.hideRefs", `!${ref}`]);
    for (const ref of new Set([grant.branchRef, grant.pushRef])) config.push(["receive.hideRefs", `!${ref}`]);
    return config;
  }

  private proxy(
    req: IncomingMessage,
    res: ServerResponse,
    repoId: string,
    rest: string,
    query: string,
    service: GitService,
    grant: GitGrant,
  ): Promise<void> {
    const config = this.config(service, grant);
    const env: NodeJS.ProcessEnv = {
      PATH: process.env.PATH,
      HOME: process.env.HOME,
      GIT_PROJECT_ROOT: this.reposDir,
      GIT_HTTP_EXPORT_ALL: "1",
      PATH_INFO: `/${repoId}.git/${rest}`,
      REQUEST_METHOD: req.method ?? "GET",
      QUERY_STRING: query,
      CONTENT_TYPE: String(req.headers["content-type"] ?? ""),
      REMOTE_USER: grant.runId,
      REMOTE_ADDR: req.socket.remoteAddress ?? "",
      AUTOPILOT_PUSH_REF: grant.pushRef,
      GIT_CONFIG_NOSYSTEM: "1",
      ...gitConfigEnv(config),
    };
    if (req.headers["content-length"]) env.CONTENT_LENGTH = String(req.headers["content-length"]);
    if (req.headers["content-encoding"]) env.HTTP_CONTENT_ENCODING = String(req.headers["content-encoding"]);
    // Git-Protocol is deliberately not forwarded: protocol v0 checks that every
    // wanted object is reachable from an advertised ref, which keeps hidden
    // refs unfetchable by object id.

    return new Promise((resolve) => {
      const child = spawn(this.backend, [], { env, stdio: ["pipe", "pipe", "pipe"] });
      let stderr = "";
      let head = Buffer.alloc(0);
      let headersSent = false;

      const fail = (status: number, message: string) => {
        if (!res.headersSent) {
          res.writeHead(status, { "Content-Type": "text/plain" });
          res.end(`${message}\n`);
        } else res.destroy();
      };

      child.stderr.on("data", (chunk: Buffer) => {
        stderr = (stderr + chunk.toString("utf8")).slice(-4000);
      });
      child.stdout.on("data", (chunk: Buffer) => {
        if (headersSent) {
          res.write(chunk);
          return;
        }
        head = Buffer.concat([head, chunk]);
        const crlf = head.indexOf("\r\n\r\n");
        const lf = head.indexOf("\n\n");
        const end = crlf >= 0 && (lf < 0 || crlf < lf) ? crlf : lf;
        if (end < 0) return;
        const separator = end === crlf ? 4 : 2;
        let status = 200;
        const headers: Record<string, string> = {};
        for (const line of head.subarray(0, end).toString("utf8").split(/\r?\n/)) {
          const colon = line.indexOf(":");
          if (colon <= 0) continue;
          const name = line.slice(0, colon).trim();
          const value = line.slice(colon + 1).trim();
          if (name.toLowerCase() === "status") status = Number.parseInt(value, 10) || 200;
          else headers[name] = value;
        }
        res.writeHead(status, headers);
        headersSent = true;
        const body = head.subarray(end + separator);
        if (body.length) res.write(body);
      });
      child.on("error", (err) => {
        fail(500, `git http-backend failed: ${err.message}`);
        resolve();
      });
      child.on("close", (code) => {
        if (!headersSent) fail(500, `git http-backend exited with ${code}: ${stderr.trim()}`);
        else res.end();
        if (code !== 0 && stderr.trim()) console.warn(`[api] git ${service} for ${grant.runId}: ${stderr.trim()}`);
        resolve();
      });
      req.pipe(child.stdin);
      child.stdin.on("error", () => undefined);
      req.on("aborted", () => child.kill("SIGTERM"));
    });
  }
}
