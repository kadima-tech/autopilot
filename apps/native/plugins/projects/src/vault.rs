//! A project's Vault page: the local configuration files stored for it,
//! where its repositories are checked out, and scanning a checkout on this
//! computer for more. Files are encrypted here before they are sent; the
//! page never shows or exports their contents.

use super::WriteStatus;
use autopilot_kit::panel::{empty, panel, prose};
use autopilot_kit::screen;
use autopilot_shared::api::{run_command, ApiClient, Project, ProjectVaultView};
use autopilot_shared::machine;
use autopilot_shared::present::now_seconds;
use autopilot_shared::projects::checkout::{inspect, local_path_here};
use autopilot_shared::projects::vault::{
    checkout_here, file_line, link_checkout_payload, local_sources_line, remove_payload,
    save_payload, stored_note, NO_VAULT_KEY,
};
use autopilot_shared::projects::vault_scan::{scan, size_label, Scan};
use autopilot_shared::vault_store;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, Banner, Button, Checkbox, Field, PathField, Select};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, Context, Entity, Window,
};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Encrypt each of `paths` in the checkout at `root` and store it for the
/// repository: how many were stored, and a sentence for each that was not.
pub(super) fn store_files(
    client: &ApiClient,
    project_id: &str,
    repo_id: &str,
    root: &Path,
    paths: &[String],
) -> (usize, Vec<String>) {
    let store = vault_store::default_store();
    let state = match vault_store::load_vault(store.as_ref()) {
        Ok(Some(state)) => state,
        Ok(None) => return (0, vec![NO_VAULT_KEY.to_owned()]),
        Err(error) => return (0, vec![format!("{error}.")]),
    };
    let machine_id = machine::machine_id();
    let mut stored = 0;
    let mut failures = Vec::new();
    for path in paths {
        let sent = save_payload(&state.vault_key, project_id, repo_id, root, path, machine_id.as_deref())
            .and_then(|payload| {
                run_command(client, "project.vault.file.save", payload, "The control plane refused the file.")
                    .map_err(|error| format!("{path}: {error}."))
            });
        match sent {
            Ok(_) => stored += 1,
            Err(error) => failures.push(error),
        }
    }
    (stored, failures)
}

/// Told which candidate was ticked or unticked.
pub(super) type CandidateToggle = Rc<dyn Fn(usize, bool, &mut Window, &mut App)>;

/// The files a scan offers, each with a tick box, its size and why it
/// matched, and a line for what the scan left out.
pub(super) fn candidate_list(
    found: &Scan,
    ticked: &[bool],
    disabled: bool,
    on_toggle: CandidateToggle,
) -> Vec<AnyElement> {
    let base = theme().base;
    let mut out = vec![div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .children(found.candidates.iter().enumerate().map(|(ix, candidate)| {
            let on_toggle = on_toggle.clone();
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    Checkbox::new(("vault-candidate", ix), candidate.path.clone())
                        .checked(ticked.get(ix).copied().unwrap_or(false))
                        .disabled(disabled)
                        .on_toggle(move |on: &bool, window, cx| on_toggle(ix, *on, window, cx)),
                )
                .child(
                    div()
                        .text_size(text::small())
                        .text_color(color(base.faint))
                        .child(format!(
                            "{} · {}",
                            size_label(candidate.size),
                            candidate.kind.reason()
                        )),
                )
        }))
        .into_any_element()];
    if let Some(note) = found.omitted_note() {
        out.push(hint_text(note).into_any_element());
    }
    out
}

/// The paths ticked in a scan.
pub(super) fn ticked_paths(found: &Scan, ticked: &[bool]) -> Vec<String> {
    found
        .candidates
        .iter()
        .zip(ticked)
        .filter(|(_, ticked)| **ticked)
        .map(|(candidate, _)| candidate.path.clone())
        .collect()
}

/// A checkout on this computer that was scanned, and what is ticked in it.
struct Scanned {
    repo_id: String,
    root: PathBuf,
    scan: Scan,
    ticked: Vec<bool>,
}

pub struct VaultPage {
    client: ApiClient,
    project: Project,
    view: Option<ProjectVaultView>,
    /// This computer's machine id, read with the page.
    machine_id: Option<String>,
    error: Option<String>,
    loading: bool,
    status: WriteStatus,
    scanned: Option<Scanned>,
    /// Linking a folder on this computer to one of the project's repositories.
    link_repo: usize,
    link_folder: Entity<PathField>,
}

impl VaultPage {
    pub fn new(client: ApiClient, project: Project, cx: &mut Context<Self>) -> Self {
        let mut page = Self {
            client,
            project,
            view: None,
            machine_id: None,
            error: None,
            loading: false,
            status: WriteStatus::default(),
            scanned: None,
            link_repo: 0,
            link_folder: cx.new(|cx| PathField::new("Drop this repository's folder here", cx)),
        };
        page.load(cx);
        page
    }

