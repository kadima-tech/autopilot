//! Create a project, edit an existing one's name, description and stage, or
//! manage its repositories (add, remove, assign from another project).

use super::vault::{candidate_list, store_files, ticked_paths};
use super::WriteStatus;
use autopilot_kit::screen;
use autopilot_shared::api::{run_command, ApiClient, Project, RepositoryOwnersView};
use autopilot_shared::client_identity;
use autopilot_shared::machine;
use autopilot_shared::projects::checkout::{
    inspect, local_path_here, open_forge_git_access, push_branches, push_failed_message, summary,
    unpushed_note, Checkout, CheckoutError,
};
use autopilot_shared::projects::form::{
    add_repository_payload, assign_note, assign_repository_payload, assignable, assignable_label,
    removable, remove_repository_payload, LocalCheckout, ProjectForm, RepoDraft,
};
use autopilot_shared::projects::vault::stored_note;
use autopilot_shared::projects::vault_scan::{scan, Scan};
use autopilot_shared::vault_store;
use autopilot_shared::projects::{repository_meta, repository_sub, Stage};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{
    hint_text, section_title, Banner, Button, Count, Dialog, EmptyNote, Field, InputEvent,
    PathField, Select, TextInput,
};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, Context, Entity, EventEmitter, Focusable,
    Subscription, Window,
};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// What the dialog edits. Details and repositories are separate dialogs, so
/// saving one never stands in for the other.
#[derive(Clone)]
pub enum DialogMode {
    /// A new project and, optionally, its first repository.
    Create,
    /// An existing project's name, description and stage.
    Details(String),
    /// An existing project's repositories.
    Repositories(String),
}

impl DialogMode {
    fn project(&self) -> Option<&str> {
        match self {
            DialogMode::Create => None,
            DialogMode::Details(id) | DialogMode::Repositories(id) => Some(id),
        }
    }
}

pub enum DialogEvent {
    Close,
    /// A repository or the project changed; the host re-reads the snapshot.
    Changed,
    Created(String),
}

/// What the repository field holds.
enum Source {
    /// A remote URL, or nothing yet.
    Remote,
    /// A folder git is still being asked about.
    Reading,
    /// A folder that is not a usable checkout, and why.
    Failed(String),
    Checkout(Box<Found>),
}

/// A folder read as a checkout, with the files offered for the vault.
struct Found {
    checkout: Checkout,
    scan: Scan,
    /// One per scan candidate: stored in the vault when the repository is added.
    ticked: Vec<bool>,
    machine_id: Option<String>,
}

const REMOTE_HINT: &str = "The repository is fetched from its remote by the computer that runs the work. A folder is read on this computer: its remote is what gets added, and the folder only speeds up this computer's first download.";

const NO_REMOTE: &str = "This folder has no remote, so it was not added: the computers that run the work fetch a repository from its remote. Create a private repository for it here, or add a remote yourself and choose the folder again.";

/// A repository's fields, and what was read from the folder in them.
struct RepoInputs {
    name: Entity<TextInput>,
    branch: Entity<TextInput>,
    remote: Entity<PathField>,
    source: Source,
    /// The folder last read, and how many reads were started: a slow answer
    /// for an earlier value is dropped.
    read_path: Option<PathBuf>,
    reads: usize,
    /// The name and branch this dialog filled in, which it may replace; what
    /// the user typed is left alone.
    filled: (String, String),
    new_name: Entity<TextInput>,
    owner: usize,
}

impl RepoInputs {
    fn new(cx: &mut Context<ProjectDialog>) -> Self {
        let name = cx.new(|cx| TextInput::new("Optional — derived from the remote", cx));
        let branch = cx.new(|cx| {
            let mut input = TextInput::new("main", cx);
            input.set_text("main", cx);
            input
        });
        let remote = cx.new(|cx| {
            PathField::new("git@github.com:acme/checkout.git, or drop a folder here", cx)
        });
        let new_name = cx.new(|cx| TextInput::new("repository-name", cx));
        Self {
            name,
            branch,
            remote,
            source: Source::Remote,
            read_path: None,
            reads: 0,
            filled: (String::new(), "main".to_owned()),
            new_name,
            owner: 0,
        }
    }

