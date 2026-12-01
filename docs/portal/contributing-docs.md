# Keeping the docs correct

<!-- docs-check: external fooBar SCREAMING_CASE snake_case camelCase PascalCase -->

The developer portal is built from Markdown in this repository and checked
against the code by `pnpm docs:check`, which runs in CI on every pull request.
The site itself (`autopilot-web/apps/docs`, in the kadima-tech/autopilot-web
monorepo) only renders these files: change the docs here, in the same pull
request as the code they describe.

## What is where

| Path | What it is |
| --- | --- |
| `docs/portal/portal.json` | The table of contents: every page's slug, file and sidebar label, in order. Any Markdown file in the repository can be a page. |
| `docs/portal/*.md` | Pages written for the portal (this one, local setup, the API guide, plugin development, the system overview). |
| `docs/api/*.yaml` | The HTTP API reference as OpenAPI 3.1, one file per area; `docs/api/openapi.yaml` holds what they share and lists them in order. |
| `docs/portal/reference/*` | Generated: the reference pages and `openapi.json`, the bundled API reference. Never edit them; change the code or the files they come from and run `pnpm docs:generate`. |
| `docs/portal/areas.json` | The areas the component inventory is grouped by. |
| `tools/dev-portal` | The generator, the checks and the API's contract tests (`@autopilot/dev-portal`). |

## What is generated, and from what

