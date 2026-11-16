// Build installed plugins' client code into this computer's native app.
//
// The control plane says which plugins are installed. A plugin's client half
// is a Rust crate, compiled into the app, so each computer decides for itself
// whether to build it: only a plugin approved on this computer (the app's
// "Install on this computer", or `approve` below) is fetched and built.
//
//   node scripts/plugins.mjs list            what the control plane has, and where each stands here
//   node scripts/plugins.mjs approve <id>    agree to build a plugin's client code on this computer
//   node scripts/plugins.mjs sync            fetch the approved ones and write the build that includes them
//
// `sync` writes a small crate outside the repository that depends on the
// app's library and on each plugin's crate, and starts the app with them
// registered. `scripts/native.mjs` runs it and builds that crate instead of
// the plain binary. Nothing tracked changes.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const repoRoot = path.resolve(import.meta.dirname, "..");
const nativeDir = path.join(repoRoot, "apps/native");

/** The crates of ours a plugin may depend on, by the folder each lives in. */
const SDK_CRATES = {
  "autopilot-plugin": "plugin",
  "autopilot-ui": "ui",
  "autopilot-kit": "kit",
  "autopilot-shared": "shared",
  "autopilot-chat": "chat",
};

/** The binary the generated crate builds; distinct from the plain app's so both fit in one target directory. */
export const PLUGIN_BUILD_BINARY = "autopilot-with-plugins";

/** Where this computer keeps the app's own files. Mirrors `local_plugins::support_dir` in the app. */
export function supportDir() {
  if (process.env.AUTOPILOT_NATIVE_SUPPORT_DIR) return path.resolve(process.env.AUTOPILOT_NATIVE_SUPPORT_DIR);
  const home = os.homedir();
  if (process.platform === "darwin") return path.join(home, "Library/Application Support/tech.kadima.autopilot.native");
  return path.join(process.env.XDG_CONFIG_HOME || path.join(home, ".config"), "autopilot-native");
}

/** What an approval is for. Mirrors `local_plugins::approval_key` in the app. */
export function approvalKey(id, source) {
  if (source?.kind === "git") return `${id}|git|${source.url}|${source.rev}`;
  if (source?.kind === "path") return `${id}|path|${source.path}`;
  return null;
}

const approvalsFile = (dir) => path.join(dir, "plugins", "approved.json");

function readApprovals(dir) {
  try {
    const stored = JSON.parse(fs.readFileSync(approvalsFile(dir), "utf8"));
    return Array.isArray(stored.approved) ? stored.approved.filter((key) => typeof key === "string") : [];
  } catch {
    return [];
  }
}

function approve(dir, key) {
  const approved = readApprovals(dir);
  if (approved.includes(key)) return;
  fs.mkdirSync(path.dirname(approvalsFile(dir)), { recursive: true });
  fs.writeFileSync(approvalsFile(dir), `${JSON.stringify({ approved: [...approved, key] }, null, 2)}\n`);
}

/** A folder name for an id or revision: what git allows in a ref is wider than what is safe in a path. */
const safe = (value) => String(value).replace(/[^A-Za-z0-9._-]+/g, "_").replace(/^\.+/, "_").slice(0, 120) || "x";

/** The plugin SDK version this checkout's app provides. */
function sdkVersion() {
  const source = fs.readFileSync(path.join(nativeDir, "plugin/src/lib.rs"), "utf8");
  const found = /pub const SDK_VERSION: u32 = (\d+);/.exec(source);
  if (!found) throw new Error("could not read SDK_VERSION from apps/native/plugin/src/lib.rs");
  return Number(found[1]);
}

async function installedPlugins(api, token) {
  const response = await fetch(`${api}/api/workspace`, {
    headers: token ? { authorization: `Bearer ${token}` } : {},
    signal: AbortSignal.timeout(10_000),
  });
  if (!response.ok) throw new Error(`the control plane answered ${response.status} for its plugin list`);
  const body = await response.json();
  return Array.isArray(body.plugins) ? body.plugins : [];
}