    fn remote_text(&self, cx: &App) -> String {
        self.remote.read(cx).input().read(cx).text().to_owned()
    }

    /// The repository to send: the remote as typed, or for a folder the
    /// remote git reported and where the folder is.
    fn draft(&self, cx: &App) -> Result<RepoDraft, String> {
        let mut draft = RepoDraft {
            name: self.name.read(cx).text().to_owned(),
            remote_url: self.remote_text(cx),
            default_branch: self.branch.read(cx).text().to_owned(),
            local_checkout: None,
        };
        match &self.source {
            Source::Remote => {}
            Source::Reading => {
                return Err("Still reading the folder. Try again in a moment.".to_owned())
            }
            Source::Failed(error) => return Err(error.clone()),
            Source::Checkout(found) => {
                draft.remote_url = found.checkout.origin.clone().ok_or(NO_REMOTE)?;
                draft.local_checkout = found.machine_id.clone().map(|machine_id| LocalCheckout {
                    path: found.checkout.root.to_string_lossy().into_owned(),
                    machine_id,
                });
            }
        }
        Ok(draft)
    }

    /// The folder and the ticked files in it, to store once the repository exists.
    fn vault_job(&self) -> Option<(PathBuf, Vec<String>)> {
        let Source::Checkout(found) = &self.source else {
            return None;
        };
        let paths = ticked_paths(&found.scan, &found.ticked);
        (!paths.is_empty()).then(|| (found.checkout.root.clone(), paths))
    }

    fn reset(&mut self, cx: &mut App) {
        self.name.update(cx, |i, cx| i.clear(cx));
        self.remote
            .update(cx, |field, cx| field.input().update(cx, |i, cx| i.clear(cx)));
        self.branch.update(cx, |i, cx| i.set_text("main", cx));
        self.filled = (String::new(), "main".to_owned());
        self.source = Source::Remote;
        self.read_path = None;
    }

    /// Put what git reported into the name and branch, unless the user typed their own.
    fn fill(&mut self, checkout: &Checkout, cx: &mut App) {
        let (name, branch) = self.filled.clone();
        let set = |input: &Entity<TextInput>, was: &str, now: &str, cx: &mut App| {
            let current = input.read(cx).text().trim().to_owned();
            if current.is_empty() || current == was {
                input.update(cx, |input, cx| input.set_text(now.to_owned(), cx));
            }
        };
        set(&self.name, &name, &checkout.name, cx);
        set(&self.branch, &branch, &checkout.default_branch, cx);
        self.filled = (checkout.name.clone(), checkout.default_branch.clone());
        if checkout.origin.is_none() {
            self.new_name
                .update(cx, |input, cx| input.set_text(checkout.name.clone(), cx));
        }
    }
}

/// Create a private repository for a folder without a remote, then push the
/// folder's branches to it from this computer. The forge credential arrives
/// sealed to this device's key; without one, git's own sign-in on this
/// computer is used.
fn create_and_push(
    client: &ApiClient,
    forge: &str,
    owner: Option<&str>,
    name: &str,
    root: &Path,
) -> Result<String, String> {
    let store = vault_store::default_store();
    let device = client_identity::register_this_device(client, store.as_ref()).ok();
    let created = client
        .create_forge_repository(forge, owner, name, device.as_ref().map(|d| d.id.as_str()))
        .map_err(|error| format!("The repository was not created: {error}"))?;
    let access = match (
        &created.access,
        client_identity::client_secret_key(store.as_ref()),
    ) {
        (Some(envelope), Ok(Some(secret))) => open_forge_git_access(envelope, &secret).ok(),
        _ => None,
    };
    let url = &created.repository.remote_url;
    push_branches(root, url, access.as_ref())
        .map_err(|detail| push_failed_message(url, &detail))?;
    Ok(format!(
        "Created the private repository {} and pushed this folder's branches to it.",
        created.repository.full_name
    ))
}

pub struct ProjectDialog {
    client: ApiClient,
    projects: Vec<Project>,
    mode: DialogMode,
    name: Entity<TextInput>,
    description: Entity<TextInput>,
    stage: Stage,
    repo: RepoInputs,
    assign: Option<String>,
    /// Where a repository can be created, read once a folder has no remote.
    owners: Option<Result<RepositoryOwnersView, String>>,
    /// The project this dialog created, when storing its files needs a look
    /// before the dialog closes.
    created: Option<String>,
    status: WriteStatus,
    _inputs: Vec<Subscription>,
}

