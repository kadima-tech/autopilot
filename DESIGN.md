# Design language

What the workbench (`apps/web`) looks like today. The source of truth is
`apps/web/src/styles.css`; update this file in the same change when a token,
pattern or convention moves.

## Color

Dark only. Tokens on `:root`:

| Token | Value | Use |
|---|---|---|
| `--bg` | `#0c0d0f` | page background |
| `--panel`, `--panel-2`, `--panel-3` | `#121316`, `#17191d`, `#1d2025` | raised surfaces, inputs, hover/selected rows |
| `--line`, `--line-soft` | `#262930`, `#1e2126` | borders and dividers |
| `--text`, `--dim`, `--faint` | `#e9eaed`, `#9aa0a9`, `#6a707a` | primary, secondary, tertiary text |
| `--accent`, `--accent-dim` | `#6b96f5`, `#2a3a5e` | primary action, focus ring |
| `--green`, `--amber`, `--red`, `--violet` | `#3fb950`, `#d29922`, `#f2604a`, `#a98bf5` | running/ok, attention, failure/danger, review |

Status is never color alone: a dot or pill is always paired with a label.

## Typography

- UI: system stack (`-apple-system, BlinkMacSystemFont, "Inter", "Segoe UI", system-ui`),
  base 13px, antialiased.
- Mono: `"SF Mono", "JetBrains Mono", ui-monospace, Menlo` for diffs, logs, branches, ids.
- Dense scale: most text sits between 10px and 12.5px (11.5px is the most used);
  14px is the largest UI size. Headings are distinguished by weight (600), not size.

## Spacing and layout

- Shell: a 42px top bar, the content area, and a 26px status bar.
- Gaps are small and on a 1px grid, mostly 6–10px; panels pad 8–12px.
- `--radius: 6px` for buttons, inputs and cards; pills are fully rounded.
- Panes are resizable with a 7px splitter (`--splitter-width`).

## Components

- **Button (`.btn`):** `--panel-2` fill, `--line` border, `--dim` text, 12px, 5px×10px.
  `.primary` is accent-filled with dark text (`#080a0e`); `.danger` is red text;
  `.tiny` is 2px×8px at 11px; disabled is 45% opacity.
- **Pill (`.pill`):** 10.5px, 600 weight, bordered, fully rounded; used for states and stages.
- **Status dot (`.status-dot`):** 7px circle beside a label; green carries a soft halo.
- **Inputs:** `--panel-2` fill, `--line` border, focus moves the border to `--accent-dim`.
- **Attention chip:** amber text button in the top bar, urgent variant in red.
- **Sign-in page (`/login`, served by the API):** a single 360px card on `--panel` using the
  same tokens, one password field and a full-width primary button.

## Motion

Short and functional: 120ms ease on color, border and transform for hover/press; spinners
and typing indicators are the only looping animations, and `prefers-reduced-motion`
disables them.

## Voice

Plain, specific and honest about state: say what happened and what to do next
("That token was not accepted."), never pretend work is running when it is not.
