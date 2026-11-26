//! The planning board's rules, ported from the web's `ProjectTaskBoard`,
//! `store.filterProjectTasks` and `reorderProjectTaskIds`: the filters and
//! scoped views, the card and column wording, and the moves a drag or a card
//! button posts as `projectTask.reorder`.

use crate::design::{stage_label, BoardColumn, ProjectTask, TaskAssignee, BOARD_COLUMNS};
use crate::present::{contains_needle, count_noun, parse_iso_seconds, search_needle};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};

/// The board's scoped views: cuts of the same columns, never separate boards.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BoardScope {
    #[default]
    All,
    Mine,
    Ready,
}

impl BoardScope {
    pub const ALL: [BoardScope; 3] = [BoardScope::All, BoardScope::Mine, BoardScope::Ready];

    pub fn label(self) -> &'static str {
        match self {
            BoardScope::All => "Everyone",
            BoardScope::Mine => "My work",
            BoardScope::Ready => "Ready to pick up",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            BoardScope::All => "Every ticket in the current project and text filters",
            BoardScope::Mine => "Tickets assigned to you",
            BoardScope::Ready => "Unassigned tickets that are not blocked and not already running",
        }
    }

    pub fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|scope| *scope == self)
            .unwrap_or(0)
    }
}

impl<'de> Deserialize<'de> for BoardScope {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match Value::deserialize(deserializer)?.as_str() {
            Some("mine") => BoardScope::Mine,
            Some("ready") => BoardScope::Ready,
            _ => BoardScope::All,
        })
    }
}

/// How far back "Recently touched" looks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum TouchedWindow {
    #[serde(rename = "24h")]
    Day,
    #[serde(rename = "3d")]
    ThreeDays,
    #[default]
    #[serde(rename = "7d")]
    Week,
    #[serde(rename = "30d")]
    Month,
}

impl TouchedWindow {
    pub const ALL: [TouchedWindow; 4] = [
        TouchedWindow::Day,
        TouchedWindow::ThreeDays,
        TouchedWindow::Week,
        TouchedWindow::Month,
    ];

    /// The segmented control's label.
    pub fn label(self) -> &'static str {
        match self {
            TouchedWindow::Day => "24h",
            TouchedWindow::ThreeDays => "3d",
            TouchedWindow::Week => "7d",
            TouchedWindow::Month => "30d",
        }
    }

    /// "in the last …" wording.
    pub fn span(self) -> &'static str {
        match self {
            TouchedWindow::Day => "24 hours",
            TouchedWindow::ThreeDays => "3 days",
            TouchedWindow::Week => "7 days",
            TouchedWindow::Month => "30 days",
        }
    }

    pub fn seconds(self) -> i64 {
        const DAY: i64 = 86_400;
        match self {
            TouchedWindow::Day => DAY,
            TouchedWindow::ThreeDays => 3 * DAY,
            TouchedWindow::Week => 7 * DAY,
            TouchedWindow::Month => 30 * DAY,
        }
    }

    pub fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|window| *window == self)
            .unwrap_or(0)
    }
}

impl<'de> Deserialize<'de> for TouchedWindow {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match Value::deserialize(deserializer)?.as_str() {
            Some("24h") => TouchedWindow::Day,
            Some("3d") => TouchedWindow::ThreeDays,
            Some("30d") => TouchedWindow::Month,
            _ => TouchedWindow::Week,
        })
    }
}

/// When the ticket was last touched, in Unix seconds: created, edited,
/// moved, its discovery or design gate changed (the ticket's `updatedAt`), or
/// a run or review event on one of its workstreams (theirs).
pub fn last_touched(task: &ProjectTask) -> Option<i64> {
    [&task.created_at, &task.updated_at]
        .into_iter()
        .chain(task.workstreams.iter().map(|ws| &ws.updated_at))
        .filter_map(|at| parse_iso_seconds(at))
        .max()
}

/// Touched at or after the window's start, so a ticket touched just inside
/// it counts.
pub fn touched_within(task: &ProjectTask, window: TouchedWindow, now: i64) -> bool {
    last_touched(task).is_some_and(|at| at >= now - window.seconds())
}

/// Who "me" is for My work. There is no sign-in, so this is a local
/// preference matched against a ticket's provider-neutral assignee.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BoardViewer {
    pub id: Option<String>,
    pub name: String,
    pub email: Option<String>,
}

fn optional(text: &str) -> Option<String> {
    Some(text.trim().to_owned()).filter(|text| !text.is_empty())
}

impl BoardViewer {
    /// `saveIdentity`: trimmed, empty optional fields dropped, and no viewer
    /// without a name.
    pub fn new(name: &str, email: &str, id: &str) -> Option<Self> {
        Some(Self {
            id: optional(id),
            name: optional(name)?,
            email: optional(email),
        })
    }

    pub fn assignee(&self) -> TaskAssignee {
        TaskAssignee {
            id: self.id.clone(),
            name: self.name.clone(),
            email: self.email.clone(),
        }
    }
}

fn viewer<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<BoardViewer>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or("");
    Ok(BoardViewer::new(text("name"), text("email"), text("id")))
}

/// The board's filters, kept in the window state like the web keeps them in
/// `localStorage`. The project is the screen's selection, not a filter here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BoardFilters {
    pub query: String,
    pub show_design_blocked: bool,
    pub show_ignored: bool,
    pub scope: BoardScope,
    #[serde(deserialize_with = "viewer")]
    pub viewer: Option<BoardViewer>,
    /// Only tickets touched within `touched_window`.
    pub recently_touched: bool,
    /// Kept while the filter is off, so turning it back on restores it.
    pub touched_window: TouchedWindow,
}

impl BoardFilters {
    /// The window in effect, when the recently-touched filter is on.
    pub fn touched(&self) -> Option<TouchedWindow> {
        self.recently_touched.then_some(self.touched_window)
    }
}

/// `assigneeInitials`: two letters of a single name, else first and last
/// initials.
pub fn assignee_initials(name: &str) -> String {
    let parts: Vec<&str> = name.split_whitespace().collect();
    match parts.as_slice() {
        [] => "?".to_owned(),
        [one] => one.chars().take(2).collect::<String>().to_uppercase(),
        [first, .., last] => first
            .chars()
            .take(1)
            .chain(last.chars().take(1))
            .collect::<String>()
            .to_uppercase(),
    }
}

/// The avatar's tooltip.
pub fn assignee_title(assignee: &TaskAssignee) -> String {
    match &assignee.email {
        Some(email) => format!("Assigned to {} <{email}>", assignee.name),
        None => format!("Assigned to {}", assignee.name),
    }
}