impl EventEmitter<DialogEvent> for ProjectDialog {}

impl ProjectDialog {
    pub fn new(
        client: ApiClient,
        projects: Vec<Project>,
        mode: DialogMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let existing = mode
            .project()
            .and_then(|id| projects.iter().find(|p| p.id == id));
        let form = existing.map(ProjectForm::editing).unwrap_or_default();
        let name = cx.new(|cx| {
            let mut input = TextInput::new("Checkout", cx);
            input.set_text(form.name.clone(), cx);
            input
        });
        let description = cx.new(|cx| {
            let mut input = TextInput::new(
                "What this project is for, and what its repositories have in common.",
                cx,
            )
            .multiline(4);
            input.set_text(form.description.clone(), cx);
            input
        });
        let submit = cx.subscribe(&name, |this, _, _: &InputEvent, cx| this.submit(cx));
        let repo = RepoInputs::new(cx);
        let remote = repo.remote.read(cx).input().clone();
        match mode {
            DialogMode::Repositories(_) => window.focus(&remote.focus_handle(cx)),
            _ => window.focus(&name.focus_handle(cx)),
        }
        let edited = cx.observe(&remote, |this, _, cx| this.remote_edited(cx));
        Self {
            client,
            projects,
            mode,
            name,
            description,
            stage: form.stage,
            repo,
            assign: None,
            owners: None,
            created: None,
            status: WriteStatus::default(),
            _inputs: vec![submit, edited],
        }
    }

    pub fn set_projects(&mut self, projects: Vec<Project>, cx: &mut Context<Self>) {
        self.projects = projects;
        cx.notify();
    }

    fn managed(&self) -> Option<&Project> {
        let id = self.mode.project()?;
        self.projects.iter().find(|p| p.id == id)
    }

    fn form(&self, first_repo: RepoDraft, cx: &App) -> ProjectForm {
        ProjectForm {
            name: self.name.read(cx).text().to_owned(),
            description: self.description.read(cx).text().to_owned(),
            stage: self.stage,
            first_repo,
        }
    }

    /// The repository field changed: a folder is read, anything else is a remote.
    fn remote_edited(&mut self, cx: &mut Context<Self>) {
        let path = local_path_here(&self.repo.remote_text(cx));
        if path == self.repo.read_path {
            return;
        }
        self.repo.read_path = path.clone();
        match path {
            Some(path) => self.read_checkout(path, cx),
            None => {
                self.repo.reads += 1;
                self.repo.source = Source::Remote;
            }
        }
        cx.notify();
    }