| Page | Source |
| --- | --- |
| [API reference](../api/openapi.yaml) ([openapi.json](reference/openapi.json)) | The area files in `docs/api`, plus from the code: which routes exist (Fastify registrations in `apps/api/src` and `plugins/*`, axum routes in `apps/server/src`), who may call each (`isPublicRoute`), which process serves it, and every schema the area files name but do not define (the contracts' zod schemas and TypeScript types of that name) |
| [Commands](reference/commands.md) | `CommandPayloads` in `packages/contracts/src/index.ts` (schemas and their JSDoc) and `PORTED` in `apps/server/src/domain/commands.rs` |
| [MCP tool reference](reference/mcp-tools.md) | `MCP_TOOLS` in `apps/api/src/domain/mcp.ts` and the scopes in `packages/contracts/src/mcp.ts` |
| [Plugin manifest](reference/plugin-manifest.md) | The manifest schemas in `packages/contracts/src/workspace.ts` and every `plugin.json` and example manifest |
| [Server plugin API](reference/plugin-host-api.md) | `packages/plugin-api/src/index.ts` and its JSDoc |
| [Components](reference/components.md) | `Cargo.toml`, `pnpm-workspace.yaml`, each component's own `description`, and `docs/portal/areas.json` |

A hand-written page can also hold a generated region, filled in by
`pnpm docs:generate` and left alone otherwise:

```text
<!-- generated:mcp-tools --> … <!-- /generated:mcp-tools -->
<!-- generated:mcp-scopes --> … <!-- /generated:mcp-scopes -->
<!-- generated:routes /api/mcp --> … <!-- /generated:routes -->
<!-- generated:stream-messages --> … <!-- /generated:stream-messages -->
<!-- generated:components control-plane --> … <!-- /generated:components -->
```

Better wording belongs in the code it is generated from. A command's
description is the JSDoc above it in `CommandPayloads`, a manifest field's is
the JSDoc in `workspace.ts`, and an MCP tool's is its `description`. Improving
one there improves the API, the editor tooltip and the portal at once.

## What the check enforces

`pnpm docs:check` regenerates everything in memory and fails when:

- **A generated file is stale**: the code changed and `pnpm docs:generate`
  was not run.
- **The API reference does not match the routes**: a registered route is not
  documented, a documented one does not exist, an operation lacks a summary or
  a response, a path parameter is undeclared, an example does not fit its
  schema, a `$ref` names nothing, a public route does not say what credential
  it takes, or an `x-unverified` response gives no reason.
- **A component has no description** (`description` in its `Cargo.toml` or
  `package.json`) or belongs to no area in `docs/portal/areas.json`.
- **A plugin manifest is invalid**: any `plugins/*/plugin.json`, any example's
  `autopilot-plugin.json`, and any JSON block on a portal page that contains
  `"manifestVersion"`.
- **A portal page names something that does not exist**:
  - a repository path in backticks or a relative link (`apps/server/src/proxy.rs`,
    `[Plugin architecture](../architecture/06-plugin-architecture.md)`);
  - a `pnpm` script (`pnpm worker:test`, `pnpm --filter @autopilot/contracts fixtures`);
  - an identifier in backticks that cannot be a plain word (`SCREAMING_CASE`,
    `snake_case`, `camelCase`, `PascalCase`, and their `a.b` and `a::b`
    forms), or a variable assigned at the start of a shell line
    (`PORT=3055 pnpm dev`). It must occur somewhere in the code.
- **The table of contents is broken**: a missing file, a page without a
  `# Title`, a duplicate slug, or a generated page no section lists.

Each problem is reported with its file, line and what to do about it. The same
checks run as tests (`pnpm --filter @autopilot/dev-portal test`), which
`pnpm test` includes.

## The API reference is checked against the running API

Written by hand, the reference could still say one thing while the API does
another. The contract tests in `tools/dev-portal/src/contract`, one per area,
start the control plane as the image runs it (`autopilot-server`, with the
TypeScript API behind it for the routes not yet ported to Rust) over a fresh
data directory, send it requests, and fail when:

- an answer's status is not documented for that route, or its body does not
  match the documented schema, or carries a field the schema does not list
  (schemas generated from the code's own types are as strict as those types);
- the API accepted a request body the documented schema would reject;
- a documented response was never seen by the test. A response no test can
  produce yet (it needs a connected worker, a live lease or an outside service)
  is marked `x-unverified: true` with an `x-unverified-reason`, and the
  reference shows it as not yet verified. A response marked so that a test does
  see must lose the mark, so the list only shrinks.

The `401` of every route behind the operator token is added by the generator
and checked for all of them at once (`auth.test.ts`). The routes the Rust
server serves are held to the same answers by its parity test.

To work on one area: `node --import tsx src/cli.ts area mcp` (in
`tools/dev-portal`) prints that file's static problems, and
`node --import tsx --test src/contract/mcp.test.ts` runs its contract test.

## Common fixes

| The check says | Do this |
| --- | --- |
| `… is out of date with the code` | `pnpm docs:generate`, then commit the result. |
| `GET /api/… is not documented` | Add the operation to its area's file in `docs/api`, and exercise its responses in that area's contract test. |
| `GET /api/… is documented, but the API registers no such route` | The route was removed or renamed: delete or move its operation. |
| `… answered 404, which docs/api/….yaml does not document` | The API can send a response the reference does not mention: document it (when it is meant), or report the bug. |
| `… does not match docs/api/….yaml` | A field was added, removed or changed type: update the schema. A field missing from a schema generated from a contract type means the type is wrong. |
| `documented but never seen` | Exercise the response in the area's contract test, or mark it `x-unverified` with a reason. |
| `` `fooBar` does not occur anywhere in the code `` | The page names something that was renamed or removed. Update the page. |
| `` `x/y.ts` names a path that does not exist `` | The file moved. Update the path. A path relative to a sub-folder (`src/proxy.rs` on the server's page) is not checked; a repository path must start at the root. |
| A page has to mention a name from outside this repository | Declare it on the page: `<!-- docs-check: external github_repos -->`. Use this only for names that really are not ours. |

## Adding a page

1. Write the Markdown file anywhere under `docs/` (or use an existing one). It
   must open with a `# Title`.
2. Add it to a section in `docs/portal/portal.json` with a slug, and a `label`
   if the sidebar should say something shorter than the title.
3. Link to other pages and files with relative links, as you would for GitHub.
   The portal turns links between pages into portal links and links to any
   other file into links to the file on GitHub.
4. Run `pnpm docs:check`.

A design record or investigation that describes the code at one point in time
does not belong in the portal: the check would hold it to the current code.
Link to it from a page as background instead.