/// `taskAssignedTo`: a tracker id wins when both sides have one, then
/// email, then the display name.
pub fn assigned_to(task: &ProjectTask, viewer: Option<&BoardViewer>) -> bool {
    let (Some(viewer), Some(assignee)) = (viewer, task.assignee.as_ref()) else {
        return false;
    };
    if viewer.name.trim().is_empty() {
        return false;
    }
    if let (Some(a), Some(b)) = (&viewer.id, &assignee.id) {
        return a == b;
    }
    if let (Some(a), Some(b)) = (&viewer.email, &assignee.email) {
        return a.trim().eq_ignore_ascii_case(b.trim());
    }
    viewer.name.trim().to_lowercase() == assignee.name.trim().to_lowercase()
}

pub fn is_running(task: &ProjectTask) -> bool {
    task.status == "in_progress" || task.progress.running > 0
}

/// Nobody owns it, no unapproved design blocks it, nothing has started, and
/// it sits in Backlog or Planned.
pub fn ready_to_pick_up(task: &ProjectTask) -> bool {
    task.assignee.is_none()
        && task.design_block.is_none()
        && !is_running(task)
        && matches!(task.status.as_str(), "backlog" | "planned")
}

/// Only work imported from a tracker can be ignored.
pub fn ignorable(task: &ProjectTask) -> bool {
    task.external_source.is_some()
}

fn hidden_as_ignored(task: &ProjectTask, filters: &BoardFilters) -> bool {
    !filters.show_ignored && task.ignored && ignorable(task)
}

fn matches_query(task: &ProjectTask, project_name: &str, needle: &str) -> bool {
    let mut fields = vec![
        task.title.as_str(),
        task.kind.as_str(),
        project_name,
        task.design_for_task_title.as_deref().unwrap_or(""),
    ];
    fields.extend(task.workstreams.iter().map(|ws| ws.title.as_str()));
    contains_needle(&fields, needle)
}

fn in_scope(task: &ProjectTask, scope: BoardScope, viewer: Option<&BoardViewer>) -> bool {
    match scope {
        BoardScope::All => true,
        BoardScope::Mine => assigned_to(task, viewer),
        BoardScope::Ready => ready_to_pick_up(task),
    }
}

fn visible(task: &ProjectTask, filters: &BoardFilters) -> bool {
    (filters.show_design_blocked || task.design_block.is_none())
        && !hidden_as_ignored(task, filters)
}

fn recent_enough(task: &ProjectTask, filters: &BoardFilters, now: i64) -> bool {
    filters
        .touched()
        .is_none_or(|window| touched_within(task, window, now))
}

/// `filterProjectTasks` for one project: text, design-blocked and ignored
/// filters, recently touched as of `now` (Unix seconds), then the scope.
pub fn filter_tasks<'a>(
    tasks: &'a [ProjectTask],
    project_id: &str,
    project_name: &str,
    filters: &BoardFilters,
    now: i64,
) -> Vec<&'a ProjectTask> {
    let needle = search_needle(&filters.query);
    tasks
        .iter()
        .filter(|task| task.project_id == project_id)
        .filter(|task| visible(task, filters))
        .filter(|task| matches_query(task, project_name, &needle))
        .filter(|task| recent_enough(task, filters, now))
        .filter(|task| in_scope(task, filters.scope, filters.viewer.as_ref()))
        .collect()
}

fn by_board_order(a: &&ProjectTask, b: &&ProjectTask) -> std::cmp::Ordering {
    a.sort_order
        .total_cmp(&b.sort_order)
        .then_with(|| a.created_at.cmp(&b.created_at))
}

/// One rendered column: its tasks in board order and how many the scope hid.
pub struct ColumnView<'a> {
    pub column: BoardColumn,
    pub tasks: Vec<&'a ProjectTask>,
    pub hidden_by_scope: usize,
}

/// Everything the board header, scope bar and columns show, with the counts
/// the web derives so a card never disappears without saying so.
pub struct BoardView<'a> {
    pub shown: usize,
    pub columns: Vec<ColumnView<'a>>,
    pub blocked: usize,
    pub ignored: usize,
    pub hidden_blocked: usize,
    pub hidden_ignored: usize,
    pub hidden_by_scope: usize,
    /// The recently-touched window in effect.
    pub touched: Option<TouchedWindow>,
    /// Shown but for the recently-touched filter.
    pub hidden_by_touched: usize,
    pub scope_counts: [usize; 3],
}

/// One pass over the tasks: a big board re-renders on every frame it scrolls,
/// so the counts are tallied together rather than by re-filtering per count.
/// The recently-touched filter applies before everything else counted, so
/// the scope counts are of what the window shows; `now` is Unix seconds.
pub fn board_view<'a>(
    tasks: &'a [ProjectTask],
    project_id: &str,
    project_name: &str,
    filters: &BoardFilters,
    now: i64,
) -> BoardView<'a> {
    let needle = search_needle(&filters.query);
    let viewer = filters.viewer.as_ref();
    let mut lists: [Vec<&ProjectTask>; BOARD_COLUMNS.len()] = Default::default();
    let mut base_in = [0usize; BOARD_COLUMNS.len()];
    let mut revealed_in = [0usize; BOARD_COLUMNS.len()];
    let (mut shown, mut base, mut revealed, mut blocked, mut ignored) = (0, 0, 0, 0, 0);
    let mut hidden_by_touched = 0;
    let mut scope_counts = [0usize; 3];
    for task in tasks {
        if task.project_id != project_id || !matches_query(task, project_name, &needle) {
            continue;
        }
        let in_view = visible(task, filters);
        if !recent_enough(task, filters, now) {
            hidden_by_touched +=
                usize::from(in_view && in_scope(task, filters.scope, viewer));
            continue;
        }
        let column = BOARD_COLUMNS.iter().position(|c| c.status == task.status);
        base += 1;
        if let Some(column) = column {
            base_in[column] += 1;
        }
        for (count, scope) in scope_counts.iter_mut().zip(BoardScope::ALL) {
            if in_view && in_scope(task, scope, viewer) {
                *count += 1;
            }
        }
        if !in_scope(task, filters.scope, viewer) {
            continue;
        }
        revealed += 1;
        blocked += usize::from(task.design_block.is_some());
        ignored += usize::from(task.ignored && ignorable(task));
        if let Some(column) = column {
            revealed_in[column] += 1;
        }
        if in_view {
            shown += 1;
            if let Some(column) = column {
                lists[column].push(task);
            }
        }
    }
    let columns = BOARD_COLUMNS
        .iter()
        .zip(lists)
        .enumerate()
        .map(|(index, (column, mut list))| {
            list.sort_by(by_board_order);
            ColumnView {
                column: *column,
                tasks: list,
                hidden_by_scope: base_in[index].saturating_sub(revealed_in[index]),
            }
        })
        .collect();
    BoardView {
        shown,
        columns,
        blocked,
        ignored,
        hidden_blocked: if filters.show_design_blocked {
            0
        } else {
            blocked
        },
        hidden_ignored: if filters.show_ignored { 0 } else { ignored },
        hidden_by_scope: base - revealed,
        touched: filters.touched(),
        hidden_by_touched,
        scope_counts,
    }
}