    fn read_checkout(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.repo.reads += 1;
        let read = self.repo.reads;
        self.repo.source = Source::Reading;
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move {
                    let checkout = inspect(&path)?;
                    let scan = scan(&checkout.root)?;
                    Ok::<_, CheckoutError>((
                        checkout,
                        scan,
                        machine::machine_id(),
                    ))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.repo.reads != read {
                    return;
                }
                match found {
                    Ok((checkout, scan, machine_id)) => {
                        this.repo.fill(&checkout, cx);
                        if checkout.origin.is_none() && this.owners.is_none() {
                            this.load_owners(cx);
                        }
                        let ticked = scan
                            .candidates
                            .iter()
                            .map(|candidate| candidate.kind.ticked_by_default())
                            .collect();
                        this.repo.source = Source::Checkout(Box::new(Found {
                            checkout,
                            scan,
                            ticked,
                            machine_id,
                        }));
                    }
                    Err(error) => this.repo.source = Source::Failed(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_owners(&mut self, cx: &mut Context<Self>) {
        screen::fetch(
            &self.client,
            cx,
            |client| Ok(client.repository_owners().map_err(|error| error.message())),
            |this, result, _| {
                this.owners = Some(result.unwrap_or_else(|error| Err(error.message())));
            },
        );
    }

    /// The first forge that can create a repository: its id, label and owners.
    fn creatable(&self) -> Option<(String, String, Vec<String>)> {
        let view = self.owners.as_ref()?.as_ref().ok()?;
        view.forges
            .iter()
            .find(|forge| !forge.owners.is_empty())
            .map(|forge| (forge.forge.clone(), forge.label.clone(), forge.owners.clone()))
    }

    fn create_remote(&mut self, cx: &mut Context<Self>) {
        let (Source::Checkout(found), Some((forge, _, owners))) =
            (&self.repo.source, self.creatable())
        else {
            return;
        };
        if !found.checkout.has_commits {
            return self.refuse("This folder has no commits yet, so there is nothing to push. Commit your work first.".to_owned(), cx);
        }
        let name = self.repo.new_name.read(cx).text().trim().to_owned();
        if name.is_empty() {
            return self.refuse("Enter a name for the new repository.".to_owned(), cx);
        }
        let owner = owners.get(self.repo.owner).cloned();
        let root = found.checkout.root.clone();
        self.status.start();
        screen::fetch(
            &self.client,
            cx,
            move |client| Ok(create_and_push(&client, &forge, owner.as_deref(), &name, &root)),
            |this, result, cx| {
                this.status.busy = false;
                match result {
                    Ok(Ok(note)) => {
                        this.status.note = Some(note);
                        // The folder has an origin now: read it again.
                        this.repo.read_path = None;
                        this.remote_edited(cx);
                    }
                    Ok(Err(error)) => this.status.error = Some(error),
                    Err(error) => this.status.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if !self.status.busy {
            cx.emit(DialogEvent::Close);
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.status.busy {
            return;
        }
        if let Some(id) = self.created.clone() {
            return cx.emit(DialogEvent::Created(id));
        }
        match self.mode.clone() {
            DialogMode::Repositories(_) if self.repo.remote_text(cx).trim().is_empty() => {
                cx.emit(DialogEvent::Close)
            }
            DialogMode::Repositories(_) => self.add_repository(cx),
            DialogMode::Details(id) => match self.form(RepoDraft::default(), cx).update_payload(&id) {
                Ok(payload) => self.send(
                    "project.update",
                    payload,
                    "Could not save the project.",
                    |_, _, _| Some("Project saved.".to_owned()),
                    cx,
                ),
                Err(error) => self.refuse(error, cx),
            },
            DialogMode::Create => {
                let payload = self
                    .repo
                    .draft(cx)
                    .and_then(|draft| self.form(draft, cx).create_payload());
                match payload {
                    Ok(payload) => self.create(payload, cx),
                    Err(error) => self.refuse(error, cx),
                }
            }
        }
    }

    fn refuse(&mut self, error: String, cx: &mut Context<Self>) {
        self.status = WriteStatus {
            error: Some(error),
            ..Default::default()
        };
        cx.notify();
    }

    fn create(&mut self, payload: Value, cx: &mut Context<Self>) {
        let job = self.repo.vault_job();
        self.status.start();
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                Ok(run_command(
                    &client,
                    "project.create",
                    payload,
                    "Could not create the project.",
                )
                .map(|result| {
                    let stored = store_ticked(&client, result.as_ref(), job);
                    (result, stored)
                }))
            },
            |this, result, cx| {
                this.status.busy = false;
                match result {
                    Ok(Ok((result, stored))) => {
                        let id = text_of(result.as_ref(), "projectId");
                        match (id, stored) {
                            // A file that was not stored must be read before the dialog goes.
                            (Some(id), Some((count, failures))) if !failures.is_empty() => {
                                this.created = Some(id);
                                this.status.error = Some(format!(
                                    "The project was created. {} Store them later from the project's Vault page.",
                                    stored_note(count, &failures)
                                ));
                            }
                            (Some(id), _) => cx.emit(DialogEvent::Created(id)),
                            (None, _) => cx.emit(DialogEvent::Close),
                        }
                    }
                    Ok(Err(error)) => this.status.error = Some(error),
                    Err(error) => this.status.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    /// One managing write: pending, then the server's refusal or `note`.
    fn send(
        &mut self,
        kind: &'static str,
        payload: Value,
        fallback: &'static str,
        note: impl FnOnce(&mut Self, Option<&Value>, &mut Context<Self>) -> Option<String> + 'static,
        cx: &mut Context<Self>,
    ) {
        self.status.start();
        screen::fetch(
            &self.client,
            cx,
            move |client| Ok(run_command(&client, kind, payload, fallback)),
            move |this, result, cx| {
                this.status.busy = false;
                match result {
                    Ok(Ok(result)) => {
                        this.status.note = note(this, result.as_ref(), cx);
                        cx.emit(DialogEvent::Changed);
                    }
                    Ok(Err(error)) => this.status.error = Some(error),
                    Err(error) => this.status.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    fn add_repository(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.mode.project().map(str::to_owned) else {
            return;
        };
        let payload = self
            .repo
            .draft(cx)
            .and_then(|draft| add_repository_payload(&id, &draft));
        let payload = match payload {
            Ok(payload) => payload,
            Err(error) => return self.refuse(error, cx),
        };
        let job = self.repo.vault_job();
        self.status.start();
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                Ok(run_command(
                    &client,
                    "project.addRepository",
                    payload,
                    "Could not add the repository.",
                )
                .map(|result| store_ticked(&client, result.as_ref(), job)))
            },
            |this, result, cx| {
                this.status.busy = false;
                match result {
                    Ok(Ok(stored)) => {
                        this.repo.reset(cx);
                        let mut note = "Repository added.".to_owned();
                        match stored {
                            Some((count, failures)) if failures.is_empty() => {
                                note = format!("{note} {}", stored_note(count, &failures));
                            }
                            Some((count, failures)) => {
                                this.status.error = Some(stored_note(count, &failures));
                            }
                            None => {}
                        }
                        this.status.note = Some(note);
                        cx.emit(DialogEvent::Changed);
                    }
                    Ok(Err(error)) => this.status.error = Some(error),
                    Err(error) => this.status.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    /// The repository's fields, with what was read from a folder under them.
    fn render_repo(&self, prefix: &'static str, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id(prefix)
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .child(div().flex_1().child(Field::new("Name", self.repo.name.clone())))
                    .child(
                        div()
                            .flex_1()
                            .child(Field::new("Default branch", self.repo.branch.clone())),
                    ),
            )
            .child(
                Field::new("Remote URL or local checkout", self.repo.remote.clone())
                    .hint(REMOTE_HINT),
            )
            .children(self.render_source(cx))
            .into_any_element()
    }

    fn render_source(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let base = theme().base;
        let found = match &self.repo.source {
            Source::Remote => return Vec::new(),
            Source::Reading => return vec![hint_text("Reading the folder…").into_any_element()],
            Source::Failed(error) => return vec![Banner::error(error.clone()).into_any_element()],
            Source::Checkout(found) => found,
        };
        let candidates = &found.scan.candidates;
        let mut out = vec![div()
            .text_size(text::small())
            .text_color(color(base.dim))
            .child(summary(&found.checkout, Some(candidates.len())))
            .into_any_element()];
        if let Some(note) = unpushed_note(&found.checkout) {
            out.push(Banner::warning(note).into_any_element());
        }
        if found.checkout.origin.is_none() {
            out.push(self.render_no_remote(cx));
        }
        if candidates.is_empty() {
            return out;
        }
        out.push(section_title("Keep in the project vault").into_any_element());
        let dialog = cx.entity().downgrade();
        out.extend(candidate_list(
            &found.scan,
            &found.ticked,
            self.status.busy,
            Rc::new(move |ix, on, _, cx| {
                let _ = dialog.update(cx, |this, cx| {
                    if let Source::Checkout(found) = &mut this.repo.source {
                        if let Some(ticked) = found.ticked.get_mut(ix) {
                            *ticked = on;
                        }
                    }
                    cx.notify();
                });
            }),
        ));
        out.push(hint_text("Ticked files are encrypted on this computer and stored in the project vault. Every run gets them in its checkout, where its agent can read them; they are kept out of commits. Nothing unticked leaves this computer.").into_any_element());
        out
    }

    /// The offer to create a repository for a folder that has no remote.
    fn render_no_remote(&self, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.status.busy;
        let explain = "This folder has no remote. The computers that run the work fetch a repository from its remote, so it needs one before it can be added.";
        let offer = match (&self.owners, self.creatable()) {
            (None, _) => hint_text("Looking up where a repository can be created…").into_any_element(),
            (Some(Err(error)), _) => hint_text(error.clone()).into_any_element(),
            (Some(Ok(view)), None) => {
                let reasons: Vec<String> = view
                    .forges
                    .iter()
                    .filter_map(|forge| forge.error.clone())
                    .collect();
                hint_text(if reasons.is_empty() {
                    "No connected forge can create a repository. Connect one under Integrations, or add a remote yourself and choose the folder again.".to_owned()
                } else {
                    reasons.join(" ")
                })
                .into_any_element()
            }
            (Some(Ok(_)), Some((_, label, owners))) => div()
                .flex()
                .items_end()
                .gap(px(8.))
                .child(
                    div().w(px(180.)).child(Field::new(
                        "Owner",
                        Select::new("new-repo-owner")
                            .options(owners.clone())
                            .selected(Some(self.repo.owner.min(owners.len() - 1)))
                            .on_select(cx.listener(|this, ix: &usize, _, cx| {
                                this.repo.owner = *ix;
                                cx.notify();
                            })),
                    )),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Field::new("Repository name", self.repo.new_name.clone())),
                )
                .child(
                    Button::new("new-repo-create", format!("Create a private repository on {label}"))
                        .disabled(busy)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.create_remote(cx))),
                )
                .into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(Banner::warning(explain))
            .child(offer)
            .into_any_element()
    }

    fn render_manage(&self, project: &Project, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let base = theme().base;
        let busy = self.status.busy;
        let repositories = &project.repositories;
        let mut out = Vec::new();
        out.push(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(section_title("Repositories"))
                .child(div().pt(px(6.)).child(Count::new(repositories.len())))
                .into_any_element(),
        );
        if repositories.is_empty() {
            out.push(
                EmptyNote::new(
                    "No repositories yet. A project needs at least one before it can run a task.",
                )
                .compact()
                .into_any_element(),
            );
        }
        for (ix, repo) in repositories.iter().enumerate() {
            let (project_id, repo_id) = (project.id.clone(), repo.id.clone());
            out.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .px(px(9.))
                    .py(px(7.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(color(base.line_soft))
                    .bg(color(base.panel_2))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(div().text_size(text::heading()).child(repo.name.clone()))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(text::small())
                                    .text_color(color(base.dim))
                                    .child(repository_sub(repo)),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(color(base.faint))
                                    .child(repository_meta(repo, false)),
                            ),
                    )
                    .child(
                        Button::new(("repo-remove", ix), "Remove")
                            .disabled(busy || !removable(repo))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.send(
                                    "project.removeRepository",
                                    remove_repository_payload(&project_id, &repo_id),
                                    "Could not remove the repository.",
                                    |_, _, _| Some("Repository removed.".to_owned()),
                                    cx,
                                )
                            })),
                    )
                    .into_any_element(),
            );
        }

        out.push(section_title("Assign an existing repository").into_any_element());
        let options = assignable(&self.projects, &project.id);
        if options.is_empty() {
            out.push(
                EmptyNote::new("Every repository already belongs to this project. Add a new checkout below instead.")
                    .compact()
                    .into_any_element(),
            );
        } else {
            let labels: Vec<String> = options
                .iter()
                .map(|(repo, owner)| assignable_label(repo, owner))
                .collect();
            let ids: Vec<(String, String, String)> = options
                .iter()
                .map(|(repo, owner)| (repo.id.clone(), repo.name.clone(), owner.name.clone()))
                .collect();
            let selected = self
                .assign
                .as_ref()
                .and_then(|id| ids.iter().position(|(repo, _, _)| repo == id));
            let pick = ids.clone();
            let chosen = selected.and_then(|ix| ids.get(ix).cloned());
            let project_id = project.id.clone();
            out.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div().flex_1().min_w_0().child(
                            Select::new("repo-assign")
                                .options(labels)
                                .selected(selected)
                                .placeholder("Choose a repository from another project…")
                                .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                                    this.assign = pick.get(*ix).map(|(id, _, _)| id.clone());
                                    cx.notify();
                                })),
                        ),
                    )
                    .child(
                        Button::new("repo-assign-go", "Assign")
                            .disabled(busy || chosen.is_none())
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                let Some((repo_id, repo_name, owner)) = chosen.clone() else {
                                    return;
                                };
                                this.send(
                                    "project.assignRepository",
                                    assign_repository_payload(&project_id, &repo_id),
                                    "Could not assign the repository.",
                                    move |this, result, _| {
                                        this.assign = None;
                                        Some(assign_note(&repo_name, &owner, result))
                                    },
                                    cx,
                                )
                            })),
                    )
                    .into_any_element(),
            );
            out.push(hint_text("The repository's workstreams move with it. Planning links that only exist in the old project are cleared, and an imported project is removed once the move leaves it empty.").into_any_element());
        }

        out.push(section_title("Add repository").into_any_element());
        out.push(self.render_repo("repo-add", cx));
        out.push(
            div()
                .flex()
                .justify_end()
                .child(
                    Button::new("repo-add-go", "+ Add repository")
                        .primary()
                        .disabled(busy)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.add_repository(cx)
                        })),
                )
                .into_any_element(),
        );
        out
    }
}

