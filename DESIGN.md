# Design language

The workbench (`apps/web`) is a dense, dark, developer tool. It borrows from
editors and terminals rather than from marketing UI: small type, hairline
borders, flat panels, colour reserved for state. Everything below describes what
is in `apps/web/src/styles.css` and the components today; update this file in
the same change when that changes.

## Palette

All colours are CSS custom properties on `:root`. There is one theme (dark).

| Token | Value | Use |
|---|---|---|
| `--bg` | `#0c0d0f` | App background, code/pre wells |
| `--panel` | `#121316` | Top bar, status bar, sidebar, modals |
| `--panel-2` | `#17191d` | Inputs, buttons, segmented controls |
| `--panel-3` | `#1d2025` | Hover and active fill, count badges |
| `--line` | `#262930` | Default 1px borders |
| `--line-soft` | `#1e2126` | Inner dividers, quiet wells |
| `--text` | `#e9eaed` | Primary text, hover text |
| `--dim` | `#9aa0a9` | Secondary text, idle buttons |
| `--faint` | `#6a707a` | Labels, metadata, status bar text, idle icons |
| `--accent` | `#6b96f5` | Primary buttons, focus rings, links |
| `--accent-dim` | `#2a3a5e` | Focused input border |
| `--green` | `#3fb950` | Live / success / done |
| `--amber` | `#d29922` | Attention, waiting, warnings, UI stalls |
| `--red` | `#f2604a` | Errors, destructive actions, the bug report mark |
| `--violet` | `#a98bf5` | Design workspace and agent activity |

State tints are hand-mixed dark fills behind the semantic colour, not opacity:
error banner `#241314` / border `#3d2220` / text `#ffb3a6`; attention button
`#211a0d` / `#453719`; urgent `#241314` / `#4a2723`; update icon `#e3b341`.
Overlays dim the app with `rgba(5, 6, 8, 0.62)` and a 2px backdrop blur.

## Typography

- UI font: `--font` — system stack (`-apple-system`, `Inter`, `Segoe UI`).
- Code, SHAs, IDs, JSON and shortcuts: `--mono` (`SF Mono`, `JetBrains Mono`).
- Base size is **13px**. Most UI text is 11–12.5px; the common steps are 9.5,
  10, 10.5, 11, 11.5, 12, 12.5, 13 and 14px. Larger sizes (16, 22px) are rare
  headings.
- Field labels are 11.5px, uppercase, `letter-spacing: 0.5px`, `--faint`.
  Section titles are 11px uppercase with `0.08em` tracking.
- Weight 600 is the only emphasis weight (modal titles, primary buttons, counts).
- Text is antialiased (`-webkit-font-smoothing`).

## Spacing and layout

- The shell is a three-row grid: **42px top bar**, content, **26px status bar**.
- Spacing is on a loose 2/4px grid: gaps of 6, 8, 10, 12, 14, 16px dominate.
  Panels pad 12px horizontally; modal head/foot pad `12px 16px`, modal bodies
  16px with 12px between fields.
- Radius: `--radius` (6px) for inputs, buttons, banners; 4–5px for small icon
  buttons and keycaps; 9–10px for floating panels and modals; 999px for pills.
- Borders are 1px `--line`. Depth comes from borders; shadows are used only on
  floating layers (`0 24px 60px rgba(0,0,0,.55)` for modals,
  `0 20px 50px` for popovers).
- The sidebar is resizable (`--splitter-width: 7px`), widths persist locally.
- Responsive breakpoints are per-component (`640`–`1100px`) rather than a
  global scale.

## Components

- **Buttons** (`.btn`): `--panel-2` fill, `--line` border, `--dim` text; hover
  lifts the border and text. `.primary` is solid accent with near-black text;
  `.danger` is red text; `.tiny`/`.small` shrink padding. Disabled is 45% opacity.
- **Icon buttons** (`.icon-btn`): 24px square, transparent, `--faint` icon,
  `--panel-3` on hover.
- **Icons** (`components/icons.tsx`): hand-drawn 16×16 stroke icons,
  `stroke-width 1.35`, round caps and joins, `currentColor`. Rendered at 12–15px.
- **Segmented control** (`.segmented`): view switch in the top bar; active
  segment is `--panel-3`.
- **Modal** (`.overlay` + `.modal`): top-anchored at 12vh, 620px (`.wide`
  760px), head / body / foot separated by hairlines, close is a `×` icon
  button. Clicking the scrim and Escape close it.
- **Popover** (`.update-panel`): anchored above its status-bar trigger,
  right-aligned, 340px.
- **Banner** (`.banner`): inline error (red tint) or `.neutral` notice. The outcome of a detail pane's primary action (error or confirmation) sits in the fixed header (`.detail-head-banner`), never in the scrolling body where it can land off-screen.
- **Long errors** (`components/ErrorText.tsx`, `.error-text-block`): an error shows its first line (clipped at 280 characters); anything after it sits behind an underlined "Show details" toggle in an 11px mono `--bg` well capped at 240px that scrolls. The design banner and the transcript error note use it. An error already in a surface's banner is not repeated in its transcript: the failed run's note keeps only "The … run failed."
- **Counts and chips**: pill counts (`.count`, `.count.attention`),
  outlined amber pill for stalls (`.stall-chip`), keycap (`.kbd`).