impl BoardView<'_> {
    /// The `board-sub` line under the title.
    pub fn summary(&self) -> String {
        let mut line = format!("{} across 1 project", count_noun(self.shown, "task"));
        if self.blocked > 0 {
            line.push_str(&if self.hidden_blocked > 0 {
                format!(" · {} blocked by design hidden", self.hidden_blocked)
            } else {
                format!(" · {} blocked by design shown", self.blocked)
            });
        }
        if self.ignored > 0 {
            line.push_str(&if self.hidden_ignored > 0 {
                format!(" · {} ignored hidden", self.hidden_ignored)
            } else {
                format!(" · {} ignored shown", self.ignored)
            });
        }
        if let Some(window) = self.touched {
            line.push_str(&format!(" · touched in the last {}", window.span()));
        }
        line
    }

    /// The tooltip and note beside the recently-touched control.
    pub fn touched_note(&self) -> String {
        match self.touched {
            None => "Show only tickets created or worked on recently".to_owned(),
            Some(window) if self.hidden_by_touched > 0 => format!(
                "{} not touched in the last {} hidden",
                self.hidden_by_touched,
                window.span()
            ),
            Some(window) => format!("Every ticket here was touched in the last {}", window.span()),
        }
    }

    /// The scope bar's note after the buttons.
    pub fn scope_note(&self, scope: BoardScope) -> String {
        match scope {
            BoardScope::All => "Every ticket that matches the project and text filters".to_owned(),
            _ if self.hidden_by_scope > 0 => {
                format!("{} hidden by {}", self.hidden_by_scope, scope.label())
            }
            _ => format!("{} hides nothing here", scope.label()),
        }
    }

    /// The `board-empty-hint` sentence when nothing matches.
    pub fn empty_message(&self, filters: &BoardFilters) -> String {
        let scope = filters.scope;
        let mut text = match (scope, &filters.viewer, self.touched) {
            (BoardScope::Mine, Some(viewer), _) => {
                format!("No tickets are assigned to {} in this view.", viewer.name)
            }
            (BoardScope::Mine, None, _) => {
                "No one is set as you yet, so the board cannot tell which tickets are yours."
                    .to_owned()
            }
            (BoardScope::Ready, _, _) => "Nothing is ready to pick up in this view.".to_owned(),
            (BoardScope::All, _, Some(window)) => format!(
                "No tickets were created or worked on in the last {}.",
                window.span()
            ),
            _ => "No planning tasks match this view. Create one to describe what you intend to do — it does not start an agent.".to_owned(),
        };
        if scope != BoardScope::All && self.hidden_by_scope > 0 {
            let n = self.hidden_by_scope;
            text.push_str(&format!(
                " {n} ticket{} hidden by {}.",
                if n == 1 { " is" } else { "s are" },
                scope.label()
            ));
        }
        if let Some(window) = self.touched.filter(|_| self.hidden_by_touched > 0) {
            let n = self.hidden_by_touched;
            text.push_str(&format!(
                " {n} ticket{} hidden because {} not touched in the last {}.",
                if n == 1 { " is" } else { "s are" },
                if n == 1 { "it was" } else { "they were" },
                window.span()
            ));
        }
        if self.hidden_blocked > 0 {
            let n = self.hidden_blocked;
            text.push_str(&format!(
                " {n} ticket{} hidden because {} design is not approved.",
                if n == 1 { " is" } else { "s are" },
                if n == 1 { "its" } else { "their" }
            ));
        }
        if self.hidden_ignored > 0 {
            let n = self.hidden_ignored;
            text.push_str(&format!(
                " {n} external ticket{} hidden because you ignored {}.",
                if n == 1 { " is" } else { "s are" },
                if n == 1 { "it" } else { "them" }
            ));
        }
        text
    }
}

/// `columnEmptyMessage`.
pub fn column_empty(filters: &BoardFilters, column: &BoardColumn) -> String {
    match (filters.scope, &filters.viewer) {
        (BoardScope::Mine, Some(viewer)) => format!("Nothing assigned to {} here", viewer.name),
        (BoardScope::Mine, None) => "Set who you are to fill this view".to_owned(),
        (BoardScope::Ready, _) if !matches!(column.status, "cancelled" | "done") => {
            "Nothing ready to pick up here".to_owned()
        }
        (BoardScope::All, _) if filters.recently_touched => format!(
            "Nothing touched in the last {}",
            filters.touched_window.span()
        ),
        _ => column.empty.to_owned(),
    }
}

/// `blockedByLabel`: the linked design ticket, then where it is.
pub fn blocked_label(task: &ProjectTask) -> Option<(String, String)> {
    let block = task.design_block.as_ref()?;
    let stage = match block.stage.as_deref().map(stage_label) {
        Some(label) if !label.is_empty() => label,
        _ => "Not started",
    };
    let detail = match &block.awaiting_gate {
        Some(gate) => format!("{stage} · {} pending", gate.to_uppercase()),
        None => stage.to_owned(),
    };
    Some((format!("Blocked by {}", block.design_task_title), detail))
}

pub const SKIP_DESIGN_REASON_REQUIRED: &str = "Say why the design pass is being skipped.";
pub const SKIP_DESIGN_FAILED: &str = "Could not skip the design pass.";
pub const REENABLE_DESIGN_FAILED: &str = "Could not re-enable the design pass.";

/// `projectTask.skipDesign`: a skip needs a reason, so a blank one is refused
/// here with the same wording the server uses.
pub fn skip_design_payload(task_id: &str, reason: &str) -> Result<Value, &'static str> {
    let reason = reason.trim();
    if reason.is_empty() {
        return Err(SKIP_DESIGN_REASON_REQUIRED);
    }
    Ok(json!({ "taskId": task_id, "reason": reason }))
}

/// `projectTask.reenableDesign`.
pub fn reenable_design_payload(task_id: &str) -> Value {
    json!({ "taskId": task_id })
}

/// Whether a human can skip this ticket's design gate: only while it blocks.
pub fn can_skip_design(task: &ProjectTask) -> bool {
    task.design_block.is_some()
}

/// A skipped gate, as a headline and who skipped it with why. It is a skip,
/// never worded as an approval.
pub fn design_skipped_label(task: &ProjectTask) -> Option<(String, String)> {
    let skip = task.design_skip.as_ref()?;
    let day = skip.skipped_at.get(..10).unwrap_or(&skip.skipped_at);
    let by = if skip.skipped_by.is_empty() {
        String::new()
    } else {
        format!(" by {}", skip.skipped_by)
    };
    Some((
        "Design skipped".to_owned(),
        format!("Skipped{by} on {day}: {}", skip.reason),
    ))
}