fn text_of(result: Option<&Value>, key: &str) -> Option<String> {
    result?.get(key)?.as_str().map(str::to_owned)
}

/// Store the ticked files against the repository a command just created:
/// how many were stored, and each that was not. `None` when nothing was ticked.
fn store_ticked(
    client: &ApiClient,
    result: Option<&Value>,
    job: Option<(PathBuf, Vec<String>)>,
) -> Option<(usize, Vec<String>)> {
    let (root, paths) = job?;
    Some(
        match (text_of(result, "projectId"), text_of(result, "repoId")) {
            (Some(project), Some(repo)) => store_files(client, &project, &repo, &root, &paths),
            _ => (
                0,
                vec!["The control plane did not say which repository it created.".to_owned()],
            ),
        },
    )
}

impl ProjectDialog {
    fn details_fields(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let stage_ix = Stage::ALL.iter().position(|s| *s == self.stage);
        vec![
            Field::new("Name", self.name.clone()).into_any_element(),
            Field::new("Description", self.description.clone()).into_any_element(),
            Field::new(
                "Stage",
                Select::new("project-stage")
                    .options(Stage::ALL.iter().map(|s| s.label()))
                    .selected(stage_ix)
                    .on_select(cx.listener(|this, ix: &usize, _, cx| {
                        if let Some(stage) = Stage::ALL.get(*ix) {
                            this.stage = *stage;
                            cx.notify();
                        }
                    })),
            )
            .hint("Stage describes the project itself; planning tasks and workstreams keep their own execution state.")
            .into_any_element(),
        ]
    }
}

