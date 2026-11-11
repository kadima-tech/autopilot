import { createReadStream, existsSync } from "node:fs";
import { stat } from "node:fs/promises";
import path from "node:path";
import type { FastifyInstance } from "fastify";

const TYPES: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".webp": "image/webp",
  ".ico": "image/x-icon",
  ".woff": "font/woff",
  ".woff2": "font/woff2",
  ".txt": "text/plain; charset=utf-8",
  ".map": "application/json; charset=utf-8",
};

/**
 * Map a request path to a file under `root`, or null when it escapes the root.
 * Paths without an extension fall back to index.html so client-side routes load.
 */
export function resolveWebPath(root: string, pathname: string): { file: string; spa: boolean } | null {
  let decoded: string;
  try {
    decoded = decodeURIComponent(pathname);
  } catch {
    return null;
  }
  if (decoded.includes("\0")) return null;
  const base = path.resolve(root);
  const file = path.resolve(base, `.${decoded.startsWith("/") ? decoded : `/${decoded}`}`);
  if (file !== base && !file.startsWith(base + path.sep)) return null;
  if (file === base || decoded.endsWith("/")) return { file: path.join(base, "index.html"), spa: true };
  return { file, spa: path.extname(file) === "" };
}

/** Serve the built workbench (apps/web/dist) from the API for deployments without Vite. */
export function registerWebApp(app: FastifyInstance, dir: string): boolean {
  const root = path.resolve(dir);
  const index = path.join(root, "index.html");
  if (!existsSync(index)) return false;

  app.setNotFoundHandler(async (req, reply) => {
    const pathname = (req.url.split("?")[0] ?? "/") || "/";
    if ((req.method !== "GET" && req.method !== "HEAD") || pathname === "/api" || pathname.startsWith("/api/")) {
      return reply.code(404).send({ ok: false, error: `Route ${req.method}:${pathname} not found` });
    }
    const resolved = resolveWebPath(root, pathname);
    if (!resolved) return reply.code(404).send({ ok: false, error: "not found" });

    let file = resolved.file;
    const info = await stat(file).catch(() => null);
    if (!info?.isFile()) {
      if (!resolved.spa) return reply.code(404).send({ ok: false, error: "not found" });
      file = index;
    }
    const immutable = file.startsWith(path.join(root, "assets") + path.sep);
    return reply
      .type(TYPES[path.extname(file).toLowerCase()] ?? "application/octet-stream")
      .header("cache-control", immutable ? "public, max-age=31536000, immutable" : "no-cache")
      .send(createReadStream(file));
  });
  return true;
}