/** The installed plugins with client code this computer could build, and what stops each. */
function candidates(plugins, dir) {
  const sdk = sdkVersion();
  const approved = readApprovals(dir);
  return plugins
    .filter((plugin) => plugin.enabled && !plugin.builtin && plugin.manifest?.client)
    .map((plugin) => {
      const { id, name, source, client } = plugin.manifest;
      const key = approvalKey(id, source);
      let blocked = null;
      if (!key) blocked = `its source (${source?.kind}) is not one this computer can fetch`;
      else if (!/^[a-z][a-z0-9_-]{0,63}$/.test(String(client.crate))) blocked = `its crate name "${client.crate}" is not a valid crate name`;
      else if (Number(client.sdk) > sdk) blocked = `it needs plugin SDK ${client.sdk}; this app provides ${sdk}. Update Autopilot`;
      else if (!approved.includes(key)) blocked = "it is not approved on this computer";
      return { id, name, source, client, key, blocked, approved: Boolean(key) && approved.includes(key) };
    });
}

/** Make a plugin's source present on this computer and return its folder. */
function fetchSource(plugin, dir) {
  const { id, source } = plugin;
  if (source.kind === "path") {
    // A folder on the control plane's disk: only there when this is that computer.
    const folder = path.resolve(String(source.path));
    if (!fs.existsSync(folder)) throw new Error(`its folder ${folder} is on the control plane's computer, not this one`);
    return folder;
  }
  const folder = path.join(dir, "plugins", "src", safe(id), safe(source.rev));
  if (fs.existsSync(path.join(folder, ".fetched"))) return folder;
  fs.rmSync(folder, { recursive: true, force: true });
  fs.mkdirSync(folder, { recursive: true });
  const git = (...args) => execFileSync("git", args, { cwd: folder, stdio: ["ignore", "ignore", "pipe"], timeout: 120_000 });
  try {
    git("init", "--quiet");
    git("fetch", "--quiet", "--depth", "1", String(source.url), String(source.rev));
    git("checkout", "--quiet", "FETCH_HEAD");
  } catch (error) {
    fs.rmSync(folder, { recursive: true, force: true });
    const detail = String(error?.stderr ?? error?.message ?? error).trim().split("\n")[0];
    throw new Error(`could not fetch ${source.url} at ${source.rev}: ${detail}`);
  }
  fs.writeFileSync(path.join(folder, ".fetched"), "");
  return folder;
}

/** The plugin's crate folder inside its source, checked to be the crate the manifest names. */
function crateDir(plugin, folder) {
  const root = fs.realpathSync(folder);
  const crate = path.resolve(root, plugin.client.path ?? ".");
  if (crate !== root && !crate.startsWith(root + path.sep)) throw new Error("its crate path leaves its source");
  let manifest;
  try {
    manifest = fs.readFileSync(path.join(crate, "Cargo.toml"), "utf8");
  } catch {
    throw new Error(`there is no Cargo.toml at ${path.relative(root, crate) || "."} in its source`);
  }
  if (!new RegExp(`^name\\s*=\\s*"${plugin.client.crate}"\\s*$`, "m").test(manifest)) {
    throw new Error(`the crate there is not "${plugin.client.crate}"`);
  }
  return { crate, manifest };
}

