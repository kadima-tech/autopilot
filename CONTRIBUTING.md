# Contributing

## Local dev loop

```sh
pnpm install
pnpm dev
```

`pnpm dev` starts the API (`http://127.0.0.1:3001`) and the runtime worker.
Run `pnpm native` in another terminal for the native client; it attaches to the
running API (or starts the stack itself). The API port must be free.

## .data

Everything stateful lives in `.data/` (git-ignored): `.data/repos/<repoId>.git`
holds the bare mirrors (the only shared object store), `.data/worktrees/<wsId>/`
holds one worktree per workstream and per run, and the PGlite (embedded Postgres
17) database files also live there. `pnpm reset` wipes `.data` for a clean start.
Never commit anything under `.data`.