    pub fn set_project(&mut self, project: Project, cx: &mut Context<Self>) {
        self.project = project;
        cx.notify();
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.loading = true;
        let project_id = self.project.id.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| Ok((client.project_vault(&project_id), machine::machine_id())),
            |this, result, _| {
                this.loading = false;
                match result {
                    Ok((Ok(view), machine_id)) => {
                        this.view = Some(view);
                        this.machine_id = machine_id;
                        this.error = None;
                    }
                    Ok((Err(error), _)) | Err(error) => {
                        this.error = Some(error.panel_message("the project vault"))
                    }
                }
            },
        );
    }

    /// One write, then the page is read again; `job` answers the note to
    /// show or what went wrong.
    fn run(
        &mut self,
        cx: &mut Context<Self>,
        job: impl FnOnce(ApiClient) -> Result<String, String> + Send + 'static,
    ) {
        self.status.start();
        screen::fetch(
            &self.client,
            cx,
            move |client| Ok(job(client)),
            |this, result, cx| {
                this.status.busy = false;
                match result {
                    Ok(Ok(note)) => this.status.note = Some(note),
                    Ok(Err(error)) => this.status.error = Some(error),
                    Err(error) => this.status.error = Some(error.message()),
                }
                this.load(cx);
            },
        );
        cx.notify();
    }

    /// Store `paths` from the checkout at `root`; failures are the error, the count the note.
    fn store(&mut self, repo_id: String, root: PathBuf, paths: Vec<String>, cx: &mut Context<Self>) {
        let project_id = self.project.id.clone();
        self.run(cx, move |client| {
            let (stored, failures) = store_files(&client, &project_id, &repo_id, &root, &paths);
            if failures.is_empty() {
                Ok(stored_note(stored, &failures))
            } else {
                Err(stored_note(stored, &failures))
            }
        });
    }

    fn remove(&mut self, file_id: String, path: String, cx: &mut Context<Self>) {
        let payload = remove_payload(&self.project.id, &file_id);
        self.run(cx, move |client| {
            run_command(&client, "project.vault.file.remove", payload, "Could not remove the file.")
                .map(|_| format!("Removed {path} from the vault. Checkouts that already have it keep their copy until their next run."))
        });
    }

    fn rescan(&mut self, repo_id: String, root: PathBuf, cx: &mut Context<Self>) {
        self.status.start();
        let folder = root.clone();
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move { inspect(&folder).and_then(|checkout| scan(&checkout.root)) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.status.busy = false;
                match found {
                    Ok(scan) => {
                        if scan.candidates.is_empty() {
                            this.status.note = Some("No local config files were found in that checkout.".to_owned());
                        }
                        // Nothing is ticked on a rescan: what is already stored stays as it is.
                        let ticked = vec![false; scan.candidates.len()];
                        this.scanned = Some(Scanned { repo_id, root, scan, ticked });
                    }
                    Err(error) => this.status.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn link(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.project.repositories.get(self.link_repo) else {
            return;
        };
        let typed = self.link_folder.read(cx).input().read(cx).text().to_owned();
        let Some(folder) = local_path_here(&typed) else {
            self.status = WriteStatus {
                error: Some("Choose the folder on this computer that holds the repository.".to_owned()),
                ..Default::default()
            };
            return cx.notify();
        };
        let (project_id, repo_id) = (self.project.id.clone(), repo.id.clone());
        let field = self.link_folder.clone();
        self.run(cx, move |client| {
            let checkout = inspect(&folder).map_err(|error| error.to_string())?;
            let machine_id = machine::machine_id()
                .ok_or("This computer has no stable hardware id, so a folder on it cannot be recorded.")?;
            let root = checkout.root.to_string_lossy().into_owned();
            let payload = link_checkout_payload(&project_id, &repo_id, &root, &machine_id);
            run_command(&client, "project.repository.linkCheckout", payload, "Could not record the checkout.")
                .map(|_| format!("Recorded {root} as this computer's checkout."))
        });
        field.update(cx, |field, cx| field.input().update(cx, |input, cx| input.clear(cx)));
    }

    fn files_panel(&self, view: &ProjectVaultView, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let busy = self.status.busy;
        let now = now_seconds();
        let mut list = panel("Files", Some(view.files.len()), Vec::new());
        if view.files.is_empty() {
            return list
                .child(empty("No files yet. Scan a checkout on this computer to keep its local configuration (.env files, keys) for every run."))
                .into_any_element();
        }
        for (ix, file) in view.files.iter().enumerate() {
            let here = checkout_here(&view.checkouts, &file.repo_id, self.machine_id.as_deref())
                .map(|source| PathBuf::from(&source.path));
            let (file_id, path, repo_id) = (file.id.clone(), file.path.clone(), file.repo_id.clone());
            let replace_path = file.path.clone();
            list = list.child(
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
                            .child(div().truncate().text_size(text::heading()).child(file.path.clone()))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(text::small())
                                    .text_color(color(base.dim))
                                    .child(file_line(file, now)),
                            ),
                    )
                    .child(
                        Button::new(("vault-replace", ix), "Replace from this computer")
                            .disabled(busy || here.is_none())
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if let Some(root) = here.clone() {
                                    this.store(repo_id.clone(), root, vec![replace_path.clone()], cx);
                                }
                            })),
                    )
                    .child(
                        Button::new(("vault-remove", ix), "Remove")
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.remove(file_id.clone(), path.clone(), cx)
                            })),
                    ),
            );
        }
        list.into_any_element()
    }

    fn checkouts_panel(&self, view: &ProjectVaultView, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let busy = self.status.busy;
        let repositories = &self.project.repositories;
        let mut list = panel("Checkouts", None, Vec::new());
        if repositories.is_empty() {
            return list
                .child(empty("This project has no repository yet."))
                .into_any_element();
        }
        for (ix, repo) in repositories.iter().enumerate() {
            let sources: Vec<_> = view
                .checkouts
                .iter()
                .filter(|source| source.repo_id == repo.id)
                .cloned()
                .collect();
            let here = checkout_here(&view.checkouts, &repo.id, self.machine_id.as_deref())
                .map(|source| PathBuf::from(&source.path));
            let line = match (&here, local_sources_line(&sources)) {
                (Some(path), _) => format!("On this computer: {}", path.display()),
                (None, Some(line)) => format!("{line}; not on this computer"),
                (None, None) => "No checkout recorded on any computer".to_owned(),
            };
            let repo_id = repo.id.clone();
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.))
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
                                    .child(line),
                            ),
                    )
                    .child(
                        Button::new(("vault-rescan", ix), "Scan this checkout again")
                            .disabled(busy || here.is_none())
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if let Some(root) = here.clone() {
                                    this.rescan(repo_id.clone(), root, cx);
                                }
                            })),
                    ),
            );
        }
        let names: Vec<String> = repositories.iter().map(|repo| repo.name.clone()).collect();
        list.child(
            div()
                .flex()
                .items_end()
                .gap(px(8.))
                .child(
                    div().w(px(180.)).child(Field::new(
                        "Repository",
                        Select::new("vault-link-repo")
                            .options(names)
                            .selected(Some(self.link_repo.min(repositories.len() - 1)))
                            .on_select(cx.listener(|this, ix: &usize, _, cx| {
                                this.link_repo = *ix;
                                cx.notify();
                            })),
                    )),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Field::new("Its folder on this computer", self.link_folder.clone())),
                )
                .child(
                    Button::new("vault-link", "Use this folder")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.link(cx))),
                ),
        )
        .child(hint_text("The control plane only records where the folder is. It is read on this computer, to scan for files and to speed up this computer's first download of the repository."))
        .into_any_element()
    }

    fn scan_panel(&self, scanned: &Scanned, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.status.busy;
        let page = cx.entity().downgrade();
        let toggle: CandidateToggle = Rc::new(move |ix, on, _, cx| {
            let _ = page.update(cx, |this, cx| {
                if let Some(ticked) = this.scanned.as_mut().and_then(|s| s.ticked.get_mut(ix)) {
                    *ticked = on;
                }
                cx.notify();
            });
        });
        let chosen = ticked_paths(&scanned.scan, &scanned.ticked);
        let (repo_id, root) = (scanned.repo_id.clone(), scanned.root.clone());
        panel(
            format!("Found in {}", scanned.root.display()),
            Some(scanned.scan.candidates.len()),
            Vec::new(),
        )
        .children(candidate_list(&scanned.scan, &scanned.ticked, busy, toggle))
        .child(hint_text("A ticked file replaces the stored one at the same path. Nothing unticked leaves this computer."))
        .child(
            div().flex().gap(px(8.)).child(
                Button::new("vault-store", "Store ticked files")
                    .primary()
                    .disabled(busy || chosen.is_empty())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.scanned = None;
                        this.store(repo_id.clone(), root.clone(), chosen.clone(), cx);
                    })),
            ),
        )
        .into_any_element()
    }
}

impl Render for VaultPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut page = div().flex().flex_col().gap(px(10.)).children(self.status.banners());
        if let Some(error) = self.error.clone() {
            return page.child(Banner::error(error)).child(
                div().flex().child(
                    Button::new("vault-retry", "Retry")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.load(cx))),
                ),
            );
        }
        let Some(view) = self.view.clone() else {
            return page.child(empty("Loading the project vault…"));
        };
        page = page.child(self.files_panel(&view, cx));
        if let Some(scanned) = &self.scanned {
            if !scanned.scan.candidates.is_empty() {
                page = page.child(self.scan_panel(scanned, cx));
            }
        }
        page.child(self.checkouts_panel(&view, cx)).child(
            panel("What the vault does", None, Vec::new())
                .child(prose("Files are encrypted on the computer that adds them, with the install's vault key. The control plane stores only ciphertext; every approved computer and trusted device can decrypt them."))
                .child(prose("Each run gets the files in its checkout, at the paths shown, so the agent working there can read them. They are kept out of commits and pushes. A change an agent makes to one is not saved back: replace it from a checkout instead."))
                .child(prose("Contents are never shown or exported here.")),
        )
    }
}