/// `sourceLabel`: the tracker and ticket key, whatever drives delivery.
pub fn tracker_label(task: &ProjectTask) -> String {
    let provider = match task.external_source.as_deref() {
        Some("linear") => "Linear",
        Some("github") => "GitHub",
        Some(other) => other,
        None => "External",
    };
    let ticket = task
        .external_identifier
        .clone()
        .or_else(|| task.external_number.map(|n| format!("#{n}")));
    match ticket {
        Some(ticket) => format!("{provider} · {ticket}"),
        None => provider.to_owned(),
    }
}

/// A ticket as the composer's reference list shows it: its tracker key and
/// title, or the title alone for a platform ticket.
pub fn ticket_reference_label(task: &ProjectTask) -> String {
    let key = task
        .external_identifier
        .clone()
        .or_else(|| task.external_number.map(|n| format!("#{n}")));
    match key {
        Some(key) => format!("{key} · {}", task.title),
        None => task.title.clone(),
    }
}

/// The context block the project manager receives for the tickets selected
/// on the board, ahead of the user's message. Empty for no tickets.
pub fn ticket_reference_context(tasks: &[&ProjectTask]) -> Option<String> {
    if tasks.is_empty() {
        return None;
    }
    let lines: Vec<String> = tasks
        .iter()
        .map(|t| {
            format!(
                "- {} (task id {}, status {})",
                ticket_reference_label(t),
                t.id,
                t.status
            )
        })
        .collect();
    Some(format!(
        "Referenced board tickets ({}):\n{}",
        tasks.len(),
        lines.join("\n")
    ))
}

/// Where a release over a card lands: its top half is before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropPosition {
    Before,
    After,
}

impl DropPosition {
    pub fn of(pointer_y: f32, top: f32, height: f32) -> Self {
        if pointer_y < top + height / 2. {
            DropPosition::Before
        } else {
            DropPosition::After
        }
    }
}

/// The gesture behind a move. The server only retries a worker start for a
/// `drag`, so a same-column priority change must not claim to be one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveTrigger {
    Drag,
    Reorder,
    Keyboard,
}

impl MoveTrigger {
    pub fn key(self) -> &'static str {
        match self {
            MoveTrigger::Drag => "drag",
            MoveTrigger::Reorder => "reorder",
            MoveTrigger::Keyboard => "keyboard",
        }
    }
}

/// A card going to a column, before or after a neighbour, or to the end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskMove {
    pub task_id: String,
    pub status: String,
    pub before: Option<String>,
    pub after: Option<String>,
    pub trigger: MoveTrigger,
}

/// `reorderProjectTaskIds`: put `moving` before `before`, else after
/// `after`, else last.
pub fn reorder_ids(
    ids: &[String],
    moving: &str,
    before: Option<&str>,
    after: Option<&str>,
) -> Vec<String> {
    let mut rest: Vec<String> = ids.iter().filter(|id| *id != moving).cloned().collect();
    let find = |target: &str| rest.iter().position(|id| id == target);
    let index = match (before, after) {
        (Some(before), _) => find(before),
        (None, Some(after)) => find(after).map(|at| at + 1),
        _ => None,
    }
    .unwrap_or(rest.len());
    rest.insert(index, moving.to_owned());
    rest
}

/// A release over another card. Dropping a card on itself does nothing.
pub fn card_drop(
    tasks: &[ProjectTask],
    moving: &str,
    target: &ProjectTask,
    position: DropPosition,
) -> Option<TaskMove> {
    if moving == target.id {
        return None;
    }
    let same_column = tasks
        .iter()
        .find(|task| task.id == moving)
        .is_some_and(|task| task.status == target.status);
    let target_id = Some(target.id.clone());
    Some(TaskMove {
        task_id: moving.to_owned(),
        status: target.status.clone(),
        before: (position == DropPosition::Before)
            .then(|| target_id.clone())
            .flatten(),
        after: (position == DropPosition::After)
            .then_some(target_id)
            .flatten(),
        trigger: if same_column {
            MoveTrigger::Keyboard
        } else {
            MoveTrigger::Drag
        },
    })
}

/// A release on a column but not on a card: the end of that column.
pub fn column_drop(moving: &str, status: &str) -> TaskMove {
    TaskMove {
        task_id: moving.to_owned(),
        status: status.to_owned(),
        before: None,
        after: None,
        trigger: MoveTrigger::Drag,
    }
}

/// Raise (`-1`) or lower (`1`) priority past the visible neighbour.
pub fn step(column: &[&ProjectTask], task_id: &str, direction: isize) -> Option<TaskMove> {
    let index = column.iter().position(|task| task.id == task_id)?;
    let neighbour = column.get(index.checked_add_signed(direction)?)?;
    let status = column[index].status.clone();
    let neighbour = Some(neighbour.id.clone());
    Some(TaskMove {
        task_id: task_id.to_owned(),
        status,
        before: if direction < 0 {
            neighbour.clone()
        } else {
            None
        },
        after: if direction > 0 { neighbour } else { None },
        trigger: MoveTrigger::Reorder,
    })
}

/// The column one step left (`-1`) or right (`1`) of `status`.
pub fn neighbour_column(status: &str, direction: isize) -> Option<&'static BoardColumn> {
    let index = BOARD_COLUMNS.iter().position(|c| c.status == status)?;
    BOARD_COLUMNS.get(index.checked_add_signed(direction)?)
}

/// The card's ← / → buttons: the end of the neighbouring column.
pub fn move_status(task: &ProjectTask, direction: isize) -> Option<TaskMove> {
    let column = neighbour_column(&task.status, direction)?;
    Some(TaskMove {
        trigger: MoveTrigger::Keyboard,
        ..column_drop(&task.id, column.status)
    })
}

/// The ← / → button's tooltip.
pub fn move_status_title(task: &ProjectTask, direction: isize) -> String {
    match neighbour_column(&task.status, direction) {
        Some(column) => format!("Move to {}", column.label),
        None if direction < 0 => "Already in the first column".to_owned(),
        None => "Already in the last column".to_owned(),
    }
}