- **Status bar** (`.statusbar`): 11px `--faint` text. Left: connection dot
  (green live, amber reconnecting), event cursor, stall chip. Right: runtimes
  online, workstream count, `⌘K` keycap, **Report bug**, update icon.
- **Status bar actions** (`.statusbar-action`): text-plus-icon buttons that
  match the bar — 20px tall, `--faint`, no border, `--panel-3` fill on hover.
  The bug report button is the first of these.
- **Bug report dialog** (`.bug-report`): a `.modal.wide` with title,
  description, an "Include screenshot" toggle with a thumbnail preview (dimmed
  when excluded) and a collapsible `<details>` showing the exact JSON context
  that is sent, in a mono `--bg` well. Success shows a green check and the
  issue link; failure keeps the form and shows a `.banner`.
- **Sign-in page** (`/login`, served by the API when a token is configured): a
  single 360px card on `--panel` with the same tokens, one password field and a
  full-width primary button.
- **Chat composer** (`chat/ChatComposer.tsx`, `.chat-composer`): the one
  composer for the workstream, PM, breakout and design chats. A `--panel`
  footer with a hairline top border holds a 46px+ `--bg` textarea (8px radius,
  accent border on focus), then one action bar: surface controls on the left
  (e.g. Project settings, the harness/model choice), a `--faint` status such as
  "Working · Brief", then Attach image, Stop (`.danger`), Send now and the
  primary Send/Queue — all `.btn.tiny`. A foot line shows the inline error
  (`.error-text`) or the server's confirmation on the left and the key hint on
  the right. A `ComposerSpec` per surface (`chat/spec.ts`) decides which
  controls exist (attachments, queue while running, interrupt, stop, harness
  picker) and the placeholder for idle / running / locked. States: while a send
  is pending the button reads "Sending…" and the textarea is read-only; the
  draft clears only after the server accepts it (never optimistic); a refused
  send keeps the draft with the error inline. Running with queueing shows
  **Queue** + **Send now**; running without it shows **Stop** where allowed,
  otherwise a disabled Send while the next reply can still be drafted. Locked
  (archived / handed off) disables the textarea.
- **Composer keymap** (every chat): **Enter** sends (or queues), **Shift+Enter**
  inserts a newline, **⌘/Ctrl+Enter** sends now, interrupting a running turn
  where the surface allows it and otherwise just sending. Enter that commits an
  IME composition never sends. The hint reads `↵ send · ⇧↵ new line` plus
  `· ⌘↵ send now` where interrupt exists (`Ctrl+↵` off Apple platforms).
- **Harness/model choice** (`chat/HarnessModelChoice.tsx`): a "Harness" select
  (first option "Project default", an unknown saved harness shown as
  "(offline)") beside the shared `ModelPicker`. Inline in composers at 10px;
  stacked `.field`s in the design harnesses rail. Each surface supplies its
  own allowed harnesses and stores the choice its own way.
- **Chat widgets** (`chat/widgets/`): every card a chat shows inline — approval
  banner, run status, diff, image, file/commit/test lines, PM action proposals,
  refinement sessions, breakout cards, design brief/agent/gate notes and design
  options — is one component per file that renders from its entry data alone.
  Actions go through a `WidgetCtx` (`decide`, `busy`, `open`) supplied by the
  surface, never the store. Each surface registers its set in
  `chat/widgets/sets.ts`; an unknown kind or unreadable data renders the
  `--faint` mono fallback line with the event or widget type.
