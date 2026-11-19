//! Every autopilot-ui component in its states, on one screen.
//!
//!   cargo run -p autopilot-ui --example gallery [-- --capture out.png]
//!
//! The controls are live: tabs, segments, groups and the list (click, or
//! focus it and use ↓/j ↑/k) change state, and the field takes text.

use autopilot_ui::prelude::*;
use autopilot_ui::theme::{color, text, theme, UI_FONT};
use autopilot_ui::disclosure::nested;
use autopilot_ui::{
    code_block, harness, markdown, mono, role_label, Banner, Button, Checkbox, Chip, Collapsible,
    Count, CountTone, Disclosure, DotTone, EmptyNote, Field, Keycap, Panel, PathField, Pill, Ring,
    Segmented,
    Select, SelectableList, StageBadge, StatusDot, Surface, Tabs, Tag, TextInput,
};
use gpui::{
    div, prelude::*, px, size, AnyElement, App, Application, Bounds, Context, Entity, FocusHandle,
    Focusable, FontWeight, SharedString, TitlebarOptions, UniformListScrollHandle, Window,
    WindowBounds, WindowOptions,
};
use autopilot_shared::design::ProjectTask;
use autopilot_shared::task_refs::TaskDirectory;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

const STATUSES: [(&str, &str); 9] = [
    ("running", "Running"),
    ("needs_action", "Needs you"),
    ("ready_to_merge", "Ready"),
    ("backlog", "Backlog"),
    ("in_progress", "In progress"),
    ("done", "Done"),
    ("failed", "Failed"),
    ("cancelled", "Cancelled"),
    ("archived", "Archived"),
];

const ROWS: [&str; 8] = [
    "Add a health endpoint",
    "Fix the flaky login test",
    "Migrate settings to GraphQL",
    "Rotate the deploy key",
    "Bump GPUI to 0.2.3",
    "Profile the diff view",
    "Document the line protocol",
    "Remove the legacy chat aliases",
];

const SAMPLE: &str = "Changed **3 files** on `agent/health`:\n\n\
- added `GET /health`\n  - with a 200 response\n- a test in `test/health.test.js`\n\n\
| File | Status |\n| --- | ---: |\n| `health.ts` | added |\n| `health.test.js` | changed |\n\n\
```ts\nconst ok = true;\n```\n\n\
See [the docs](https://example.com/docs). Follows ptask_92e782f4a3; \
ptask_0000000000 was deleted, and `ptask_92e782f4a3` in code stays literal.";

struct Gallery {
    tab: usize,
    segment: usize,
    checked: bool,
    chip: usize,
    choice: Option<usize>,
    open: [bool; 2],
    selected: Option<usize>,
    list_focus: FocusHandle,
    list_scroll: UniformListScrollHandle,
    field: Entity<TextInput>,
    filled: Entity<TextInput>,
    folder: Entity<PathField>,
    ticked: [bool; 3],
}

impl Gallery {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| TextInput::new("Message the agent…", cx));
        let filled = cx.new(|cx| TextInput::new("", cx));
        window.focus(&field.focus_handle(cx));
        Self {
            tab: 0,
            segment: 1,
            checked: true,
            chip: 0,
            choice: None,
            open: [true, false],
            selected: Some(1),
            list_focus: cx.focus_handle(),
            list_scroll: UniformListScrollHandle::new(),
            field,
            filled,
            folder: cx.new(|cx| {
                let field = PathField::new("git@github.com:acme/checkout.git, or drop a folder", cx);
                field.input().update(cx, |input, cx| {
                    input.set_text("/Volumes/Development/Web/Kadima/home-network", cx)
                });
                field
            }),
            ticked: [true, true, false],
        }
    }
}

fn section(title: &'static str) -> gpui::Div {
    div().flex().flex_col().gap(px(10.)).child(
        div()
            .text_size(text::small())
            .text_color(color(theme().base.faint))
            .child(title.to_uppercase()),
    )
}

fn row() -> gpui::Div {
    div().flex().flex_wrap().items_center().gap(px(8.))
}

impl Render for Gallery {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;

        let buttons = section("Buttons").children([
            row()
                .child(Button::new("plain", "Archive"))
                .child(Button::new("primary", "Merge to main").primary())
                .child(Button::new("danger", "Deny").danger())
                .child(Button::new("plain-disabled", "Open in web").disabled(true))
                .child(
                    Button::new("primary-disabled", "Send")
                        .primary()
                        .disabled(true),
                ),
            row()
                .child(Button::new("plain-pending", "Retry").pending(true))
                .child(
                    Button::new("primary-pending", "Approve")
                        .primary()
                        .pending(true),
                )
                .child(
                    Button::new("send-pending", "Send")
                        .primary()
                        .pending(true)
                        .pending_label("Sending…"),
                )
                .child(Button::new("danger-pending", "Deny").danger().pending(true)),
        ]);