/// The board after `mv`, as the web shows it before the server answers,
/// and the complete destination order the command must carry: every task
/// in that status across every project, as the server checks.
pub fn apply_move(tasks: &[ProjectTask], mv: &TaskMove) -> Option<(Vec<ProjectTask>, Vec<String>)> {
    tasks.iter().find(|task| task.id == mv.task_id)?;
    let mut destination: Vec<&ProjectTask> = tasks
        .iter()
        .filter(|task| task.status == mv.status && task.id != mv.task_id)
        .collect();
    destination.sort_by(by_board_order);
    let ids: Vec<String> = destination.iter().map(|task| task.id.clone()).collect();
    let ordered = reorder_ids(&ids, &mv.task_id, mv.before.as_deref(), mv.after.as_deref());
    let next = tasks
        .iter()
        .map(|task| {
            let mut task = task.clone();
            if let Some(index) = ordered.iter().position(|id| *id == task.id) {
                task.status = mv.status.clone();
                task.sort_order = index as f64;
            }
            task
        })
        .collect();
    Some((next, ordered))
}

/// The server's `tasks` with each not-yet-confirmed move replayed on top in
/// order, so a read that lands while a move is in flight (or just settled)
/// does not snap the card back. A move whose task is gone is skipped.
pub fn overlay_moves(tasks: &[ProjectTask], moves: &[TaskMove]) -> Vec<ProjectTask> {
    moves.iter().fold(tasks.to_vec(), |current, mv| {
        apply_move(&current, mv).map_or(current, |(next, _)| next)
    })
}

pub fn reorder_payload(mv: &TaskMove, ordered: &[String]) -> Value {
    json!({
        "taskId": mv.task_id,
        "status": mv.status,
        "taskIds": ordered,
        "trigger": mv.trigger.key(),
    })
}

/// `projectTask.assign`; `None` unassigns.
pub fn assign_payload(task_id: &str, assignee: Option<&TaskAssignee>) -> Value {
    json!({
        "taskId": task_id,
        "assigneeId": assignee.and_then(|a| a.id.clone()),
        "assigneeName": assignee.map(|a| a.name.clone()),
        "assigneeEmail": assignee.and_then(|a| a.email.clone()),
    })
}

pub fn ignore_payload(task_id: &str, ignored: bool) -> Value {
    json!({ "taskId": task_id, "ignored": ignored })
}

/// The fallback for a refused move the server gives no reason for.
pub const MOVE_REFUSED: &str = "The board changed before the move was saved.";

/// The board's banner after a move that did not save: the refusal, or a
/// request that never got an answer (`failed`).
pub fn move_error(refusal: &str, failed: bool) -> String {
    if failed {
        "Could not save the move. The board was restored.".to_owned()
    } else {
        format!("Could not move the card. {refusal}")
    }
}

/// What the board says the moment a move is dropped that asks the server to
/// start work, until its answer replaces it: the server's rule (`reorderProjectTask`)
/// is a move into In Progress, or a drag dropped on In Progress again to retry.
pub fn move_starting(from: &str, mv: &TaskMove, design: bool) -> Option<String> {
    let starts =
        mv.status == "in_progress" && (from != "in_progress" || mv.trigger == MoveTrigger::Drag);
    starts.then(|| {
        if design {
            "Starting the design stage…".to_owned()
        } else {
            "Starting a worker for this card…".to_owned()
        }
    })
}