/** Write the crate that builds the app with `crates` and return its Cargo.toml. */
function writeBuild(dir, crates) {
  const build = path.join(dir, "plugins", "build");
  fs.mkdirSync(path.join(build, "src"), { recursive: true });
  const toml = (value) => JSON.stringify(value);
  // Only the crates of ours a plugin names are patched; an unused patch is a warning on every build.
  const wanted = Object.keys(SDK_CRATES).filter((name) =>
    crates.some(({ manifest }) => new RegExp(`^${name}\\s*=`, "m").test(manifest)),
  );
  const cargo = [
    "# Generated by scripts/plugins.mjs. Do not edit: it is rewritten on every sync.",
    "[package]",
    `name = "${PLUGIN_BUILD_BINARY}"`,
    'version = "0.0.0"',
    'edition = "2021"',
    "publish = false",
    "",
    "[workspace]",
    "",
    "[dependencies]",
    `autopilot-engineering = { path = ${toml(path.join(nativeDir, "engineering"))} }`,
    ...crates.map(({ plugin, crate }) => `${plugin.client.crate} = { path = ${toml(crate)} }`),
    "",
    // A plugin depends on our crates by version, as if published; they are this checkout's.
    "[patch.crates-io]",
    ...wanted.map((name) => `${name} = { path = ${toml(path.join(nativeDir, SDK_CRATES[name]))} }`),
    "",
    '[profile.dev.package."*"]',
    "opt-level = 2",
    "",
  ].join("\n");
  const main = [
    "// Generated by scripts/plugins.mjs. Do not edit: it is rewritten on every sync.",
    "fn main() {",
    "    autopilot_engineering::run(vec![",
    ...crates.map(({ plugin }) => `        ${plugin.client.crate.replaceAll("-", "_")}::plugin(),`),
    "    ]);",
    "}",
    "",
  ].join("\n");
  const write = (file, content) => {
    // Unchanged files keep their time, so cargo does not rebuild for nothing.
    if (fs.existsSync(file) && fs.readFileSync(file, "utf8") === content) return;
    fs.writeFileSync(file, content);
  };
  write(path.join(build, "Cargo.toml"), cargo);
  write(path.join(build, "src/main.rs"), main);
  // Start from the app's lock file, again whenever it changes, so shared dependencies stay at the versions the app pins.
  const [ours, theirs] = [path.join(nativeDir, "Cargo.lock"), path.join(build, "Cargo.lock")];
  if (!fs.existsSync(theirs) || fs.statSync(theirs).mtimeMs < fs.statSync(ours).mtimeMs) fs.copyFileSync(ours, theirs);
  return path.join(build, "Cargo.toml");
}

/**
 * Fetch the approved plugins and write the build that includes them.
 *
 * Returns the build's Cargo.toml, or null when no plugin is to be built in
 * (the plain app is then the right binary). A plugin that cannot be fetched
 * is reported and left out; the others are still built.
 */
export async function syncPlugins({ api, token, log = console.log, dir = supportDir() }) {
  const all = candidates(await installedPlugins(api, token), dir);
  const crates = [];
  for (const plugin of all) {
    if (plugin.blocked) {
      log(`${plugin.name} (${plugin.id}) is not built in: ${plugin.blocked}.`);
      continue;
    }
    try {
      crates.push({ plugin, ...crateDir(plugin, fetchSource(plugin, dir)) });
      log(`${plugin.name} (${plugin.id}) will be built in.`);
    } catch (error) {
      log(`${plugin.name} (${plugin.id}) is not built in: ${error instanceof Error ? error.message : error}.`);
    }
  }
  return { manifest: crates.length ? writeBuild(dir, crates) : null, plugins: all };
}

async function main() {
  const [command, id] = process.argv.slice(2);
  const api = process.env.AUTOPILOT_API_URL ?? `http://127.0.0.1:${process.env.PORT ?? 3001}`;
  const token = process.env.AUTOPILOT_API_TOKEN;
  const dir = supportDir();
  if (command === "sync") {
    const { manifest } = await syncPlugins({ api, token, dir });
    console.log(manifest ? `Build with: cargo build --manifest-path ${manifest}` : "No plugin to build in.");
  } else if (command === "list") {
    const all = candidates(await installedPlugins(api, token), dir);
    if (!all.length) console.log("No installed plugin has client code.");
    for (const plugin of all) console.log(`${plugin.id}  ${plugin.blocked ? `not built in: ${plugin.blocked}` : "built in"}`);
  } else if (command === "approve" && id) {
    const plugin = candidates(await installedPlugins(api, token), dir).find((entry) => entry.id === id);
    if (!plugin) throw new Error(`no enabled, installed plugin with client code has the id ${id}`);
    if (!plugin.key) throw new Error(plugin.blocked);
    approve(dir, plugin.key);
    console.log(`${plugin.name} is approved on this computer. It is built in the next time the app starts with pnpm native.`);
  } else {
    console.error("usage: node scripts/plugins.mjs list | approve <plugin id> | sync");
    process.exit(2);
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === import.meta.filename) {
  main().catch((error) => {
    console.error(`[plugins] ${error instanceof Error ? error.message : error}`);
    process.exit(1);
  });
}