impl Render for ProjectDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.status.busy;
        let managed = self.managed().cloned();
        let named = |title: &str| match &managed {
            Some(project) => format!("{title} · {}", project.name),
            None => title.to_owned(),
        };
        let title = match &self.mode {
            DialogMode::Create => "New project".to_owned(),
            DialogMode::Details(_) => named("Project details"),
            DialogMode::Repositories(_) => named("Repositories"),
        };
        let mut dialog = Dialog::new("project-dialog", title)
            .wide()
            .children(self.status.banners());
        if !busy {
            dialog = dialog.on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)));
        }
        let (cancel, submit, pending) = match &self.mode {
            DialogMode::Create => {
                dialog = dialog
                    .children(self.details_fields(cx))
                    .child(section_title("First repository"))
                    .child(hint_text(
                        "Optional — you can add repositories later from the project's Repositories tab.",
                    ))
                    .child(self.render_repo("repo-first", cx));
                let submit = if self.created.is_some() { "Open project" } else { "Create project" };
                (Some("Cancel"), submit, "Creating…")
            }
            DialogMode::Details(_) => {
                dialog = dialog.children(self.details_fields(cx));
                (Some("Close"), "Save project", "Saving…")
            }
            DialogMode::Repositories(_) => {
                if let Some(project) = &managed {
                    dialog = dialog.children(self.render_manage(project, cx));
                }
                (None, "Done", "Working…")
            }
        };
        if let Some(cancel) = cancel {
            dialog = dialog.footer(
                Button::new("project-dialog-cancel", cancel)
                    .disabled(busy)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx))),
            );
        }
        dialog.footer(
            Button::new("project-dialog-submit", submit)
                .primary()
                .pending(busy)
                .pending_label(pending)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.submit(cx))),
        )
    }
}