/// What the web's banner says after a move that may have started work.
pub fn move_outcome(result: Option<&Value>, design: bool) -> Option<String> {
    let result = result?;
    let text = |key: &str| {
        result
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let flag = |key: &str| result.get(key).and_then(Value::as_bool) == Some(true);
    if let Some(error) = text("startError") {
        return Some(error);
    }
    if flag("requiresApproval") {
        return Some(text("startMessage").unwrap_or_else(|| {
            "Approval requested. The worker starts once the approval card is approved.".to_owned()
        }));
    }
    if let Some(message) = text("startMessage") {
        return Some(message);
    }
    flag("started").then(|| {
        if design {
            "Design started. Open Design to review the output.".to_owned()
        } else {
            "Ticket claimed and an agent was started for this card.".to_owned()
        }
    })
}

/// The board's New task form: its wording and the `projectTask.create`
/// payload it posts, so the board creates a card with the same fields the
/// PM's tool does.
pub const NEW_TASK_TITLE: &str = "New task";
pub const NEW_TASK_TITLE_PLACEHOLDER: &str = "Add note normalisation helper";
pub const NEW_TASK_DESCRIPTION_LABEL: &str = "Description";
pub const NEW_TASK_DESCRIPTION_PLACEHOLDER: &str =
    "What should be done, and why. Rough notes are fine.";
pub const NEW_TASK_HINT: &str =
    "Creates a card only. It does not start a worker; Return in the title or \u{2318}Return anywhere creates it, Escape cancels.";
pub const NEW_TASK_TITLE_REQUIRED: &str = "Give the task a title.";
pub const NEW_TASK_FAILED: &str = "Could not create the task.";

/// `projectTask.create` for a card in `status`, or the form's refusal.
pub fn new_task_payload(
    project_id: &str,
    title: &str,
    objective: &str,
    status: &str,
) -> Result<Value, &'static str> {
    if title.trim().is_empty() {
        return Err(NEW_TASK_TITLE_REQUIRED);
    }
    Ok(json!({
        "projectId": project_id,
        "title": title.trim(),
        "objective": objective,
        "status": status,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::design::{TaskDesignBlock, TaskWorkstream};

    fn task(id: &str, status: &str, order: f64) -> ProjectTask {
        ProjectTask {
            id: id.into(),
            project_id: "p".into(),
            kind: "feature".into(),
            title: format!("Task {id}"),
            status: status.into(),
            sort_order: order,
            created_at: format!("2026-01-0{order}"),
            ..Default::default()
        }
    }

    fn owner(name: &str, email: Option<&str>, id: Option<&str>) -> TaskAssignee {
        TaskAssignee {
            id: id.map(str::to_owned),
            name: name.into(),
            email: email.map(str::to_owned),
        }
    }

    fn ids(list: &[&ProjectTask]) -> Vec<String> {
        list.iter().map(|t| t.id.clone()).collect()
    }

    #[test]
    fn selected_tickets_become_a_reference_block() {
        let mut a = task("a", "backlog", 1.);
        a.external_number = Some(124);
        let b = task("b", "planned", 2.);
        assert_eq!(ticket_reference_context(&[]), None);
        assert_eq!(ticket_reference_label(&a), "#124 · Task a");
        assert_eq!(ticket_reference_label(&b), "Task b");
        assert_eq!(
            ticket_reference_context(&[&a, &b]).unwrap(),
            "Referenced board tickets (2):\n- #124 · Task a (task id a, status backlog)\n- Task b (task id b, status planned)"
        );
    }

    #[test]
    fn initials_and_tooltip_follow_the_web() {
        assert_eq!(assignee_initials("Ada Lovelace"), "AL");
        assert_eq!(assignee_initials("  ada  "), "AD");
        assert_eq!(assignee_initials("Grace Brewster Hopper"), "GH");
        assert_eq!(assignee_initials(" "), "?");
        assert_eq!(
            assignee_title(&owner("Ada", Some("ada@x.io"), None)),
            "Assigned to Ada <ada@x.io>"
        );
        assert_eq!(assignee_title(&owner("Ada", None, None)), "Assigned to Ada");
    }

    #[test]
    fn viewer_matches_by_id_then_email_then_name() {
        let mut t = task("a", "backlog", 1.);
        let me = BoardViewer::new(" Ada ", "ADA@x.io", "").unwrap();
        assert!(!assigned_to(&t, Some(&me)));
        t.assignee = Some(owner("Someone else", Some("ada@x.io"), None));
        assert!(assigned_to(&t, Some(&me)));
        t.assignee = Some(owner("ada", None, None));
        assert!(assigned_to(&t, Some(&me)));
        let with_id = BoardViewer::new("Ada", "", "u1").unwrap();
        t.assignee = Some(owner("Ada", None, Some("u2")));
        assert!(!assigned_to(&t, Some(&with_id)));
        assert!(!assigned_to(&t, None));
        assert_eq!(BoardViewer::new("  ", "a@b", "x"), None);
    }

    #[test]
    fn filters_compose_text_design_ignored_and_scope() {
        let mut blocked = task("blocked", "backlog", 1.);
        blocked.design_block = Some(TaskDesignBlock {
            design_task_id: "d".into(),
            design_task_title: "Checkout look".into(),
            stage: Some("directions".into()),
            awaiting_gate: Some("g2".into()),
        });
        let mut ignored = task("ignored", "planned", 1.);
        ignored.external_source = Some("linear".into());
        ignored.ignored = true;
        let mut mine = task("mine", "planned", 2.);
        mine.assignee = Some(owner("Ada", None, None));
        let mut running = task("running", "backlog", 3.);
        running.progress.running = 1;
        running.workstreams = vec![TaskWorkstream {
            id: "w".into(),
            title: "Wire payments".into(),
            status: "running".into(),
            ..Default::default()
        }];
        let mut elsewhere = task("elsewhere", "backlog", 1.);
        elsewhere.project_id = "q".into();
        let ready = task("ready", "backlog", 4.);
        let done = task("done", "done", 1.);
        let tasks = vec![blocked, ignored, mine, running, elsewhere, ready, done];

        let mut filters = BoardFilters::default();
        let view = board_view(&tasks, "p", "Shop", &filters, 0);
        assert_eq!(view.shown, 4);
        assert_eq!((view.blocked, view.hidden_blocked), (1, 1));
        assert_eq!((view.ignored, view.hidden_ignored), (1, 1));
        assert_eq!(
            view.summary(),
            "4 tasks across 1 project · 1 blocked by design hidden · 1 ignored hidden"
        );
        assert_eq!(ids(&view.columns[0].tasks), ["running", "ready"]);
        assert_eq!(view.scope_counts, [4, 0, 1]);

        filters.query = "PAYMENTS".into();
        assert_eq!(
            ids(&filter_tasks(&tasks, "p", "Shop", &filters, 0)),
            ["running"]
        );
        filters.query = "shop".into();
        assert_eq!(filter_tasks(&tasks, "p", "Shop", &filters, 0).len(), 4);
        filters.query.clear();

        filters.show_design_blocked = true;
        filters.show_ignored = true;
        let view = board_view(&tasks, "p", "Shop", &filters, 0);
        assert_eq!(view.shown, 6);
        assert_eq!(
            view.summary(),
            "6 tasks across 1 project · 1 blocked by design shown · 1 ignored shown"
        );

        filters.scope = BoardScope::Ready;
        let view = board_view(&tasks, "p", "Shop", &filters, 0);
        assert_eq!(
            ids(&filter_tasks(&tasks, "p", "Shop", &filters, 0)),
            ["ignored", "ready"]
        );
        assert_eq!(view.hidden_by_scope, 4);
        assert_eq!(view.columns[0].hidden_by_scope, 2);
        assert_eq!(
            view.scope_note(filters.scope),
            "4 hidden by Ready to pick up"
        );
        assert_eq!(
            column_empty(&filters, &BOARD_COLUMNS[1]),
            "Nothing ready to pick up here"
        );
        assert_eq!(
            column_empty(&filters, &BOARD_COLUMNS[4]),
            "Shipped or merged"
        );

        filters.scope = BoardScope::Mine;
        assert!(filter_tasks(&tasks, "p", "Shop", &filters, 0).is_empty());
        assert_eq!(
            column_empty(&filters, &BOARD_COLUMNS[0]),
            "Set who you are to fill this view"
        );
        filters.viewer = BoardViewer::new("ada", "", "");
        let view = board_view(&tasks, "p", "Shop", &filters, 0);
        assert_eq!(ids(&view.columns[1].tasks), ["mine"]);
        assert_eq!(
            column_empty(&filters, &BOARD_COLUMNS[0]),
            "Nothing assigned to ada here"
        );
        filters.query = "nothing matches".into();
        let view = board_view(&tasks, "p", "Shop", &filters, 0);
        assert_eq!(view.shown, 0);
        assert_eq!(
            view.empty_message(&filters),
            "No tickets are assigned to ada in this view."
        );
    }

    #[test]
    fn last_touched_is_the_newest_of_creation_edits_and_workstream_activity() {
        let mut t = task("a", "backlog", 1.);
        t.created_at = "2026-03-01T00:00:00.000Z".into();
        t.updated_at = "2026-03-02T00:00:00.000Z".into();
        assert_eq!(last_touched(&t), parse_iso_seconds("2026-03-02T00:00:00Z"));
        t.workstreams = vec![TaskWorkstream {
            updated_at: "2026-03-05T12:00:00.000Z".into(),
            ..Default::default()
        }];
        assert_eq!(last_touched(&t), parse_iso_seconds("2026-03-05T12:00:00Z"));
        assert_eq!(last_touched(&task("b", "backlog", 1.)), None);
    }

    #[test]
    fn recently_touched_hides_untouched_tickets_across_every_column() {
        let now = parse_iso_seconds("2026-03-10T12:00:00Z").unwrap();
        let at = |seconds_ago: i64| crate::bug_report::iso_from_millis((now - seconds_ago) * 1000);
        let window = TouchedWindow::Day;
        let mut edge = task("edge", "backlog", 1.);
        edge.created_at = at(30 * 86_400);
        edge.updated_at = at(window.seconds());
        let mut stale = task("stale", "backlog", 2.);
        stale.created_at = at(30 * 86_400);
        stale.updated_at = at(window.seconds() + 1);
        let mut worked = task("worked", "in_review", 1.);
        worked.created_at = at(30 * 86_400);
        worked.updated_at = at(30 * 86_400);
        worked.workstreams = vec![TaskWorkstream {
            updated_at: at(60),
            ..Default::default()
        }];
        let mut fresh = task("fresh", "done", 1.);
        fresh.created_at = at(3600);
        let mut old_done = task("old", "done", 2.);
        old_done.created_at = at(10 * 86_400);
        let tasks = vec![edge, stale, worked, fresh, old_done];

        let mut filters = BoardFilters::default();
        assert_eq!(board_view(&tasks, "p", "Shop", &filters, now).shown, 5);

        filters.recently_touched = true;
        filters.touched_window = window;
        let view = board_view(&tasks, "p", "Shop", &filters, now);
        assert_eq!(view.shown, 3);
        assert_eq!(view.hidden_by_touched, 2);
        assert_eq!(ids(&view.columns[0].tasks), ["edge"]);
        assert_eq!(ids(&view.columns[3].tasks), ["worked"]);
        assert_eq!(ids(&view.columns[4].tasks), ["fresh"]);
        assert_eq!(view.scope_counts[0], 3);
        assert_eq!(
            ids(&filter_tasks(&tasks, "p", "Shop", &filters, now)),
            ["edge", "worked", "fresh"]
        );
        assert_eq!(view.touched_note(), "2 not touched in the last 24 hours hidden");
        assert!(view.summary().ends_with(" · touched in the last 24 hours"));

        filters.touched_window = TouchedWindow::Month;
        let view = board_view(&tasks, "p", "Shop", &filters, now);
        assert_eq!((view.shown, view.hidden_by_touched), (5, 0));

        filters.touched_window = TouchedWindow::Day;
        let later = now + 7 * 86_400;
        let view = board_view(&tasks, "p", "Shop", &filters, later);
        assert_eq!(view.shown, 0);
        assert_eq!(
            view.empty_message(&filters),
            "No tickets were created or worked on in the last 24 hours. 5 tickets are hidden because they were not touched in the last 24 hours."
        );
        assert_eq!(
            column_empty(&filters, &BOARD_COLUMNS[0]),
            "Nothing touched in the last 24 hours"
        );

        filters.recently_touched = false;
        assert_eq!(board_view(&tasks, "p", "Shop", &filters, later).shown, 5);
    }

    #[test]
    fn the_touched_window_is_saved_and_a_bad_one_falls_back() {
        let saved = BoardFilters {
            recently_touched: true,
            touched_window: TouchedWindow::ThreeDays,
            ..Default::default()
        };
        let text = serde_json::to_value(&saved).unwrap();
        assert_eq!(text["touchedWindow"], "3d");
        assert_eq!(text["recentlyTouched"], true);
        assert_eq!(serde_json::from_value::<BoardFilters>(text).unwrap(), saved);
        let bad: BoardFilters =
            serde_json::from_value(json!({ "touchedWindow": "forever" })).unwrap();
        assert_eq!(bad.touched_window, TouchedWindow::Week);
        assert_eq!(bad.touched(), None);
    }

    #[test]
    fn filters_survive_bad_saved_values() {
        let filters: BoardFilters = serde_json::from_value(json!({
            "query": "x", "scope": "everything", "showIgnored": true,
            "viewer": { "name": "  ", "email": "a@b" }
        }))
        .unwrap();
        assert_eq!(filters.scope, BoardScope::All);
        assert!(filters.show_ignored && filters.viewer.is_none());
        let saved = BoardFilters {
            scope: BoardScope::Mine,
            viewer: BoardViewer::new("Ada", "", "u1"),
            ..Default::default()
        };
        let text = serde_json::to_value(&saved).unwrap();
        assert_eq!(text["scope"], "mine");
        assert_eq!(serde_json::from_value::<BoardFilters>(text).unwrap(), saved);
    }

    #[test]
    fn card_labels() {
        let mut t = task("a", "backlog", 1.);
        t.design_block = Some(TaskDesignBlock {
            design_task_title: "Design: Checkout".into(),
            awaiting_gate: Some("g2".into()),
            stage: Some("directions".into()),
            ..Default::default()
        });
        assert_eq!(
            blocked_label(&t).unwrap(),
            (
                "Blocked by Design: Checkout".to_owned(),
                "Directions · G2 pending".to_owned()
            )
        );
        t.design_block.as_mut().unwrap().stage = None;
        t.design_block.as_mut().unwrap().awaiting_gate = None;
        assert_eq!(blocked_label(&t).unwrap().1, "Not started");
        t.external_source = Some("linear".into());
        t.external_identifier = Some("ENG-1".into());
        assert_eq!(tracker_label(&t), "Linear · ENG-1");
        assert_eq!(move_status_title(&t, -1), "Already in the first column");
        assert_eq!(move_status_title(&t, 1), "Move to Planned");
    }

    #[test]
    fn reorder_ids_matches_the_contract() {
        let column: Vec<String> = ["a", "b", "c"].iter().map(|s| s.to_string()).collect();
        assert_eq!(reorder_ids(&column, "c", Some("a"), None), ["c", "a", "b"]);
        assert_eq!(reorder_ids(&column, "a", None, Some("c")), ["b", "c", "a"]);
        assert_eq!(reorder_ids(&column, "a", None, None), ["b", "c", "a"]);
        assert_eq!(
            reorder_ids(&column, "x", Some("gone"), None),
            ["a", "b", "c", "x"]
        );
    }

    #[test]
    fn drops_pick_position_and_trigger_like_the_web() {
        assert_eq!(DropPosition::of(10., 0., 40.), DropPosition::Before);
        assert_eq!(DropPosition::of(20., 0., 40.), DropPosition::After);
        let tasks = vec![
            task("a", "backlog", 0.),
            task("b", "backlog", 1.),
            task("c", "planned", 0.),
        ];
        assert_eq!(card_drop(&tasks, "a", &tasks[0], DropPosition::After), None);
        let same = card_drop(&tasks, "a", &tasks[1], DropPosition::After).unwrap();
        assert_eq!(same.trigger, MoveTrigger::Keyboard);
        assert_eq!((same.before, same.after.as_deref()), (None, Some("b")));
        let across = card_drop(&tasks, "a", &tasks[2], DropPosition::Before).unwrap();
        assert_eq!(across.trigger, MoveTrigger::Drag);
        assert_eq!(
            (across.status.as_str(), across.before.as_deref()),
            ("planned", Some("c"))
        );
        let to_column = column_drop("a", "in_review");
        assert_eq!(to_column.trigger, MoveTrigger::Drag);
        assert!(to_column.before.is_none() && to_column.after.is_none());
    }

    #[test]
    fn buttons_step_within_and_across_columns() {
        let tasks = [task("a", "backlog", 0.), task("b", "backlog", 1.)];
        let column: Vec<&ProjectTask> = tasks.iter().collect();
        assert_eq!(step(&column, "a", -1), None);
        assert_eq!(step(&column, "b", 1), None);
        let up = step(&column, "b", -1).unwrap();
        assert_eq!(
            (up.before.as_deref(), up.trigger),
            (Some("a"), MoveTrigger::Reorder)
        );
        let down = step(&column, "a", 1).unwrap();
        assert_eq!(down.after.as_deref(), Some("b"));
        assert_eq!(move_status(&tasks[0], -1), None);
        let right = move_status(&tasks[0], 1).unwrap();
        assert_eq!(
            (right.status.as_str(), right.trigger),
            ("planned", MoveTrigger::Keyboard)
        );
    }

    #[test]
    fn a_new_task_needs_a_title_and_keeps_its_description() {
        assert_eq!(
            new_task_payload("p", "  ", "notes", "backlog"),
            Err(NEW_TASK_TITLE_REQUIRED)
        );
        assert_eq!(
            new_task_payload("p", " Fix it ", "line 1\nline 2", "planned"),
            Ok(json!({
                "projectId": "p",
                "title": "Fix it",
                "objective": "line 1\nline 2",
                "status": "planned",
            }))
        );
    }

    #[test]
    fn a_pending_move_is_replayed_over_a_fresh_read() {
        let server = vec![
            task("a", "backlog", 0.),
            task("b", "planned", 0.),
            task("c", "backlog", 1.),
        ];
        let mv = column_drop("a", "planned");
        let shown = overlay_moves(&server, &[mv.clone(), column_drop("missing", "done")]);
        assert_eq!(
            shown.iter().find(|t| t.id == "a").unwrap().status,
            "planned"
        );
        assert_eq!(
            shown.iter().find(|t| t.id == "c").unwrap().status,
            "backlog"
        );
        assert_eq!(overlay_moves(&server, &[]), server);
    }

    #[test]
    fn a_move_orders_the_whole_destination_status() {
        let mut other = task("x", "planned", 1.5);
        other.project_id = "q".into();
        let tasks = vec![
            task("a", "backlog", 0.),
            task("b", "planned", 0.),
            task("c", "planned", 1.),
            other,
        ];
        let mv = card_drop(&tasks, "a", &tasks[2], DropPosition::Before).unwrap();
        let (next, ordered) = apply_move(&tasks, &mv).unwrap();
        assert_eq!(ordered, ["b", "a", "c", "x"]);
        let a = next.iter().find(|t| t.id == "a").unwrap();
        assert_eq!((a.status.as_str(), a.sort_order), ("planned", 1.));
        assert_eq!(next.iter().find(|t| t.id == "x").unwrap().sort_order, 3.);
        assert_eq!(
            reorder_payload(&mv, &ordered),
            json!({ "taskId": "a", "status": "planned", "taskIds": ["b", "a", "c", "x"], "trigger": "drag" })
        );
        assert!(apply_move(&tasks, &column_drop("missing", "done")).is_none());
    }

    #[test]
    fn payloads_and_outcomes() {
        assert_eq!(
            assign_payload("t", Some(&owner("Ada", Some("a@x"), None))),
            json!({ "taskId": "t", "assigneeId": null, "assigneeName": "Ada", "assigneeEmail": "a@x" })
        );
        assert_eq!(
            assign_payload("t", None),
            json!({ "taskId": "t", "assigneeId": null, "assigneeName": null, "assigneeEmail": null })
        );
        assert_eq!(
            ignore_payload("t", false),
            json!({ "taskId": "t", "ignored": false })
        );
        assert_eq!(move_outcome(Some(&json!({})), false), None);
        assert_eq!(
            move_outcome(Some(&json!({ "started": true })), false).unwrap(),
            "Ticket claimed and an agent was started for this card."
        );
        assert_eq!(
            move_outcome(
                Some(&json!({ "startError": "No runtime", "started": true })),
                false
            )
            .unwrap(),
            "No runtime"
        );
        assert!(
            move_outcome(Some(&json!({ "requiresApproval": true })), false)
                .unwrap()
                .starts_with("Approval requested")
        );
    }

    #[test]
    fn a_drop_that_starts_work_says_so_at_once() {
        let mv = |status: &str, trigger| TaskMove {
            task_id: "t".into(),
            status: status.into(),
            before: None,
            after: None,
            trigger,
        };
        assert_eq!(
            move_starting("planned", &mv("in_progress", MoveTrigger::Keyboard), false).unwrap(),
            "Starting a worker for this card…"
        );
        assert_eq!(
            move_starting("planned", &mv("in_progress", MoveTrigger::Drag), true).unwrap(),
            "Starting the design stage…"
        );
        // A drag dropped on In Progress again is the server's start retry.
        assert!(
            move_starting("in_progress", &mv("in_progress", MoveTrigger::Drag), false).is_some()
        );
        // Reordering within In Progress, or moving anywhere else, starts nothing.
        assert!(move_starting(
            "in_progress",
            &mv("in_progress", MoveTrigger::Reorder),
            false
        )
        .is_none());
        assert!(move_starting("backlog", &mv("planned", MoveTrigger::Drag), false).is_none());
    }

    #[test]
    fn move_errors_name_the_refusal_or_the_failed_request() {
        assert_eq!(
            move_error(MOVE_REFUSED, false),
            "Could not move the card. The board changed before the move was saved."
        );
        assert_eq!(
            move_error("unreachable", true),
            "Could not save the move. The board was restored."
        );
    }

    #[test]
    fn skipping_design_needs_a_reason_and_is_worded_as_a_skip() {
        assert_eq!(
            skip_design_payload("t1", "  "),
            Err(SKIP_DESIGN_REASON_REQUIRED)
        );
        assert_eq!(
            skip_design_payload("t1", " Copy only ").unwrap(),
            json!({ "taskId": "t1", "reason": "Copy only" })
        );
        assert_eq!(reenable_design_payload("t1"), json!({ "taskId": "t1" }));

        let mut t = task("t1", "planned", 0.0);
        assert!(!can_skip_design(&t));
        assert!(design_skipped_label(&t).is_none());
        t.design_block = Some(TaskDesignBlock::default());
        assert!(can_skip_design(&t));
        t.design_block = None;
        t.design_skip = Some(crate::design::TaskDesignSkip {
            reason: "Copy only".into(),
            skipped_by: "Ada".into(),
            skipped_at: "2026-11-18T10:00:00.000Z".into(),
        });
        assert!(!can_skip_design(&t));
        let (title, detail) = design_skipped_label(&t).unwrap();
        assert_eq!(title, "Design skipped");
        assert_eq!(detail, "Skipped by Ada on 2026-11-18: Copy only");
    }
}