        let labels = section("Pills, tags, counts, keycaps, dots").children([
            row().children(STATUSES.map(|(status, label)| Pill::new(status, label))),
            row()
                .child(Tag::new("conductor"))
                .child(Count::new(12))
                .child(Count::new(3).tone(CountTone::Attention))
                .child(Count::new(2).tone(CountTone::Warning))
                .child(Keycap::new("⌘K"))
                .child(Keycap::new("j"))
                .child(Keycap::new("⌘↵"))
                .child(
                    div()
                        .text_color(color(base.dim))
                        .child(mono("agent/add-health-8c1cd")),
                ),
            row()
                .text_size(text::small())
                .text_color(color(base.faint))
                .children(
                    [
                        (DotTone::Live, "live"),
                        (DotTone::Idle, "connecting"),
                        (DotTone::Warning, "reconnecting"),
                        (DotTone::Error, "offline"),
                        (DotTone::Accent, "selected"),
                    ]
                    .map(|(tone, label)| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .child(StatusDot::new(tone))
                            .child(label)
                    }),
                ),
        ]);

        let choices = section("Tabs and segmented").children([
            Tabs::new("tabs")
                .items(["Activity", "Changes", "Decisions"])
                .count(2, 3)
                .selected(self.tab)
                .on_select(cx.listener(|this, ix: &usize, _, cx| {
                    this.tab = *ix;
                    cx.notify();
                }))
                .into_any_element(),
            row()
                .child(
                    Segmented::new("views")
                        .items(["Planning", "Engineering", "Design"])
                        .selected(self.segment)
                        .on_select(cx.listener(|this, ix: &usize, _, cx| {
                            this.segment = *ix;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        ]);

        let stages = ["concept", "active", "maintenance", "archived"];
        let forms = section("Chips, stage badges and form controls").children([
            row()
                .children(stages.iter().map(|stage| StageBadge::new(*stage, *stage)))
                .into_any_element(),
            row()
                .children(
                    ["All", "Concept", "Active"]
                        .iter()
                        .enumerate()
                        .map(|(ix, label)| {
                            let mut chip = Chip::new(*label).count(ix + 1).active(self.chip == ix);
                            if ix > 0 {
                                chip = chip.dot(theme().stage(stages[ix - 1]).dot);
                            }
                            chip.on_click(
                                ("chip", ix),
                                cx.listener(move |this, _, _, cx| {
                                    this.chip = ix;
                                    cx.notify();
                                }),
                            )
                        }),
                )
                .child(Chip::new("repositories").figure("12"))
                .child(Chip::new("checkout-web").small())
                .child(Chip::new("No repositories").small().quiet().dashed())
                .into_any_element(),
            row()
                .child(
                    Checkbox::new("check", "Only projects I'm actively working on")
                        .checked(self.checked)
                        .on_toggle(cx.listener(|this, on: &bool, _, cx| {
                            this.checked = *on;
                            cx.notify();
                        })),
                )
                .child(Checkbox::new("check-off", "Disabled").disabled(true))
                .into_any_element(),
            Field::new(
                "Stage",
                Select::new("stage")
                    .options(["Concept", "Planning", "Active"])
                    .selected(self.choice)
                    .placeholder("Choose a stage…")
                    .on_select(cx.listener(|this, ix: &usize, _, cx| {
                        this.choice = Some(*ix);
                        cx.notify();
                    })),
            )
            .hint("Stage describes the project itself.")
            .into_any_element(),
        ]);

        let notices = section("Banners and empty notes").children([
            Banner::error("The control plane refused the merge: the branch has conflicts.")
                .into_any_element(),
            Banner::neutral("Engineering is open in the native window.")
                .action(Button::new("show-here", "Show here instead"))
                .into_any_element(),
            Banner::warning("Grounding is provisional — 2 current-product items missing.")
                .action(Button::new("review-current", "Review current state"))
                .into_any_element(),
            Panel::new()
                .surface(Surface::Well)
                .border_1()
                .rounded(theme().radius())
                .child(EmptyNote::new(
                    "No workstreams yet.\nCreate one with New task (⌘N).",
                ))
                .into_any_element(),
        ]);

        let tree = section("Disclosure, code block, ring and role label").children([
            role_label("ASSISTANT").into_any_element(),
            Disclosure::new("disclosure-open", "Bash · inspect widgets")
                .open(true)
                .on_toggle(|_, _, _| {})
                .child(code_block("$ rg -n Activity\nactivity.rs:10: pub struct Activity;"))
                .child(nested(
                    Disclosure::new("disclosure-closed", "Output · 1 line").on_toggle(|_, _, _| {}),
                ))
                .into_any_element(),
            Disclosure::new("disclosure-plain", "Grep · withheld, nothing to open")
                .into_any_element(),
            row()
                .child(Ring::new(true))
                .child("Working")
                .child(Ring::new(false))
                .child("Completed")
                .into_any_element(),
        ]);

        let fields = section("Text input").children([
            self.field.clone().into_any_element(),
            self.filled.clone().into_any_element(),
        ]);

        let scan = [
            (".env", "412 B", "environment file"),
            ("apps/web/.env.local", "1.2 KB", "environment file"),
            ("certs/dev.pem", "1.7 KB", "key or certificate"),
        ];
        let folders = section("Path field, checkout summary and vault scan list").children([
            Field::new("Remote URL or local checkout", self.folder.clone())
                .hint("github.com/kadima-tech/home-network · main · 3 local config files found")
                .into_any_element(),
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .children(scan.iter().enumerate().map(|(ix, (path, size, reason))| {
                    row()
                        .child(
                            Checkbox::new(("scan", ix), *path)
                                .checked(self.ticked[ix])
                                .on_toggle(cx.listener(move |this, on: &bool, _, cx| {
                                    this.ticked[ix] = *on;
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .text_size(text::small())
                                .text_color(color(base.faint))
                                .child(format!("{size} · {reason}")),
                        )
                }))
                .into_any_element(),
        ]);

        let mut tasks = TaskDirectory::default();
        tasks.set(&[ProjectTask {
            id: "ptask_92e782f4a3".into(),
            title: "Add a health endpoint".into(),
            status: "in_progress".into(),
            ..Default::default()
        }]);
        let links = markdown::LinkHandler::new(|url: &str, cx: &mut App| cx.open_url(url))
            .with_tasks(Rc::new(RefCell::new(tasks)), |_: &str, _: &mut App| {});
        let prose = section("Markdown").child(
            Panel::new()
                .surface(Surface::Raised)
                .border_1()
                .rounded(theme().radius())
                .px(px(12.))
                .py(px(8.))
                .gap(px(6.))
                .line_height(px(19.))
                .children(markdown::render(SAMPLE, "sample", &links)),
        );

        let groups = [
            ("Running", 3usize, CountTone::Neutral),
            ("Needs you", 2, CountTone::Attention),
        ];
        let sidebar = Panel::new()
            .w(px(300.))
            .flex_none()
            .h_full()
            .border_r_1()
            .children(groups.iter().enumerate().map(|(ix, (label, count, tone))| {
                Collapsible::new(("group", ix), *label)
                    .count(*count)
                    .count_tone(*tone)
                    .open(self.open[ix])
                    .when(ix == 0, |group| group.first())
                    .on_toggle(cx.listener(move |this, open: &bool, _, cx| {
                        this.open[ix] = *open;
                        cx.notify();
                    }))
                    .child(EmptyNote::new("Nothing running.").compact())
            }))
            .child(
                Collapsible::new("list-group", "Selectable list")
                    .count(ROWS.len())
                    .child(
                        div().h(px(8. * 34.)).flex().flex_col().child(
                            SelectableList::new("rows", ROWS.len(), |ix, _, _| list_row(ix))
                                .row_height(px(34.))
                                .selected(self.selected)
                                .track_scroll(self.list_scroll.clone())
                                .track_focus(&self.list_focus)
                                .on_select(cx.listener(|this, ix: &usize, window, cx| {
                                    this.selected = Some(*ix);
                                    window.focus(&this.list_focus);
                                    cx.notify();
                                })),
                        ),
                    ),
            );

        let main = div()
            .id("gallery")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px(px(24.))
            .py(px(20.))
            .flex()
            .flex_col()
            .gap(px(22.))
            .child(
                div()
                    .text_size(text::title())
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("autopilot-ui"),
            )
            .child(folders)
            .child(buttons)
            .child(labels)
            .child(choices)
            .child(forms)
            .child(notices)
            .child(tree)
            .child(fields)
            .child(prose);

        div()
            .size_full()
            .flex()
            .bg(color(base.bg))
            .text_color(color(base.text))
            .font_family(UI_FONT)
            .text_size(text::body())
            .child(sidebar)
            .child(main)
    }
}

fn list_row(ix: usize) -> AnyElement {
    div()
        .flex_1()
        .min_w_0()
        .px(px(12.))
        .flex()
        .items_center()
        .gap(px(8.))
        .child(Pill::new(STATUSES[ix % 4].0, STATUSES[ix % 4].1))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(SharedString::from(ROWS[ix])),
        )
        .into_any_element()
}

fn main() {
    let mut capture: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--capture" {
            capture = args.next().map(PathBuf::from);
        }
    }

    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(1100.), px(1000.)), cx);
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("autopilot-ui gallery".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| {
                cx.new(|cx| {
                    let gallery = Gallery::new(window, cx);
                    gallery
                        .filled
                        .update(cx, |input, cx| input.set_text("Ship it", cx));
                    if let Some(path) = capture.clone() {
                        harness::capture_after(path, Duration::from_secs(2), true, window, cx);
                    }
                    gallery
                })
            },
        );
        if window.is_err() {
            cx.quit();
        }
        cx.activate(true);
    });
}
