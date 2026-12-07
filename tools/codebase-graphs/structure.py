"""Module, function and integration structure.

Rust, TypeScript and JavaScript are parsed with tree-sitter. Cyclomatic
complexity comes from lizard. Crate edges come from ``cargo metadata``.
Call edges are name resolution (same file, then a resolved import), not a
type-checked rust-analyzer graph.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
from pathlib import Path

import lizard
import tree_sitter_javascript as ts_javascript
import tree_sitter_rust as ts_rust
import tree_sitter_typescript as ts_typescript
from tree_sitter import Language, Parser

from metrics import is_source_path, is_test_path, redact

SKIP_DIRS = {
    ".git",
    "node_modules",
    "target",
    "dist",
    ".venv",
    ".data",
    ".cargo",
    "snapshot",
}
SKIP_PREFIXES = ("tools/codebase-graphs/",)

RUST = Language(ts_rust.language())
TYPESCRIPT = Language(ts_typescript.language_typescript())
JAVASCRIPT = Language(ts_javascript.language())
PARSERS = {
    ".rs": Parser(RUST),
    ".ts": Parser(TYPESCRIPT),
    ".tsx": Parser(TYPESCRIPT),
    ".js": Parser(JAVASCRIPT),
    ".mjs": Parser(JAVASCRIPT),
}

# Method names that appear on almost every value. Linking them draws a hairball.
SKIP_METHODS = {
    "clone",
    "unwrap",
    "expect",
    "ok",
    "err",
    "map",
    "and_then",
    "unwrap_or",
    "unwrap_or_else",
    "is_some",
    "is_none",
    "is_ok",
    "is_err",
    "iter",
    "into_iter",
    "to_string",
    "to_owned",
    "as_str",
    "as_ref",
    "len",
    "push",
    "contains",
    "then",
    "catch",
    "filter",
    "forEach",
    "flatMap",
    "reduce",
    "join",
    "split",
    "trim",
    "log",
    "warn",
    "error",
    "debug",
    "info",
}

ITEM_TYPES = {
    "function_item": "fn",
    "function_declaration": "fn",
    "method_definition": "fn",
    "struct_item": "struct",
    "enum_item": "enum",
    "enum_declaration": "enum",
    "trait_item": "trait",
    "type_item": "type",
    "type_alias_declaration": "type",
    "union_item": "union",
    "class_declaration": "class",
    "interface_declaration": "iface",
    "impl_item": "impl",
}

GROUPS = [
    ("shared", "Shared contracts"),
    ("control", "Control plane"),
    ("plugins", "Server plugins"),
    ("worker", "Worker"),
    ("harness", "LLM harnesses"),
    ("native", "Native shell"),
    ("native-views", "Native views"),
    ("scripts", "Scripts"),
    ("examples", "Examples"),
    ("other", "Other"),
]

# Where an external system is implemented. Path prefixes and manifest dependency
# names are exact; markers are matched against source text and never stored.
INTEGRATIONS = [
    {
        "id": "github",
        "name": "GitHub",
        "category": "forge",
        "blurb": "REST (api.github.com), OAuth, git credentials and pull requests. TypeScript plugin plus the native Projects panel.",
        "prefixes": ("plugins/github/", "apps/native/plugins/github/"),
        "deps": (),
        "markers": (),
    },
    {
        "id": "gitlab",
        "name": "GitLab",
        "category": "forge",
        "blurb": "GitLab REST (gitlab.com/api/v4) and merge requests. Server plugin only; the native app has no GitLab panel.",
        "prefixes": ("plugins/gitlab/",),
        "deps": (),
        "markers": (),
    },
    {
        "id": "linear",
        "name": "Linear",
        "category": "tracker",
        "blurb": "Linear GraphQL (api.linear.app) and issue images. TypeScript plugin plus the native Projects panel.",
        "prefixes": ("plugins/linear/", "apps/native/plugins/linear/"),
        "deps": (),
        "markers": (),
    },
    {
        "id": "claude",
        "name": "Claude",
        "category": "llm",
        "blurb": "Anthropic Claude Code harness. Worker adapter reads the keychain credential; the TypeScript plugin registers the harness.",
        "prefixes": ("plugins/harness-claude/", "apps/worker/plugins/harness-claude/"),
        "deps": (),
        "markers": (),
    },
    {
        "id": "codex",
        "name": "Codex",
        "category": "llm",
        "blurb": "OpenAI Codex harness (app-server and OAuth). Worker adapter plus the TypeScript plugin that registers it.",
        "prefixes": ("plugins/harness-codex/", "apps/worker/plugins/harness-codex/"),
        "deps": (),
        "markers": (),
    },
    {
        "id": "grok",
        "name": "Grok",
        "category": "llm",
        "blurb": "xAI Grok harness. Worker adapter plus the TypeScript plugin that registers it.",
        "prefixes": ("plugins/harness-grok/", "apps/worker/plugins/harness-grok/"),
        "deps": (),
        "markers": (),
    },
    {
        "id": "opencode",
        "name": "OpenCode",
        "category": "llm",
        "blurb": "OpenCode harness. Worker adapter plus the TypeScript plugin that registers it.",
        "prefixes": ("plugins/harness-opencode/", "apps/worker/plugins/harness-opencode/"),
        "deps": (),
        "markers": (),
    },
    {
        "id": "antigravity",
        "name": "Antigravity",
        "category": "llm",
        "blurb": "Antigravity harness. Worker adapter plus the TypeScript plugin that registers it.",
        "prefixes": ("plugins/harness-antigravity/", "apps/worker/plugins/harness-antigravity/"),
        "deps": (),
        "markers": (),
    },
    {
        "id": "dsh",
        "name": "DSH",
        "category": "llm",
        "blurb": "DSH harness. Worker adapter plus the TypeScript plugin that registers it.",
        "prefixes": ("plugins/harness-dsh/", "apps/worker/plugins/harness-dsh/"),
        "deps": (),
        "markers": (),
    },
    {
        "id": "postgres",
        "name": "PostgreSQL",
        "category": "database",
        "blurb": "sqlx Postgres pool in the Rust server and the pg driver in the plugin host. docker-compose.yml runs Postgres 17 for a full install.",
        "prefixes": (),
        "deps": ("sqlx", "pg"),
        "markers": ("sqlx::postgres", "PgPool", "use sqlx", 'from "pg"', "from 'pg'"),
    },
    {
        "id": "pglite",
        "name": "PGlite",
        "category": "database",
        "blurb": "Embedded Postgres: pglite-rs in the Rust server, the default local database; @electric-sql/pglite in the plugin host's tests.",
        "prefixes": (),
        "deps": ("pglite-rs", "@electric-sql/pglite"),
        "markers": ("pglite", "PGlite"),
    },
    {
        "id": "websocket",
        "name": "WebSocket",
        "category": "transport",
        "blurb": "Worker hub. tokio-tungstenite on the Rust worker; the Rust server's own WebSocket handling (ws.rs) holds the hub.",
        "prefixes": ("apps/server/src/ws.rs", "apps/server/src/domain/worker_hub.rs"),
        "deps": ("tokio-tungstenite", "ws"),
        "markers": ("tokio_tungstenite", 'from "ws"', "from 'ws'"),
    },
    {
        "id": "http",
        "name": "HTTP API",
        "category": "transport",
        "blurb": "axum in the Rust server, which owns the port, and fastify in the plugin host for the built-in plugins' routes.",
        "prefixes": (),
        "deps": ("axum", "fastify", "hyper"),
        "markers": ("use axum", "use hyper", 'from "fastify"', "from 'fastify'"),
    },
    {
        "id": "secrets",
        "name": "OS secret store",
        "category": "platform",
        "blurb": "Keychain, Secret Service and DPAPI. crates/platform is the shared store; the native vault and the Claude harness read it.",
        "prefixes": (
            "crates/platform/",
            "apps/native/shared/src/vault_store.rs",
            "apps/worker/plugins/harness-claude/src/credentials.rs",
        ),
        "deps": (),
        "markers": (),
        "suffixes": ("secret_store.rs",),
    },
    {
        "id": "mcp",
        "name": "MCP",
        "category": "transport",
        "blurb": "Model Context Protocol server: token auth, routes and the project tools exposed to MCP clients.",
        "prefixes": (),
        "deps": (),
        "markers": (),
        "suffixes": ("mcp.ts", "mcp-access.ts", "mcp-protocol.ts", "mcp-routes.ts", "mcp.rs", "mcp_access.rs"),
    },
    {
        "id": "gpui",
        "name": "GPUI",
        "category": "toolkit",
        "blurb": "The native UI toolkit. The shell crate depends on the gpui crate; chat, ui, kit and the view plugins call it directly.",
        "prefixes": (),
        "deps": ("gpui",),
        "markers": ("use gpui",),
    },
    {
        "id": "webhook-field",
        "name": "Webhook secret field",
        "category": "secret",
        "blurb": "Not a webhook receiver. webhookSecret is a credential slot stored with project integrations. Other “webhook” strings in the tree are sample ticket text in tests.",
        "prefixes": (),
        "deps": (),
        "markers": ("webhookSecret",),
        "suffixes": ("project-integrations.ts",),
    },
]


def group_for(path: str) -> str:
    if path.startswith("apps/native/plugins/"):
        return "native-views"
    if path.startswith("apps/native"):
        return "native"
    if path.startswith("apps/worker/plugins/"):
        return "harness"
    if path.startswith("apps/worker"):
        return "worker"
    if path.startswith("apps/server") or path.startswith("apps/plugin-host"):
        return "control"
    if path.startswith("crates/") or path.startswith("packages/"):
        return "shared"
    if path.startswith("plugins/"):
        return "plugins"
    if path.startswith("scripts/") or path == "scripts":
        return "scripts"
    if path.startswith("examples/"):
        return "examples"
    return "other"


def module_key(relative_to_src: str) -> tuple[str, ...] | None:
    """Rust module path for a file under ``src/``. ``None`` for the binary root."""
    parts = [part for part in relative_to_src.split("/") if part]
    if not parts:
        return None
    leaf = parts[-1]
    if leaf == "lib.rs":
        return ()
    if leaf == "main.rs":
        return None
    if leaf == "mod.rs":
        parts = parts[:-1]
    elif leaf.endswith(".rs"):
        parts[-1] = leaf[: -3]
    else:
        return None
    return tuple(parts)


def parse_use_paths(statement: str) -> list[str]:
    """Paths named by one Rust ``use`` statement, aliases removed."""
    text = statement.strip().rstrip(";").strip()
    if text.startswith("pub "):
        text = text[4:].strip()
    if text.startswith("use "):
        text = text[4:].strip()
    text = re.sub(r"\s+", " ", text)
    return [_strip_alias(path) for path in _split_use(text) if path]


def _strip_alias(path: str) -> str:
    return path.split(" as ")[0].strip()


def _split_use(text: str) -> list[str]:
    if "{" not in text:
        return [text]
    prefix, rest = text.split("{", 1)
    prefix = prefix.strip().removesuffix("::").strip()
    body = rest.rsplit("}", 1)[0]
    paths = []
    for piece in _split_top(body):
        piece = piece.strip()
        if not piece:
            continue
        if piece == "self":
            paths.append(prefix)
        elif prefix:
            paths.append(f"{prefix}::{piece}")
        else:
            paths.append(piece)
    return paths


def _split_top(body: str) -> list[str]:
    parts = []
    depth = 0
    current = []
    for char in body:
        if char == "{":
            depth += 1
        elif char == "}":
            depth -= 1
        if char == "," and depth == 0:
            parts.append("".join(current))
            current = []
        else:
            current.append(char)
    if current:
        parts.append("".join(current))
    return parts


def resolve_ts_specifier(source_file: str, spec: str, files: set[str]) -> str | None:
    """Resolve a relative TypeScript import to a repo path."""
    if not spec.startswith("."):
        return None
    base = os.path.normpath(str(Path(source_file).parent / spec))
    candidates = [
        base,
        base + ".ts",
        base + ".tsx",
        base + ".js",
        base + ".mjs",
        base + "/index.ts",
        base + "/index.js",
    ]
    for candidate in candidates:
        if candidate in files:
            return candidate
    return None


def resolve_rust_module(
    index: dict[tuple[str, ...], str],
    current: tuple[str, ...],
    path: str,
) -> str | None:
    """Longest module prefix of ``path`` that is a file in this crate."""
    parts = [part for part in path.split("::") if part and part != "*"]
    if not parts:
        return None
    if parts[0] == "crate":
        base: tuple[str, ...] = ()
        parts = parts[1:]
    elif parts[0] in ("super", "self"):
        base = current
        while parts and parts[0] == "super":
            parts = parts[1:]
            base = base[:-1]
        if parts and parts[0] == "self":
            parts = parts[1:]
    else:
        return None
    for size in range(len(parts), 0, -1):
        key = base + tuple(parts[:size])
        if key in index:
            return index[key]
    if base in index:
        return index[base]
    return None


def integrations_for(path: str, text: str, deps: set[str]) -> list[str]:
    """Path rules always count. Text markers ignore tests, so a fixture URL does not
    move an integration into a test file. ``use`` / ``from`` markers must be the
    start of a line, so a string that mentions ``use gpui`` does not count."""
    testing = is_test_path(path)
    lines = [line.strip() for line in text.splitlines()] if text else []
    found = []
    for item in INTEGRATIONS:
        prefixes = item.get("prefixes") or ()
        suffixes = item.get("suffixes") or ()
        markers = item.get("markers") or ()
        dep_names = item.get("deps") or ()
        if any(path == prefix or path.startswith(prefix) for prefix in prefixes):
            found.append(item["id"])
            continue
        file_name = path.rsplit("/", 1)[-1]
        if file_name in suffixes:
            found.append(item["id"])
            continue
        if any(dep in deps for dep in dep_names):
            found.append(item["id"])
            continue
        if testing or not markers:
            continue
        for marker in markers:
            if marker.startswith(("use ", "from ")):
                if any(line.startswith(marker) for line in lines):
                    found.append(item["id"])
                    break
            elif marker in text:
                found.append(item["id"])
                break
    return found


def _cargo_units(repo: Path) -> list[dict]:
    raw = subprocess.check_output(
        ["cargo", "metadata", "--offline", "--format-version", "1", "--no-deps"],
        cwd=repo,
        text=True,
    )
    meta = json.loads(raw)
    by_id = {package["id"]: package for package in meta["packages"]}
    units = []
    for member in meta["workspace_members"]:
        package = by_id[member]
        manifest = package["manifest_path"]
        # cargo metadata returns absolute paths.
        try:
            directory = str(Path(manifest).parent.relative_to(repo))
        except ValueError:
            continue
        if directory == ".":
            directory = ""
        workspace = []
        external = []
        for dep in package["dependencies"]:
            if dep.get("path"):
                workspace.append(dep["name"])
            else:
                external.append(dep["name"])
        units.append(
            {
                "id": package["name"],
                "name": package["name"],
                "kind": "crate",
                "path": directory,
                "lang": "rust",
                "deps": sorted(set(workspace)),
                "externals": sorted(set(external)),
            }
        )
    return units


def _npm_units(repo: Path) -> list[dict]:
    units = []
    for manifest in repo.glob("*/package.json"):
        _add_npm(repo, manifest, units)
    for manifest in repo.glob("*/*/package.json"):
        _add_npm(repo, manifest, units)
    for manifest in repo.glob("*/*/*/package.json"):
        _add_npm(repo, manifest, units)
    return units


def _add_npm(repo: Path, manifest: Path, units: list[dict]) -> None:
    if any(part in SKIP_DIRS for part in manifest.parts):
        return
    directory = str(manifest.parent.relative_to(repo))
    if directory.startswith(SKIP_PREFIXES):
        return
    data = json.loads(manifest.read_text(encoding="utf-8"))
    name = data.get("name")
    if not name or name == "autopilot":
        return
    deps = []
    externals = []
    for field in ("dependencies", "devDependencies"):
        for dep, version in (data.get(field) or {}).items():
            if str(version).startswith("workspace:") or dep.startswith("@autopilot/"):
                deps.append(dep)
            else:
                externals.append(dep)
    units.append(
        {
            "id": name,
            "name": name,
            "kind": "package",
            "path": directory,
            "lang": "typescript",
            "deps": sorted(set(deps)),
            "externals": sorted(set(externals)),
        }
    )


def _scripts_unit(repo: Path) -> dict | None:
    script_dir = repo / "scripts"
    if not script_dir.is_dir():
        return None
    return {
        "id": "scripts",
        "name": "scripts",
        "kind": "scripts",
        "path": "scripts",
        "lang": "javascript",
        "deps": [],
        "externals": [],
    }


def _assign_unit(path: str, units: list[dict]) -> str | None:
    best = None
    best_len = -1
    for unit in units:
        root = unit["path"]
        if path == root or path.startswith(root + "/"):
            if len(root) > best_len:
                best = unit["id"]
                best_len = len(root)
    return best


def _iter_source(repo: Path) -> list[str]:
    found = []
    for dirpath, dirnames, filenames in os.walk(repo):
        dirnames[:] = [name for name in dirnames if name not in SKIP_DIRS and not name.startswith(".data")]
        for name in filenames:
            full = Path(dirpath) / name
            try:
                relative = str(full.relative_to(repo))
            except ValueError:
                continue
            if relative.startswith(SKIP_PREFIXES) or not is_source_path(relative):
                continue
            found.append(relative)
    found.sort()
    return found


def _impl_type(src: bytes, node) -> str:
    """The type an impl block is for, without the trait or generic arguments."""
    head = _signature(_node_text(src, node))
    head = re.sub(r"^(pub(\([^)]*\))?\s+)?impl\s+", "", head)
    if " for " in head:
        head = head.split(" for ")[-1]
    head = head.split("<", 1)[0].strip()
    return head[:80]


def _signature(text: str) -> str:
    line = text.split("{", 1)[0].split("\n", 1)[0]
    line = redact(re.sub(r"\s+", " ", line).strip())
    return line[:160]


def _node_text(src: bytes, node) -> str:
    return src[node.start_byte : node.end_byte].decode("utf-8", errors="replace")


def _item_name(src: bytes, node) -> str:
    if node.type == "impl_item":
        head = _signature(_node_text(src, node))
        return head or "impl"
    if node.type == "variable_declarator":
        for child in node.children:
            if child.type == "identifier":
                return _node_text(src, child)
        return ""
    for child in node.children:
        if child.type in ("identifier", "type_identifier", "property_identifier"):
            return _node_text(src, child)
    return ""


def _is_arrow(node) -> bool:
    if node.type != "variable_declarator":
        return False
    return any(child.type in ("arrow_function", "function", "function_expression") for child in node.children)


def _collect_items(src: bytes, tree) -> list[dict]:
    items = []

    def visit(node, impl: str) -> None:
        nested_impl = impl
        if node.type == "impl_item":
            nested_impl = _impl_type(src, node)
        if node.type in ITEM_TYPES or _is_arrow(node):
            name = _item_name(src, node)
            if name and name != "(anonymous)":
                kind = "fn" if _is_arrow(node) else ITEM_TYPES[node.type]
                if kind == "fn" and impl and node.type != "impl_item":
                    display = f"{impl}::{name}"
                else:
                    display = name
                items.append(
                    {
                        "name": display[:140],
                        "kind": kind,
                        "line": node.start_point[0] + 1,
                        "end": node.end_point[0] + 1,
                        "pub": _node_text(src, node).startswith("pub"),
                        "node": node,
                        "signature": _signature(_node_text(src, node)) if kind == "fn" else "",
                    }
                )
        for child in node.children:
            visit(child, nested_impl)

    visit(tree.root_node, "")
    return items


def _calls_in(src: bytes, node) -> list[str]:
    names = []
    stack = list(node.children)
    while stack:
        current = stack.pop()
        if current.type in ITEM_TYPES or _is_arrow(current):
            continue
        if current.type == "call_expression":
            name = _callee_name(src, current)
            if name and name not in SKIP_METHODS:
                names.append(name)
        else:
            stack.extend(current.children)
    return names


def _callee_name(src: bytes, call) -> str:
    function = None
    for child in call.children:
        if child.type not in ("(", "arguments", "type_arguments"):
            function = child
            break
    if function is None:
        return ""
    if function.type == "identifier":
        return _node_text(src, function)
    if function.type == "field_expression":
        for child in function.children:
            if child.type == "field_identifier":
                return _node_text(src, child)
    if function.type == "scoped_identifier":
        for child in function.children:
            if child.type == "identifier":
                last = _node_text(src, child)
        # The last identifier is the function; the first is the module or type.
        path = _node_text(src, function)
        return path
    return ""


def _use_statements(src: bytes, tree) -> list[str]:
    found = []
    stack = [tree.root_node]
    while stack:
        node = stack.pop()
        if node.type == "use_declaration":
            found.append(_node_text(src, node))
            continue
        stack.extend(node.children)
    return found


def _ts_imports(src: bytes, tree) -> list[tuple[str, list[str]]]:
    found = []
    stack = [tree.root_node]
    while stack:
        node = stack.pop()
        if node.type in ("import_statement", "export_statement"):
            source = ""
            names = []
            for child in node.children:
                if child.type == "string":
                    source = _node_text(src, child).strip("'\"`")
            text = _node_text(src, node)
            for match in re.finditer(r"\{([^}]+)\}", text):
                for piece in match.group(1).split(","):
                    piece = piece.strip()
                    if not piece or piece.startswith("type "):
                        piece = piece[5:].strip() if piece.startswith("type ") else piece
                    name = piece.split(" as ")[-1].strip() if " as " in piece else piece.split(" as ")[0].strip()
                    # ``import { a as b }`` binds b. The exported name is a.
                    exported = piece.split(" as ")[0].strip()
                    if exported and exported != "type":
                        names.append(exported)
                    del name
            if source:
                found.append((source, names))
            continue
        stack.extend(node.children)
    return found


def _lizard(path: Path) -> tuple[int, int, list]:
    try:
        info = lizard.analyze_file(str(path))
    except Exception:
        return _fallback_nloc(path), 0, []
    kept = []
    complexity = 0
    for function in info.function_list:
        tiny_anon = function.name == "(anonymous)" and function.nloc < 5 and function.cyclomatic_complexity <= 2
        if tiny_anon:
            continue
        complexity += function.cyclomatic_complexity
        if function.name == "(anonymous)" and function.nloc < 8 and function.cyclomatic_complexity < 8:
            continue
        parameters = getattr(function, "parameter_count", None)
        if parameters is None:
            parameters = len(getattr(function, "parameters", []) or [])
        kept.append(
            {
                "name": redact(function.name)[:120],
                "line": function.start_line,
                "nloc": function.nloc,
                "ccn": function.cyclomatic_complexity,
                "params": parameters,
                "nesting": getattr(function, "top_nesting_level", 0) or 0,
            }
        )
    nloc = info.nloc or _fallback_nloc(path)
    return nloc, complexity, kept


def _fallback_nloc(path: Path) -> int:
    try:
        text = path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return 0
    return sum(1 for line in text.splitlines() if line.strip())


def _match_complexity(item: dict, functions: list[dict]) -> tuple[int, int]:
    best = None
    for function in functions:
        if abs(function["line"] - item["line"]) > 2:
            continue
        if function["name"] == item["name"] or item["name"].endswith("::" + function["name"]):
            best = function
            break
        if best is None:
            best = function
    if best is None:
        return max(1, item["end"] - item["line"] + 1), 1
    return best["nloc"], best["ccn"]


def build_structure(repo: Path) -> dict:
    units = _cargo_units(repo) + _npm_units(repo)
    scripts = _scripts_unit(repo)
    if scripts:
        units.append(scripts)
    # Longest directory wins when a folder is both things. It isn't, today.
    units.sort(key=lambda unit: len(unit["path"]), reverse=True)
    seen_paths = set()
    unique = []
    for unit in units:
        if unit["path"] in seen_paths:
            continue
        seen_paths.add(unit["path"])
        unique.append(unit)
    units = unique
    by_name = {unit["id"]: unit for unit in units}

    files = _iter_source(repo)
    file_set = set(files)
    modules = []
    # unit id -> {module path -> file}
    rust_index: dict[str, dict[tuple[str, ...], str]] = {}
    parsed: dict[str, dict] = {}

    for relative in files:
        full = repo / relative
        suffix = full.suffix
        nloc, complexity, functions = _lizard(full)
        unit_id = _assign_unit(relative, units)
        text = full.read_text(encoding="utf-8", errors="replace")
        unit = by_name.get(unit_id) if unit_id else None
        dep_names = set(unit["externals"]) if unit else set()
        # Import-level deps are filled after the parse; path rules apply now.
        integration_ids = integrations_for(relative, text, set())
        record = {
            "path": relative,
            "unit": unit_id,
            "lang": {".rs": "rust", ".ts": "typescript", ".tsx": "typescript", ".js": "javascript", ".mjs": "javascript"}.get(
                suffix, "text"
            ),
            "loc": nloc,
            "ccn": complexity,
            "test": is_test_path(relative),
            "functions": functions,
            "integrations": integration_ids,
            "items": [],
            "imports": [],
            "import_units": [],
            "scope": {},
        }
        if suffix in PARSERS and full.stat().st_size < 2_000_000:
            src = text.encode("utf-8")
            tree = PARSERS[suffix].parse(src)
            items = _collect_items(src, tree)
            for item in items:
                item_nloc, item_ccn = _match_complexity(item, functions)
                item["nloc"] = item_nloc
                item["ccn"] = item_ccn
                item["calls_raw"] = _calls_in(src, item["node"]) if item["kind"] == "fn" else []
                del item["node"]
            record["items"] = items
            if suffix == ".rs" and unit_id:
                record["uses"] = _use_statements(src, tree)
                src_rel = _src_relative(relative, unit["path"] if unit else "")
                key = module_key(src_rel) if src_rel is not None else None
                if key is not None:
                    rust_index.setdefault(unit_id, {})[key] = relative
                    record["module_key"] = key
            else:
                record["ts_imports"] = _ts_imports(src, tree)
        modules.append(record)
        parsed[relative] = record

    _link_imports(modules, parsed, file_set, by_name, rust_index)
    items, item_ids = _flatten_items(modules)
    _link_calls(modules, items, item_ids)

    for unit in units:
        owned = [module for module in modules if module["unit"] == unit["id"]]
        unit["loc"] = sum(module["loc"] for module in owned)
        unit["ccn"] = sum(module["ccn"] for module in owned)
        unit["files"] = len(owned)
        unit["group"] = group_for(unit["path"])
        unit["integrations"] = sorted({i for module in owned for i in module["integrations"]})
        # Manifest deps that are integrations, even when no single file matched.
        for integration in INTEGRATIONS:
            if any(dep in unit["externals"] for dep in integration.get("deps") or ()):
                if integration["id"] not in unit["integrations"]:
                    unit["integrations"].append(integration["id"])
        unit["deps"] = [dep for dep in unit["deps"] if dep in by_name and dep != unit["id"]]

    public_modules = []
    for module in modules:
        public_modules.append(
            {
                "path": module["path"],
                "unit": module["unit"],
                "lang": module["lang"],
                "loc": module["loc"],
                "ccn": module["ccn"],
                "maxCcn": max((fn["ccn"] for fn in module["functions"]), default=0),
                "test": module["test"],
                "integrations": module["integrations"],
                "imports": module["imports"],
                "importUnits": module["import_units"],
            }
        )
    public_units = []
    for unit in units:
        public_units.append(
            {
                "id": unit["id"],
                "name": unit["name"],
                "kind": unit["kind"],
                "path": unit["path"],
                "lang": unit["lang"],
                "group": unit["group"],
                "loc": unit["loc"],
                "ccn": unit["ccn"],
                "files": unit["files"],
                "deps": unit["deps"],
                "externals": unit["externals"][:18],
                "externalCount": len(unit["externals"]),
                "integrations": unit["integrations"],
            }
        )
    return {
        "groups": [{"id": gid, "name": name} for gid, name in GROUPS],
        "units": public_units,
        "integrations": [
            {"id": item["id"], "name": item["name"], "category": item["category"], "blurb": item["blurb"]}
            for item in INTEGRATIONS
        ],
        "modules": public_modules,
        "items": items,
        "functions": notable_functions(modules),
    }


def _src_relative(path: str, unit_path: str) -> str | None:
    prefix = (unit_path + "/src/") if unit_path else "src/"
    marker = "/src/"
    index = path.find(marker)
    if index == -1:
        return None
    # Use the src that belongs to this unit, not a nested one, when possible.
    if path.startswith(prefix):
        return path[len(prefix) :]
    return path[index + len(marker) :]


def _link_imports(modules, parsed, file_set, by_name, rust_index) -> None:
    path_to_unit = {unit["path"]: unit["id"] for unit in by_name.values()}
    crate_name_to_unit = {}
    for unit in by_name.values():
        if unit["kind"] == "crate":
            crate_name_to_unit[unit["id"].replace("-", "_")] = unit["id"]
            crate_name_to_unit[unit["id"]] = unit["id"]
    for module in modules:
        imports = []
        import_units = []
        scope: dict[str, str] = {}
        if module["lang"] == "rust":
            index = rust_index.get(module["unit"], {})
            current = tuple(module.get("module_key") or ())
            for statement in module.get("uses") or []:
                for path in parse_use_paths(statement):
                    target = resolve_rust_module(index, current, path)
                    if target and target != module["path"]:
                        imports.append(target)
                        leaf = path.split("::")[-1]
                        if leaf and leaf != "*":
                            scope[leaf] = target
                        continue
                    head = path.split("::", 1)[0]
                    unit_id = crate_name_to_unit.get(head) or crate_name_to_unit.get(head.replace("-", "_"))
                    if unit_id and unit_id != module["unit"]:
                        import_units.append(unit_id)
                        rest = path.split("::", 1)[1] if "::" in path else ""
                        if rest:
                            target = resolve_rust_module(
                                rust_index.get(unit_id, {}),
                                (),
                                "crate::" + rest,
                            )
                            if target:
                                imports.append(target)
                                leaf = rest.split("::")[-1]
                                if leaf and leaf != "*":
                                    scope[leaf] = target
            # `mod foo;` inside this file points at a child module file.
            key = module.get("module_key")
            if key is not None:
                for child_key, child_path in index.items():
                    if len(child_key) == len(key) + 1 and child_key[: len(key)] == key:
                        imports.append(child_path)
                        scope[child_key[-1]] = child_path
        else:
            for spec, names in module.get("ts_imports") or []:
                if spec.startswith("."):
                    target = resolve_ts_specifier(module["path"], spec, file_set)
                    if target and target != module["path"]:
                        imports.append(target)
                        for name in names:
                            scope[name] = target
                elif spec.startswith("@autopilot/") or spec in path_to_unit:
                    unit_id = spec if spec in by_name else None
                    if unit_id and unit_id != module["unit"]:
                        import_units.append(unit_id)
        module["imports"] = sorted(set(imports))
        module["import_units"] = sorted(set(import_units))
        module["scope"] = scope
        module.pop("uses", None)
        module.pop("ts_imports", None)


def _flatten_items(modules: list[dict]) -> tuple[list[dict], dict[str, dict[str, int]]]:
    items = []
    by_file: dict[str, dict[str, int]] = {}
    for module in modules:
        names: dict[str, int] = {}
        for item in module["items"]:
            index = len(items)
            names.setdefault(item["name"], index)
            short = item["name"].split("::")[-1]
            names.setdefault(short, index)
            items.append(
                {
                    "file": module["path"],
                    "name": item["name"],
                    "kind": item["kind"],
                    "line": item["line"],
                    "nloc": item.get("nloc") or max(1, item["end"] - item["line"] + 1),
                    "ccn": item.get("ccn") or 1,
                    "pub": bool(item.get("pub")),
                    "signature": item.get("signature") or "",
                    "calls": [],
                }
            )
            item["id"] = index
        by_file[module["path"]] = names
    return items, by_file


def _link_calls(modules: list[dict], items: list[dict], item_ids: dict[str, dict[str, int]]) -> None:
    for module in modules:
        local = item_ids.get(module["path"], {})
        for item in module["items"]:
            targets = []
            if item["kind"] == "fn":
                seen = set()
                for raw in item.get("calls_raw") or []:
                    candidate = raw.split("::")[-1]
                    if candidate in SKIP_METHODS or (candidate == "new" and "::" not in raw):
                        continue
                    module_name = raw.split("::")[0] if "::" in raw else ""
                    target = local.get(raw)
                    if target is None:
                        target = local.get(candidate)
                    if target is None and module_name and module_name in module["scope"]:
                        other = item_ids.get(module["scope"][module_name], {})
                        target = other.get(candidate) or other.get(raw)
                    if target is None and candidate in module["scope"]:
                        other = item_ids.get(module["scope"][candidate], {})
                        target = other.get(candidate)
                    if target is None or target in seen or target == item["id"]:
                        continue
                    seen.add(target)
                    targets.append(target)
                    if len(targets) >= 24:
                        break
            items[item["id"]]["calls"] = targets
            item.pop("calls_raw", None)


def notable_functions(modules: list[dict], *, ccn_at: int = 10, nloc_at: int = 80, limit: int = 400) -> list[dict]:
    """Lizard functions worth a debt table. Anonymous bodies are kept when they are large."""
    rows = []
    for module in modules:
        for function in module["functions"]:
            if function["ccn"] < ccn_at and function["nloc"] < nloc_at:
                continue
            rows.append(
                {
                    "path": module["path"],
                    "name": function["name"],
                    "line": function["line"],
                    "nloc": function["nloc"],
                    "ccn": function["ccn"],
                    "params": function["params"],
                    "nesting": function["nesting"],
                }
            )
    rows.sort(key=lambda row: (-row["ccn"], -row["nloc"], row["path"]))
    return rows[:limit]
