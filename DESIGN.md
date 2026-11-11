# Design language

The workbench is a dense, dark, keyboard-friendly tool UI. The source of truth
is `apps/web/src/styles.css`; native (GPUI) surfaces mirror it through
`apps/native/shared/src/theme.rs`, and a test fails if the two drift.

## Colour

Dark only; there is no light theme.

| Token | Value | Use |
|---|---|---|
| `--bg` | `#0c0d0f` | App background, detail pane |
| `--panel` / `--panel-2` / `--panel-3` | `#121316` / `#17191d` / `#1d2025` | Lists and bars / inputs, buttons, prompt bubbles / selected and hover rows |
| `--line` / `--line-soft` | `#262930` / `#1e2126` | Borders / row separators |
| `--text` / `--dim` / `--faint` | `#e9eaed` / `#9aa0a9` / `#6a707a` | Primary / secondary / metadata and timestamps |
| `--accent` / `--accent-dim` | `#6b96f5` / `#2a3a5e` | Selection, active tab, links, primary button |
| `--green` / `--red` | `#3fb950` / `#f2604a` | Additions, success / deletions, failure |
| `--amber` | `#d29922` | Attention, approvals, stalls |
| `--violet` | `#a98bf5` | Review/ready accents |

Status pills (`.pill.<status>`) carry their own tinted text/border/background
triplets, for example running `#62c46f` on `#122114`, needs action `#ff8a72` on
`#241314`, ready `#b9a7f7` on `#1c1830`.

## Typography

- UI: system font stack (`-apple-system`, Inter, Segoe UI), base 13px.
  Metadata 11–12px, pills 10.5px semibold, detail titles 16px semibold.
- Mono (`SF Mono`, JetBrains Mono, Menlo) for branches, SHAs, paths, diffs
  and clocks, 11–11.5px.

## Shape and spacing

- Radius 6px (`--radius`); pills are fully rounded (20px).
- Compact spacing: 5–10px button padding, 12–20px pane padding, 1px borders.
- Shell layout: 42px top bar, resizable sidebar/list (7px splitter), detail
  pane, 26px status bar. The native engineering view uses a 360px list, a
  flexible detail pane and a 24px footer.

## Components

- Buttons: `.btn` panel-2 with a line border and dim text; `.primary` is solid
  accent with dark text; `.tiny` for row actions; `.attention` amber.
- Lists: two-line rows (pill + title + counts; dim meta joined by `·`), with
  the selection shown as a panel-3 background (and a 2px accent stripe in the
  native view).
- Timeline: `HH:MM` mono clock, the user prompt in a bordered panel-2 bubble,
  agent prose as plain text, tool/thinking bursts collapsed into one faint
  summary row.
- Diff: mono rows with old/new line gutters, green/red tinted
  additions/deletions, accent hunk headers.

## Motion

Minimal: 120ms ease on hover/background, chevrons and splitters. The activity
spinner and chevron honour `prefers-reduced-motion`. The native view does not
animate yet.

## Voice

Plain and specific. Say what is happening ("Waiting for the control plane…",
"Approve execution: …") and never pretend success. When a native surface
lacks an interaction, name where it lives ("approve in web").

## Native surfaces

GPUI views reuse these tokens via `autopilot_shared::theme`. On macOS they run
as an accessory app with a transparent titlebar (traffic lights inset 14px).
See `docs/architecture/03-native-surfaces.md`.