- **Chat** (`chat/Chat.tsx`): every chat surface (workstream Activity, PM,
  breakout, design conversation) is one `<Chat>`: a scroll area (surface
  class: `.detail-body`, `.planning-transcript`, `.design-transcript`) holding
  a header slot (banners, a welcome), the timeline and a footer slot (progress,
  next actions), then an optional aside and the composer. It renders as a
  fragment inside the surface's own column, so the surface layouts are
  unchanged. Rows keep each surface's look: workstream rows are `.tl-item`
  lines with an icon gutter and clock; PM/breakout rows are
  `.planning-user-message` / `.planning-agent-message` bubbles; design rows are
  the design brief, agent and gate notes. Folded agent work (thinking, tool
  calls, progress) is the same `.activity-group` line on every surface. The
  earlier-page control is the `.timeline-older` button everywhere ("Load
  earlier activity" on a workstream, "Earlier messages" in a conversation).
  A transcript mounts only its newest rows: at most 600, and fewer once their
  text passes 60,000 characters (never fewer than 6). Rows already loaded
  above that window come back first, one chunk at a time ("Show N earlier",
  or scrolling to the top, which keeps the reader's place); only then is an
  older page fetched, and it is revealed in chunks the same way.
  Every transcript follows the newest row only while the reader is within 48px
  of the bottom; sending in a PM or breakout chat jumps back to the newest row.
  Another tab of the surface (Changes, Decisions, History…) replaces the
  transcript inside the chat, so the composer and its draft stay put. Design
  option cards stay on the canvas, not in the conversation.

## Motion

- Motion is functional and short: **120ms ease** for hover colour, background,
  chevron rotation and opacity. No entrance animations on modals.
- Spinners and typing dots are the only looping animations, and
  `prefers-reduced-motion` disables them.
- While a screenshot is taken the bug report dialog is hidden with
  `visibility: hidden` (not unmounted) so the form state survives.

## Tone and voice

- Plain, specific sentences that name the situation and the next step
  ("Autopilot's control plane is not responding. It may have crashed or be
  restarting — reconnecting automatically."). Never surface raw parser or
  transport errors.
- Lowercase, terse status-bar text (`live`, `1 runtime online`,
  `ui stalled 1400ms`). Sentence case for buttons and titles ("Report bug",
  "File bug", "Update & restart").
- Secrets never appear in UI text; errors from GitHub are redacted server-side.
- Ellipses mark work in progress ("Filing…", "Capturing…") and buttons that
  open a further prompt ("Capture screen…").

## Native surfaces

Native (GPUI) screens mirror these tokens through `apps/native/shared/src/theme.rs`; a test fails if they drift from `styles.css`. The native app is its own macOS app (Dock icon with the attention count as its badge; Autopilot, File (Capture a Note… ⌘⇧M, Import Projects… ⌘I), View and Window menus; a menu-bar item with the template icon, the count beside it, and a menu of what needs attention, urgent rows marked ●, then Capture a Note…, Show Autopilot and Quit) with a transparent titlebar (traffic lights inset 14px) and does not animate yet. When a native screen lacks an interaction, its copy names where it lives ("inspect in web"), and **Open in web** opens the browser on the same screen and workstream.

The native engineering window has the web workbench's shell (`apps/native/engineering/src/shell`):

- **Top bar** (42px, `--panel`, 84px left inset for the traffic lights): project **Tabs** (All Work, then projects in the web's order) that filter the sidebar, and on the right the views **Segmented** in the web's order and wording (Engineering · Design · Planning · Projects) and the **Capture** button with an attention **Count** of notes awaiting a project. The active segment is the screen on show, and every view switches inside the native window (⌘1 Engineering, ⌘2 Planning, ⌘3 Projects).
- **Capture** (a rough note from anywhere), on every screen: ⌘⇧M, File → Capture a Note… or the menu-bar item's Capture a Note… (which brings the window forward) opens a 560px **Dialog** "Capture a note" with one multi-line field ("What's on your mind?", six rows tall, growing to 14, at most 30,000 UTF-16 units like the web's `maxLength`), the server's refusal in 11.5px error red, and a footer of the 10.5px `--faint` hint "Return captures · Shift+Return adds a line · #project routes explicitly" and the primary Capture (Capturing…), disabled while the field is blank. Return submits, Shift+Return adds a line, Escape closes, ⌘⇧M toggles. Notes Autopilot could not place keep a persistent 430px prompt bottom right, 40px above the window's bottom edge (attention tint, amber ⚠, 12px semibold "Autopilot couldn't place a note" / "… N notes", 11px `--dim` reason, primary "Choose project"; no dismiss), hidden while a capture dialog is open. It opens the 680px "Where should this note go?" **Dialog**: the `--faint` explanation, the server's refusal as an error **Banner** with Dismiss, then one card per note (`--line-soft` dividers; 13px heading, 11.5px `--dim` reason, 10.5px `--faint` routing line, a button per suggested project, a project **Select** with "Choose a project…", primary File note (Filing…) and Retry for a failed route); it closes once nothing waits, and says "Every captured note now has a destination." with Close if opened empty. A filed note shows a transient toast above the prompt for 12 s (`--panel-2`, green-tinted border, green ✓, "Filed to Project", the note's title or excerpt, primary "Open note" to the project's Planning Notes, and ✕, which acknowledges it).
- **Sidebar** (320px `--panel`): a fixed head (12px top padding) with the `.search` box — `--panel-2` fill, `--line-soft` border, 6×8px padding, 12px side and 10px bottom margins, a 14px `--faint` ⌕, 12.5px text, the web's "Find anything…" placeholder and a ⌘K **Keycap**; in Engineering it opens the command palette rather than taking text — then the primary "+ New task" button, full width with its label centred (`.sidebar-new-task`, 12px side and 10px bottom margins). Under the head, scrolling: the status groups as **Collapsibles** in the web's order, labels, default open state, count tints and empty notes; rows are 46px (a 6px status dot, a 13px title, an 11px `--faint` subtitle in the web's per-group wording) in a **Selectable list**. Needs Action has one row per attention item. Archived loads the first time it opens. Then **Runtimes** (dot, name, `host · os/arch · N active runs`) and **Harnesses** (closed by default as on the web; a dot per install status, plan **Tag**, amber "sign-in needed" with the scoped login command in mono, `meta · N models`; several instances grouped under the harness name with a count). j/k walk the open groups' rows.
- **Status bar** (24px, `--panel`, 11px `--faint`), in the web's order: connection dot and word (live, connecting, reconnecting, offline), `cursor N`, any problem in amber, a transient note, then `N runtimes online`, `N workstreams` (visible ones), a keycap and the API origin in mono. Last is the web's `.statusbar-action` **Report bug**: the bug icon (12px, from the web's `IconBug`) and label in `--faint`, `--text` on a `--panel-2` hover, "Capturing…" while the window is captured, with the tooltip "Report a bug from this screen". It opens the wide **Dialog** "Report a bug": Title and Description **Field**s (Return adds a line in the description; ⌘Return files), an "Include screenshot" **Checkbox** with the PNG size and Retake (the dialog hides for a frame while the window is captured again), the screenshot at up to 260px in a `--line` bordered frame (35% opacity when excluded, or "No screenshot: …"), a ▸/▾ "Context that will be attached" line with "Engineering · N recent errors" that expands to the JSON in an 11px mono `--bg` well, the server's refusal as an error **Banner**, and a footer of "Files a GitHub issue on the Autopilot repository.", Cancel and the primary "File bug" (Filing…). Filed, it reads "✓ Filed as issue #N. Thank you." with the issue as an accent link, or the neutral dry-run **Banner** and the Markdown that would have been filed, then Done.

Native screens build only from the `autopilot-ui` component library (`apps/native/ui`); its `theme` module is the one place a colour literal lives, holding the shared tokens plus the per-rule tints from `styles.css` (error banner, attention card `#1f1a12` / `#4a3a22`, urgent border `#5a2a20`, warning count `#3a2614`, diff fills). Its pieces and their native metrics:

- **Interaction states.** Hover lifts a fill one step (`--panel-2` → `--panel-3`, list rows and group heads `--panel-2`); pressed goes one step further (plain button `--line`, primary `#5a86e6`, danger `#38191b`, rows and segments `--panel-3`). Disabled and pending controls dim to 55% and lose hover, press and the pointer cursor. Components are controlled: they show the state they are given and report intent, so a click never changes state optimistically.
- **Drag and drop.** The dragged item dims to 40% in place and a compact preview of it (accent border, `--panel-3`, 92% opacity) follows the pointer. Only a valid drop target reacts, with an accent border on `--panel-3`; targets that would refuse the drop stay as they are. A drop is a write like any other: nothing moves until the server answers. Files dragged in from Finder onto a drop zone (a dialog's image field) get the same accent border.
- **Tabs** are the detail strip: 12px, 7×10px padding, a 2px accent underline on the active tab, `--dim` idle text that turns `--text` on hover; a tab can carry an attention **Count** after its label (Planning's pending Decisions). **Segmented** follows `.segmented`: a `--panel-2` track with a `--line` border and 2px padding, 11.5px segments, the active one `--panel-3`.
- **Collapsible** follows `.group-head`: 12.5px semibold, 9×12px padding, a `--faint` ▾/▸ chevron, a count badge, a `--line-soft` hairline above every group but the first.
- **Selectable list**: equal-height rows with a `--line-soft` divider; the selected row is `--panel-3` with a 2px accent stripe. ↓/j and ↑/k move the selection (clamped at the ends; the first press selects the first row) and scroll it into view.
- **Counts** are 10.5px on a 9px-radius pill, at least 18px wide: neutral `--panel-3`/`--dim`, attention `#3a1a18`/`#ff8a72`, warning `#3a2614`/amber. **Keycaps** are 10.5px `--faint` in a 4px-radius `--line` outline. **Status dots** are 6px: green live, `--faint` idle, amber warning, red error, accent selected.
- **Chips** follow `.project-stage-filter` / `.project-portfolio-summary` / `.project-repo-chip`: 999px radius, `--line` border on `--panel`, 11px `--dim` text with 3×9px padding, an optional 6px stage dot and a count; the active chip is `--panel-3` with an `--accent-dim` border and hover borders are `#3a404b`. Summary chips have a semibold `--text` figure on a `--line-soft` border; small chips (repositories on a card) are 9.5px with 1×6px padding, dashed and `--faint` when empty. **Stage badges** follow `.stage-badge`: 10px medium text with a 6px dot, in each stage's colours (concept `#b9a7f6`/`#8f7ac9`/`#3b3350`, planning `#9db3e8`/`#6f8ec9`/`#2f3d55`, active `#7fcf8c`/green/`#26452d`, maintenance `#e5b865`/amber/`#4a3b1d`, paused `#a1a7af`/`#7c838d`, archived `--faint`/`#4d535c`/`#2b2e33`).
- **Select** is a field-styled trigger (`--panel-2`, `--line` border turning `--accent-dim` while open, a `--faint` ▾) that opens a `--panel` menu below it (4px padding, 320px max height, `--panel-3` on hover and on the chosen option); a click anywhere else only closes it. **Checkbox** is a 13px box with a 3px radius, `--panel-2`/`--line` unchecked, accent-filled with a dark ✓ checked. **Field** stacks an 11px uppercase `--faint` label, the control and an 11px `--faint` hint, 5px apart; `section_title` is the dialog's 11px semibold uppercase heading.
- **Dialog** follows `.overlay` + `.modal`: an `rgba(5, 6, 8, 0.62)` backdrop that blocks the window, the modal 10% from the top, 620px (760px wide), `--panel` with a `--line` border and 10px radius; a 13px semibold head with a ✕, a scrolling 16px-padded body with 12px gaps, and a right-aligned footer of buttons. It sizes to its content up to 80% of the window. The **command palette** (⌘K, or the Engineering sidebar's search box) follows `.palette`: the same backdrop, 560px, 10px radius, a head of ⌕, a bare 14px field ("Search workstreams, projects, actions…") and an `esc` **Keycap**, then a `--line`-topped list (max 50% of the window) of up to twelve 12.5px `--dim` rows, 9×16px padding, with the type (Action, Project, View, Workstream) in 10.5px uppercase `--faint` on the right; the active row is `--panel-2` with `--text`, hover makes a row active, ↓/↑ move, Enter or a click runs it, Escape or a press on the backdrop closes it, and "No matches." is the empty note. **New design** is a Dialog with the web's intro hint, Project, Title, "What would you like to design?" (5 rows; Enter is a newline), Entry route and Screens in scope side by side, the two hints, then Cancel and the primary "Create design" (Creating…).
- **Banners** are 12px with 6×10px padding and a trailing action slot: error uses the error tint, neutral is `--panel` / `--line` / `--dim`, warning (provisional design grounding) is the attention tint `#1f1a12` / `#4a3a22` with amber text. **Empty notes** are `--faint`, 12px with 20px padding in a pane, or 11.5px with `8px 14px 10px` padding inside a group. **Panels** are `--panel` (or `--panel-2` raised, `--bg` well) flex columns with `--line` borders on the edges the screen picks.

Native write controls copy the web's: buttons are `.btn` (`--panel-2`, `--line` border), `.btn.primary` (accent fill, dark semibold text) and `.btn.danger` (`#241314` / `#4a2723` / `#ffb3a6`), 12px text, 6px radius. The detail header holds one primary next-step button (the same label `workspaceAction` picks: Approve, Retry, Cancel, Merge to main, Open pull request, Set ready, Fix conflicts…), then Archive/Restore, "Continue in new workstream" (offered while the run is not active and the workstream is not archived; the web's tooltip "Start a new workstream seeded with this workstream's transcript — …") and Open in web. When the latest run failed or stalled, an error **Banner** under the header reads "This run stopped. If the harness session cannot be resumed, continue in a new workstream seeded with this one's transcript." with its own "Continue in new workstream" button; it hides while the dialog is open. The dialog is a 620px **Dialog** "Continue in a new workstream": the 13px `--dim` note, a Harness **Select** of harness instances ("Same as this run (Claude Code · account)", or "(adapter)" when the run does not name its account; then one "Harness · account" row per account the project allows, with its usage summary after an em dash; then "Scripted (deterministic)"), the Model select with the New task dialog's status lines and Refresh / Retry (the scripted hint instead for Scripted), the server's refusal in 11px error red, and Cancel and the primary Continue (Opening…), disabled while the model is unsupported. Changing the harness resets the model to the harness default; on success the new workstream is selected. A pending button shows its label with a trailing ellipsis and every write button dims to 55% opacity until the command answers. Success is never shown optimistically: the state changes when the stream says so. A refusal shows the server's wording in an error banner under the header, and confirmations use the web's sentences in `--dim`. Escape returns focus to the screen, so j/k and 1/2 navigate again.

Every native chat is the one chat module (`apps/native/chat`), so it looks and behaves the same on every surface. The transcript is a 20px-padded column of entries 8px apart, each with a 40px mono `--faint` local clock gutter: the user's prompt in a `--panel-2` box with a `--line` border, the agent's answer as Markdown, system lines at 12px (green for merges, `--faint` for queue and lease noise), reasoning in italic `--dim`, and runs of tool calls, thinking, progress and file changes folded into one activity row (▸/▾ chevron, label, count, duration; amber when a tool call or test failed) that expands into its entries behind a `--line` rule. Items waiting for the user (approvals, questions, failed runs) are **attention cards** pinned between the transcript and the composer (`#1f1a12` fill, `#4a3a22` border or `#5a2a20` when urgent, a kind label in amber or red, title and two-line `--dim` detail, then their buttons); the transcript keeps a one-line amber record ("waiting for your decision"). The composer is a `--panel` bar under the transcript: a multi-line field that grows to 8 rows, then Send (Queue while a turn runs), Send now while a turn can be interrupted, and Stop where the chat allows it. Under it, the last write's refusal (red) or the server's confirmation (`--dim`), and on the right the web's key hint (`↵ send · ⇧↵ new line`, `↵ queue · ⇧↵ new line · ⌘↵ send now` while a turn runs). Enter sends, Shift+Enter inserts a newline, ⌘Enter sends now; an Enter that commits an IME composition does nothing. The draft clears only after the server accepts it.

Where the composer spec takes attachments (the workstream chat), the composer carries the web's images: "Attach image" before the send buttons opens the file picker, image files dropped anywhere on the composer attach (while they are dragged over it the field block takes a 1px dashed accent outline on an `rgba(107, 150, 245, 0.06)` fill and the foot reads "Drop images to attach" in `--faint`), and ⌘V with an image on the clipboard attaches it instead of pasting text. The strip of attachment chips sits above the field (8px gaps; each chip `--panel-2` with a `--line` border, 7px radius, 4px padding, at most 240px: a 42px cover thumbnail on `--bg` with a 5px radius, the 11px name over the 10px mono `--faint` size, and a 15px `--faint` × that turns red on `--panel-3`), the web's refusal sentence in red under the field. Images alone are enough to send. The strip clears with the draft, only once the server accepts the message; a refusal keeps both.

Images in the transcript are read from `/api/attachments/:id` with the client's token, once per attachment, with a `--bg` "Loading image…" / "Image unavailable" placeholder (at most 160×100px) until then. A user message shows its images as thumbnails under the text (up to 240×160px, scaled down, never up); an image the message names with `@⟦name⟧(attachment:id)` instead appears inline as a pill chip (999px radius, `--line` border on `--panel-2`, a 20px round thumbnail and the name; `--accent-dim` border on `--panel-3` on hover; `--faint` with ▣ when the file is gone) and is not repeated in the row. An image the agent published is its own row (220×140px), and a completed run with screenshots adds "N screenshots" to its line and a gallery under it (260×180px); captions sit under a thumbnail in 11px `--faint`. Thumbnails have a `--line` border on `--panel-2`, 6px radius and an `--accent-dim` border on hover. A click opens the **image viewer** (the web's `ImagePreview`) over the window: an `rgba(3, 4, 6, 0.84)` backdrop with 24px padding and a `--panel` sheet (10px radius, `--line` border, 420px to 1200px wide, at most 92% of the window high): a head of the 13px semibold caption or name, the file name in `--faint` when captioned, `N / M` and ✕; the image scaled down to fit on `#08090b` with 38px round ‹ › buttons (`--panel`, `--line` border, `--panel-3` with an `--accent-dim` border on hover) when there is more than one; and a foot of the MIME type and the ← → browse / esc close **Keycaps**. ← and → wrap around, Escape, ✕ or a press on the backdrop closes it, and focus returns where it was.

Where a chat's composer spec has a harness picker (planning, breakout, design), a 11.5px `--faint` "Harness" row above the field holds a **Segmented** of "Project default" and each ready harness (or "Project default · no other harness is ready"); a chosen harness sends the web's `default` model sentinel. While a turn runs, the transcript ends with a live dot and the turn's status in `--dim` ("Waiting for runtime capacity…", "Project manager is working…", the design stage's progress); a failed turn's or a blocked review's error follows in red, with the web's "Last attempt: harness / model" hint.

The native **Planning** and **Design** screens keep the shell (top bar, status bar) and replace the sidebar. Both main panels are one header followed by one **Tabs** strip whose underline sits on the header's bottom hairline; a tab that is not the conversation replaces the transcript in a 20×14px-padded scrolling body while the same composer (and its draft) stays under it.

- **Planning** has no list column. The header is the conversation title (16px semibold), a **Tag** (Project manager, Breakout, External agents), the project name and, for a PM thread, the autonomy policy as a **Segmented** (Review changes · Manage board · Delegate within limits; "Saving…" in `--dim` while the PUT runs). On the right: "+ Breakout" (PM thread) or "← PM thread" (breakout), "Hide context" / "Show context", "Open in web"; a breakout adds its problem line. Tabs, in order: Conversation, Decisions (attention count), History, Breakouts, Notes, Board, Plan. Decisions is the transcript filtered to pending proposals and refinement sessions; History is the web's event lines (semibold title, `--dim` description, `--faint` relative time, `--line-soft` dividers); Breakouts holds a "New breakout" card (Title and Problem fields, primary "Open breakout" / "Opening…"), the PM conversations ("Open" pill on the one showing) with "+ New conversation", then the breakout cards; Notes lists open notes as cards (title, status **Tag**, `--faint` time, `--dim` excerpt, produced tickets) with "Write and refine in web"; Board is the web's `ProjectTaskBoard` for the project (see the board paragraph below); Plan is the Markdown plan with "Updated 3m ago". Notes replaces the composer, as on the web. The right panel is a 300px `--panel` column, "Active work" with a **Count** and a `--faint` "Running, or ready for review or merge.", then one card per running, in-progress, ready-for-review or ready-to-merge workstream: status **Pill**, semibold title, amber attention titles, "Open Engineering ›". Under All Work, Planning shows the web's project picker ("Plan with your project manager", one button per project).
- **Planning board** (the Board tab) follows `.board-*`. The head is a semibold "Planning board" over the `board-sub` line (`N tasks across 1 project · N blocked by design hidden · N ignored hidden`, amber while design-blocked cards are hidden), then on the right the 210px "Filter tasks…" field (title, kind, project, linked feature and workstream titles), the "Blocked by design" and "Ignored" reveal **Chip**s with counts (active = revealed) and "New task in web". Under it the scope bar: an 8px-radius `--line-soft` box with a 9.5px uppercase `--faint` "VIEW", small **Chip**s Everyone / My work / Ready to pick up with counts, the `--faint` hint or `--dim` "N hidden by …" note, and on the right "Set who you are" / "You: Name", which opens a 420px `--panel` "Who you are" box (name, optional email and tracker id, primary "Save identity", "Clear"). Columns are 250px, 9px radius, `--line-soft` border on `--panel`: a 7px status dot (backlog `#71828c`, planned `#7f8fb8`, in progress accent, in review violet, done green, cancelled `--faint`), a 12px semibold label, the **Count** and a dashed `+N` for cards the scope hides; an empty column is a dashed 7px `--line-soft` box with the web's sentence. Cards are 8px-radius `--line` boxes on `--panel-2` (hover border `#343943`) with a 12.5px semibold title and the ← ↑ ↓ → buttons that appear on hover (18px, `--faint`, tooltips "Move to Planned", "Raise priority"…; dimmed when there is nowhere to go); a design-blocked card is dashed at 50% opacity with an amber dashed "Blocked by …" box (stage and pending gate in `--dim`), an ignored one dashed at 68% with an "Ignored · Linear · ENG-1" box; the meta row holds Design/source **Tag**s, "Ignore" / "Restore" for imported tickets, the assignee (a 16px `--accent-dim` circle with 7.5px bold initials and the 10.5px `--dim` name; tooltip "Assigned to Name <email>") or, on hover, a faint "+ Owner", an amber "↻ sync", and the `--faint` progress. Clicking the assignee opens the task page's owner editor inline on the card (a `--bg` box: current owner, "Assign to me" / "Unassign" / "Change owner", and the name / email / tracker id form with primary "Save owner" and "Clear owner"). Dragging a card dims it to 40% and a 234px preview (title and "From Column", `--panel-3`, accent border, 92% opacity) follows the pointer; the column under the pointer takes an accent border on `--panel-3`, and a 2px accent insertion line sits 6px above or below the card under the pointer (its top half is before it). A move shows at once; a refusal puts the board back with an error banner ("Could not move the card. …"), and a move that starts work shows the server's message in a neutral banner.
- **Design** keeps its 320px ticket list under the same sidebar head — a live search field (no keycap) filtering by ticket and feature title, and the primary "+ New design"; with no design the main panel centres the web's 20px semibold "Give the idea room to take shape.", its `--dim` sentence and a primary "Create a design" — (the design picker: the web's Needs you / Designing / In review / Recent groups, 46px rows with the web's wording and tones). Tabs: Conversation, History, Options, Brief, Current state, Spec — the last four were the web's canvas rail. They sit under a canvas line ("Design canvas", `--dim` "Set v2 · 4 options", the grounding **Pill** — amber Provisional / No grounding, green Grounded · commit — `--faint` "Picking pins the spec · no worker starts", "Open gallery") and the warning **Banner** with "Review current state". Options cards are 300px `--panel` blocks (accent border when chosen): the option's HTML rendered live in a 180px frame (`#f5f2ec` paper behind it as it loads, `--line` border, interactive like the web's sandboxed iframe), or for a written direction a 180px `--bg` well ("Written direction · no visual", "No visual"; off macOS, "HTML preview · open it in web"), then name, `--dim` summary, the mono index, Full screen, Reference and primary Choose / Choosing… / Chosen / Not chosen. An HTML spec renders in a 480px frame in the Spec tab. "Open gallery" opens the gallery over the window (the dialog backdrop, 14px inset, a `--bg` panel with a 10px radius): "Design options" with its hint and a ✕, then the set's cards at gallery size (two columns when the window is wider than 1100px; mono index, name and two-line hint, a "Chosen" **Tag**, a 300px live preview or the written direction's Markdown in a scrolling well, then Full screen, "Reference in chat" and "Choose this design"), and the `--faint` "Set v2 · time · harness" line. Full screen opens the web's proposal viewer over everything: a `--panel` sheet (max 1800px, 10px radius) with a head of the format **Tag** (Interactive HTML prototype, Annotated spec, Generated image), the semibold name and `--dim` summary, image zoom (−, 100%, +; 100–300% in 50% steps), "‹ Previous" / "N / M" / "Next ›" across the set, and ✕; the artifact fills the body on white (HTML), `--bg` (image) or as a 900px Markdown column, with a 300px annotations column on the right when there are any; the `--faint` foot reads "View only · gate decisions stay on the design ticket", the format's hint, ← → switch and esc close. Escape closes the viewer, then the gallery, also from inside a prototype; links in a preview open in the browser. A live preview is a native view above GPUI, so it hides whenever a dialog, a select's menu or another overlay is drawn over it. History lists versions as clickable rows (stage **Tag**, "v2 · title", `--faint` time · status · harness, the tab it opens) and gate decisions as cards.

The detail header is 16px semibold title, then a **Tag** or status **Pill** and the project facts in 12px `--dim`, with the screen's actions on the right. Feature cards in the transcript are `--panel` blocks with a `--line` border and 9×12px padding: a proposal (kind **Tag**, semibold title, `--dim` reason, `--faint` status, the web's Apply label as primary and Dismiss), a refinement session (notes behind a 2px `--line` rule, Approve proposal / Reject each, Approve all / Reject all), a breakout (Tag, title, Open/Returned pill, Open breakout). Agent speaker labels ("DESIGN AGENT · BRIEF", "YOU · BRIEF") are 10.5px semibold `--faint` caps. A design review's next step (Start discovery, Approve brief & continue, Approve & hand off, Open the options) is a pinned attention card labelled "next step"; the transcript's options card lists names and summaries with "Open the options", which switches to the Options tab.

The native **Projects** screen keeps the shell's top and status bars and fills the rest with one scrolling page on `--bg`, 18px side padding. The portfolio is the web's: a 10px `--faint` "PORTFOLIO" eyebrow, a 22px semibold "Projects" title and the `N projects · N active · N early stage` line, the search field (280px) and "+ New project" on the right; summary chips (repositories, active workstreams, planning tasks); stage filter chips (All, then each stage with its dot and count); then the projects grouped by stage, each group headed by a 7px dot, 12.5px semibold label, count and the web's hint ("Ideas worth keeping"…). Cards sit in a grid of as many 275px-minimum columns as fit, 10px apart: 9px radius, `--line` border (dashed for concepts, 72% opacity when archived), `--panel-2` lifting to `--panel-3` with a `#3a404b` border on hover; inside, the stage badge and 10px organisation, a 14px semibold name, a two-line 11.5px `--dim` description (or the web's "No description yet…"), up to three repository chips and `+N`, 10px metrics (`N repos · N tasks · N active`) and a `--line-soft` footer with the activity line and "Open ›". Empty and no-match states are the web's dashed 9px boxes with their sentences and button. Cards reorder by drag: the dragged card dims to 40% and a 240px preview (stage badge and 13px semibold name on `--panel-3` with an accent border, 92% opacity) follows the pointer; a card of the same stage under it takes an accent border on `--panel-3` as the drop target, while cards of other stages do not react. The order changes when the server answers, and a refusal is an error banner under the stage filters.

A project page has "‹ All projects", then a hero (10px radius, `--line` border, `--panel-2`): stage badge, organisation and an "imported" **Tag**, a 25px semibold name, the 12px `--dim` description, and the actions (Project settings, Open planning, Open engineering, and the primary "+ New task"), with four metric tiles on the right (16px semibold value, 9.5px uppercase `--faint` label, `--bg` fill, `--line-soft` border). The web's eight tabs follow as a **Segmented** with counts (Repositories, Harnesses, Integrations). Tab panels are `.project-detail-panel`s (`--panel`, `--line-soft` border, 9px radius, an 11.5px semibold `--dim` head with count and actions); wide panels first, then two columns. Rows (planning tasks, workstreams) are a status dot, a truncated title and 10px `--faint` meta, `--panel-2` on hover. The Harnesses tab lists one 230px card per instance (checkbox and title, harness name and version, identity, plan) at 62% opacity until assigned and with an `--accent-dim` border and "default" tag for the default; then the default harness and a model **Select** per assigned harness with its catalogue line and "Refresh list", the web's banners, and "Save harness assignment" as the primary button, enabled only while the draft differs and no saved model is unsupported. Integrations has the web's Linear and GitHub Issues forms in their panels: two-column **Field** rows, a masked API key field (one `*` per character), each sync toggle a **Checkbox** with its hint indented under the label, the last-synced line and banners, then a footer with "Remove connection" (danger) on the left and "↻ Sync now" and Save on the right. Removing asks first in a warning **Banner** with Remove / Keep, the native stand-in for the web's `window.confirm`. The GitHub repository picker is an inline `--bg` box (search field, a 260px scrolling list of repository rows with name in mono, Private/Public and default branch, description; Refresh, Cancel). A device flow in progress shows a neutral box with "Enter this code on GitHub:" and the code in mono, then Copy code, "Open GitHub device authorization ↗" and Cancel, and the web's waiting hint. Forge provider cards and repository links follow. About carries the tab order with "‹ Earlier" / "Later ›" and ⌥← / ⌥→ **Keycaps** for the same move from the keyboard. The Agents tab is the web's MCP access panel: a wide panel of client cards (min 280px, wrapping, `--accent-dim` border when granted) with a granted / no access **Tag**, the token prefix line, the four scope **Checkbox**es and the grant / Rotate token / Revoke client buttons (revocations `.btn.danger`), a create row (field and primary "Create client"), then the call log and revoked clients as dot rows; a new token sits in an `--accent-dim` box with the token in mono on `--bg`, Copy (primary) and Done. "Import from Conductor" sits beside "+ New project" and opens a wide **Dialog**: the 14px repository count over the counts hint with the mono database path on the right, the search field with Active only / Select all / None, then per organisation an uppercase `--faint` heading with a count and a bordered row per repository (checkbox, semibold name with hidden / imported tags, 10.5px `--dim` workspace line, an amber reason, the last-activity time; `--accent-dim` border when ticked, 60% opacity when it cannot be imported); the footer is Cancel, Re-sync N, Refresh and the primary Import N projects. The New task dialog is the web's `.modal` (620px): Title, an Objective block whose uppercase label row carries "Attach image" and which takes an accent border on `--panel-2` while files are dragged over it, the chat composer's strip of attachment chips (42px thumbnail, 11px name, 10px mono `--faint` size, × remove) and the attachment error in red; Risk and Harness side by side; the Model select with its status lines (red unsupported or unavailable, amber unverified or stale, `--faint` model count) and Refresh / Retry (Checking…), or the Auto / Scripted hint; the allowed-harness hint; Harness config with "This project assigns this account to …"; Project; Repository (a select, the single repository with `--faint` remote and base, or the red "no repository yet" banner); the gate hint; then the server's refusal. The footer is Cancel and the primary "Create task" (Creating…), disabled while the model is unsupported or the project has no repository. The project dialog is the web's (Name, Description, Stage; first repository when creating; repositories with Remove, Assign an existing repository, Add repository when managing), with the server's refusal in an error banner and its confirmation in a neutral one.

Native Markdown follows `.markdown`: 13px text on a 19px line, H1 16px, H2 14.5px, smaller headings at body size, all semibold. Lists use a `--faint` bullet or number in a 14px gutter. Fenced code sits in a `--bg` well with a `--line-soft` border, using 11.5px mono on 17px lines in `#c9cdd4`. Inline code is `#e6c07b` on `--panel-3`, because GPUI highlights cannot switch font family mid-line. Links are accent-coloured and underlined. Quotes have a 2px `--line` left rule and `--dim` text. Tables are a `--line` grid with a `--panel` semibold header and equal-width cells that wrap at narrow widths. Timeline clocks use local time. See `docs/architecture/03-native-surfaces.md`.
