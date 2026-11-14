//! The Runtimes screen: every worker machine, the key it presented, the
//! user's approval decision, and the install's harness credentials.
//!
//! A runtime that presents an unknown key stays visible here as pending and
//! receives no leases. Approval records who and when; reject and remove
//! disconnect the live socket. The screen never derives a fingerprint itself:
//! it renders the value the API received from the worker's contract.
//!
//! Credentials are entered here once. The native app owns the vault key in the
//! OS secure store, encrypts the value, seals one copy of the vault key to each
//! approved runtime (the #261 key) and uploads only ciphertext. Plaintext never
//! enters a request, row, log or error, and a refresh-token login is refused
//! with the headless alternative.

use crate::screen::{self, header, section_head, ScreenEvent};
use autopilot_shared::api::{ApiClient, ApiError, ApiResult, Harness, Runtime};
use autopilot_shared::harness_credentials::VaultView;
use autopilot_shared::harness_credentials::{
    encrypt_harness_credential, refresh_token_refusal, restore_vault_key,
    seal_vault_key_for_recipient, wrap_vault_key_for_recovery, CredentialSpec, VaultRecipient,
    REFRESH_TOKEN_REFUSAL,
};
use autopilot_shared::present::{
    credential_profiles, runtime_approval_detail, runtime_approval_tone, runtime_detail,
    runtime_fingerprint, runtime_key_changed_notice, runtime_vault_state, vault_summary,
    wrapped_runtime_count, CredentialProfile, RuntimeVaultState,
};
use autopilot_shared::runtime_identity::RuntimeApprovalState;
use autopilot_shared::vault_store::{self, VaultState};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{
    hint_text, mono, Banner, Button, Dialog, DotTone, EmptyNote, Field, Panel, StatusDot, Tag,
    TextInput,
};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, Entity, EventEmitter, Focusable,
    FontWeight, SharedString, Subscription, Window,
};
use zeroize::Zeroize;

pub struct RuntimesScreen {
    client: ApiClient,
    runtimes: Vec<Runtime>,
    harnesses: Vec<Harness>,
    loading: bool,
    error: Option<String>,
    note: Option<String>,
    /// The runtime whose action request is in flight.
    busy: Option<String>,

    /// The control plane's vault (ciphertext plus recipient metadata).
    vault: Option<VaultView>,
    /// This device's keys, when the OS secure store has them.
    local_vault: Option<VaultState>,
    vault_loading: bool,
    vault_error: Option<String>,
    /// The server has a vault this device cannot open yet.
    awaiting_restore: bool,

    credential_form: Option<CredentialProfile>,
    credential_input: Entity<TextInput>,
    credential_error: Option<String>,
    credential_saving: bool,

    recovery_open: bool,
    recovery_input: Entity<TextInput>,
    recovery_error: Option<String>,
    recovery_busy: bool,
    recovery_key_view: Option<String>,

    _inputs: Vec<Subscription>,
}

impl EventEmitter<ScreenEvent> for RuntimesScreen {}

impl RuntimesScreen {
    pub fn new(
        client: ApiClient,
        runtimes: Vec<Runtime>,
        harnesses: Vec<Harness>,
        cx: &mut Context<Self>,
    ) -> Self {
        let credential_input = cx.new(|cx| TextInput::new("Paste the headless token or API key", cx).secret());
        let recovery_input = cx.new(|cx| {
            TextInput::new("VRK-XXXXXXXX-XXXXXXXX-…", cx).secret()
        });
        let inputs = vec![
            cx.observe(&credential_input, |_, _, cx| cx.notify()),
            cx.observe(&recovery_input, |_, _, cx| cx.notify()),
        ];
        let mut screen = Self {
            client,
            runtimes,
            harnesses,
            loading: false,
            error: None,
            note: None,
            busy: None,
            vault: None,
            local_vault: None,
            vault_loading: false,
            vault_error: None,
            awaiting_restore: false,
            credential_form: None,
            credential_input,
            credential_error: None,
            credential_saving: false,
            recovery_open: false,
            recovery_input,
            recovery_error: None,
            recovery_busy: false,
            recovery_key_view: None,
            _inputs: inputs,
        };
        screen.refresh(cx);
        screen.refresh_vault(cx);
        screen
    }

    /// The shell's shared runtime/harness lists changed; keep this screen in
    /// step without issuing a second read.
    pub fn set_data(
        &mut self,
        runtimes: Vec<Runtime>,
        harnesses: Vec<Harness>,
        cx: &mut Context<Self>,
    ) {
        let runtimes_changed = signature(&self.runtimes) != signature(&runtimes);
        let harnesses_changed = harness_signature(&self.harnesses) != harness_signature(&harnesses);
        if runtimes_changed || harnesses_changed {
            self.runtimes = runtimes;
            self.harnesses = harnesses;
            cx.notify();
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.loading = true;
        self.error = None;
        screen::fetch(
            &self.client,
            cx,
            |client| client.runtimes(),
            |this, result, cx| {
                this.loading = false;
                match result {
                    Ok(runtimes) => {
                        this.runtimes = runtimes;
                        this.error = None;
                    }
                    Err(error) => this.error = Some(error.panel_message("runtimes")),
                }
                cx.notify();
            },
        );
    }

    fn refresh_vault(&mut self, cx: &mut Context<Self>) {
        if self.vault_loading {
            return;
        }
        self.vault_loading = true;
        self.vault_error = None;
        screen::fetch(
            &self.client,
            cx,
            |client| {
                let remote = client.vault()?;
                let store = vault_store::default_store();
                let local = vault_store::load_vault(store.as_ref()).map_err(ApiError::Local)?;
                Ok((remote, local))
            },
            |this, result, cx| {
                this.vault_loading = false;
                match result {
                    Ok((remote, local)) => {
                        this.awaiting_restore = match (&remote, &local) {
                            (Some(remote), Some(local)) => {
                                // A device key that does not open the server's
                                // recovery wrap is not this install's vault.
                                match restore_vault_key(&remote.recovery_wrap, &local.recovery_key) {
                                    Ok(key) => key != local.vault_key,
                                    Err(_) => true,
                                }
                            }
                            (Some(_), None) => true,
                            _ => false,
                        };
                        this.vault = remote;
                        this.local_vault = local;
                        this.vault_error = None;
                    }
                    Err(error) => this.vault_error = Some(error.message()),
                }
                cx.notify();
            },
        );
    }

    fn decide(
        &mut self,
        runtime: Runtime,
        action: Action,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        let id = runtime.id.clone();
        let name = runtime.name_or_id().to_owned();
        let id_for_request = id.clone();
        let verb = action.verb();
        // Approval makes this key eligible for a vault copy. Keep it beside the
        // request so the wrap is computed even before the refreshed list sees
        // the new approval state.
        let approved_runtime = runtime.clone();
        self.busy = Some(id);
        self.error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| action.request(&client, &id_for_request).map(|_| ()),
            move |this, result, cx| {
                this.busy = None;
                match result {
                    Ok(()) => {
                        this.note = Some(format!("{verb} {name}"));
                        this.refresh(cx);
                        this.refresh_vault(cx);
                        if action == Action::Approve {
                            // A newly approved runtime must receive the sealed
                            // vault key now; otherwise it stays credential-less
                            // until the next credential save or a reconnect.
                            this.rewrap_after_approval(approved_runtime, cx);
                        }
                        // The sidebar/status-bar runtime list and harness rows
                        // read the same approval state; ask the shell to reload.
                        cx.emit(ScreenEvent::Refresh);
                    }
                    Err(error) => this.error = Some(error.message()),
                }
                cx.notify();
            },
        );
    }

    /* Credential vault ------------------------------------------------ */

    /// Re-wrap the vault key for a runtime the operator just approved.
    ///
    /// The vault key lives on this device, so the control plane cannot do this
    /// itself. When this device has no vault key (another device owns it),
    /// there is nothing to send; the vault panel already explains the restore.
    fn rewrap_after_approval(&mut self, approved: Runtime, cx: &mut Context<Self>) {
        if self.vault.is_none() {
            return;
        }
        let Some(state) = self.local_vault.as_ref() else {
            return;
        };
        let recipients = match seal_recipients_with_approved(&self.runtimes, &state.vault_key, Some(&approved)) {
            Ok(recipients) => recipients,
            Err(error) => {
                self.vault_error = Some(error);
                cx.notify();
                return;
            }
        };
        let name = approved.name_or_id().to_owned();
        let wraps = recipients.len();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.rewrap_vault(&recipients),
            move |this, result, _cx| match result {
                Ok(vault) => {
                    this.vault = Some(vault);
                    this.vault_error = None;
                    this.note = Some(format!(
                        "Vault key wrapped for {name} ({wraps} approved runtime{})",
                        if wraps == 1 { "" } else { "s" }
                    ));
                }
                Err(error) => this.vault_error = Some(error.message()),
            },
        );
    }


    /// Create the vault on first use and upload its recovery wrap and runtime
    /// copies. Refused when the control plane already has a vault this device
    /// does not hold: overwriting it would orphan every stored credential.
    fn create_vault(&mut self, cx: &mut Context<Self>) {
        if self.vault.is_some() {
            self.vault_error = Some(
                "A credential vault already exists on the control plane. Restore it with your recovery key."
                    .to_owned(),
            );
            cx.notify();
            return;
        }
        let store = vault_store::default_store();
        let state = match vault_store::ensure_vault(store.as_ref()) {
            Ok(state) => state,
            Err(error) => {
                self.vault_error = Some(error);
                cx.notify();
                return;
            }
        };
        let runtimes = self.runtimes.clone();
        let state_for_request = state.clone();
        self.vault_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                let recipients = seal_recipients(&runtimes, &state_for_request.vault_key)
                    .map_err(ApiError::Local)?;
                let recovery = wrap_vault_key_for_recovery(
                    &state_for_request.vault_key,
                    &state_for_request.recovery_key,
                    None,
                    None,
                )
                .map_err(ApiError::Local)?;
                let vault = client.save_vault(&recovery, &recipients)?;
                Ok((vault, recipients.len()))
            },
            move |this, result, cx| match result {
                Ok((vault, wraps)) => {
                    this.local_vault = Some(state);
                    this.vault = Some(vault);
                    this.awaiting_restore = false;
                    this.note = Some(format!(
                        "Credential vault created; wrapped for {wraps} approved runtime{}.",
                        if wraps == 1 { "" } else { "s" }
                    ));
                    this.recovery_key_view = this.local_vault.as_ref().map(|state| state.recovery_key.clone());
                    cx.emit(ScreenEvent::Refresh);
                }
                Err(error) => this.vault_error = Some(error.message()),
            },
        );
        cx.notify();
    }

    fn show_recovery_key(&mut self, cx: &mut Context<Self>) {
        match self.local_vault.as_ref() {
            Some(state) => {
                self.recovery_key_view = Some(state.recovery_key.clone());
                self.vault_error = None;
            }
            None if self.vault.is_some() => {
                self.vault_error = Some(
                    "This device does not hold the vault key. Restore it with your recovery key first."
                        .to_owned(),
                );
            }
            None => {
                self.vault_error = Some("Create the credential vault first.".to_owned());
            }
        }
        cx.notify();
    }

    fn open_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.recovery_open = true;
        self.recovery_error = None;
        self.recovery_input.update(cx, |input, cx| input.clear(cx));
        window.focus(&self.recovery_input.focus_handle(cx));
        cx.notify();
    }

    fn close_recovery(&mut self, cx: &mut Context<Self>) {
        self.recovery_open = false;
        self.recovery_error = None;
        self.recovery_input.update(cx, |input, cx| input.clear(cx));
        cx.notify();
    }

    fn restore_vault(&mut self, cx: &mut Context<Self>) {
        if self.recovery_busy {
            return;
        }
        let recovery_key = self.recovery_input.read(cx).text().trim().to_owned();
        if recovery_key.is_empty() {
            self.recovery_error = Some("Enter the recovery key you wrote down.".to_owned());
            cx.notify();
            return;
        }
        let runtimes = self.runtimes.clone();
        self.recovery_busy = true;
        self.recovery_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                let remote = client.vault()?.ok_or_else(|| {
                    ApiError::Local("The control plane has no vault to restore.".to_owned())
                })?;
                let vault_key = restore_vault_key(&remote.recovery_wrap, &recovery_key)
                    .map_err(ApiError::Local)?;
                let store = vault_store::default_store();
                let state = vault_store::restore_vault(store.as_ref(), &vault_key, &recovery_key)
                    .map_err(ApiError::Local)?;
                let recipients = seal_recipients(&runtimes, &vault_key).map_err(ApiError::Local)?;
                let vault = client.rewrap_vault(&recipients)?;
                Ok((vault, state, recipients.len()))
            },
            move |this, result, cx| {
                this.recovery_busy = false;
                match result {
                    Ok((vault, state, wraps)) => {
                        this.local_vault = Some(state);
                        this.vault = Some(vault);
                        this.awaiting_restore = false;
                        this.recovery_open = false;
                        this.recovery_input.update(cx, |input, cx| input.clear(cx));
                        this.note = Some(format!(
                            "Vault restored; wrapped for {wraps} approved runtime{}.",
                            if wraps == 1 { "" } else { "s" }
                        ));
                        cx.emit(ScreenEvent::Refresh);
                    }
                    Err(error) => this.recovery_error = Some(error.message()),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn open_credential(
        &mut self,
        profile: CredentialProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.awaiting_restore {
            self.vault_error = Some(
                "Restore the vault with your recovery key before adding a credential.".to_owned(),
            );
            cx.notify();
            return;
        }
        self.credential_form = Some(profile);
        self.credential_error = None;
        self.credential_input.update(cx, |input, cx| input.clear(cx));
        window.focus(&self.credential_input.focus_handle(cx));
        cx.notify();
    }

    fn close_credential(&mut self, cx: &mut Context<Self>) {
        self.credential_form = None;
        self.credential_error = None;
        self.credential_input.update(cx, |input, cx| input.clear(cx));
        cx.notify();
    }

    fn save_credential(&mut self, cx: &mut Context<Self>) {
        if self.credential_saving {
            return;
        }
        let Some(profile) = self.credential_form.clone() else {
            return;
        };
        if self.awaiting_restore || (self.vault.is_some() && self.local_vault.is_none()) {
            self.credential_error = Some(
                "This device does not hold the vault key. Restore it with your recovery key first."
                    .to_owned(),
            );
            cx.notify();
            return;
        }
        let mut plaintext = self.credential_input.read(cx).text().to_owned();
        if plaintext.trim().is_empty() {
            self.credential_error = Some("Enter the credential value first.".to_owned());
            cx.notify();
            return;
        }
        if let Some(refusal) = refresh_token_refusal(&plaintext) {
            self.credential_error = Some(refusal.to_owned());
            plaintext.zeroize();
            cx.notify();
            return;
        }
        if plaintext.len() > profile.spec.max_length {
            self.credential_error = Some(format!(
                "{} is longer than {} characters.",
                profile.spec.label, profile.spec.max_length
            ));
            plaintext.zeroize();
            cx.notify();
            return;
        }

        let runtimes = self.runtimes.clone();
        let profile_id = profile.profile_id.clone();
        let kind = profile.spec.kind.to_owned();
        self.credential_saving = true;
        self.credential_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                let mut plaintext = plaintext;
                let outcome = (|| {
                    let store = vault_store::default_store();
                    let state = vault_store::ensure_vault(store.as_ref()).map_err(ApiError::Local)?;
                    let recipients =
                        seal_recipients(&runtimes, &state.vault_key).map_err(ApiError::Local)?;
                    let recovery = wrap_vault_key_for_recovery(
                        &state.vault_key,
                        &state.recovery_key,
                        None,
                        None,
                    )
                    .map_err(ApiError::Local)?;
                    let vault = client.save_vault(&recovery, &recipients)?;
                    let ciphertext =
                        encrypt_harness_credential(&state.vault_key, &plaintext, None)
                            .map_err(ApiError::Local)?;
                    let credential =
                        client.save_harness_credential(&profile_id, &kind, &ciphertext)?;
                    Ok((vault, credential, state, recipients.len()))
                })();
                plaintext.zeroize();
                outcome
            },
            move |this, result, cx| {
                this.credential_saving = false;
                match result {
                    Ok((vault, credential, state, wraps)) => {
                        this.local_vault = Some(state);
                        this.vault = Some(vault);
                        this.awaiting_restore = false;
                        this.credential_form = None;
                        this.credential_input.update(cx, |input, cx| input.clear(cx));
                        this.note = Some(format!(
                            "{} stored for {}; wrapped for {wraps} approved runtime{}.",
                            credential.env_var,
                            profile.title(),
                            if wraps == 1 { "" } else { "s" }
                        ));
                        cx.emit(ScreenEvent::Refresh);
                        this.refresh_vault(cx);
                    }
                    Err(error) => this.credential_error = Some(error.message()),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /* Rendering ------------------------------------------------------- */

    fn card(&self, runtime: &Runtime, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let state = runtime.approval();
        let tone: DotTone = runtime_approval_tone(runtime).into();
        let busy = self.busy.as_deref() == Some(runtime.id.as_str());
        let id = runtime.id.clone();
        let approve_id = id.clone();
        let reject_id = id.clone();
        let remove_id = id.clone();
        let mut actions: Vec<AnyElement> = Vec::new();
        if state == RuntimeApprovalState::Pending || state == RuntimeApprovalState::Removed {
            actions.push(
                Button::new(SharedString::from(format!("runtime-approve-{id}")), "Approve")
                    .primary()
                    .pending(busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(runtime) = this.runtimes.iter().find(|r| r.id == approve_id).cloned() {
                            this.decide(runtime, Action::Approve, cx);
                        }
                    }))
                    .into_any_element(),
            );
        }
        if state != RuntimeApprovalState::Rejected {
            actions.push(
                Button::new(SharedString::from(format!("runtime-reject-{id}")), "Reject")
                    .pending(busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(runtime) = this.runtimes.iter().find(|r| r.id == reject_id).cloned() {
                            this.decide(runtime, Action::Reject, cx);
                        }
                    }))
                    .into_any_element(),
            );
        }
        if state == RuntimeApprovalState::Approved {
            actions.push(
                Button::new(SharedString::from(format!("runtime-remove-{id}")), "Remove")
                    .danger()
                    .pending(busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(runtime) = this.runtimes.iter().find(|r| r.id == remove_id).cloned() {
                            this.decide(runtime, Action::Remove, cx);
                        }
                    }))
                    .into_any_element(),
            );
        }

        let vault_state = runtime_vault_state(runtime, self.vault.as_ref());
        let mut card = Panel::new()
            .surface(autopilot_ui::Surface::Raised)
            .p(px(14.))
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(StatusDot::new(tone))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(runtime.name_or_id().to_owned()),
                    )
                    .child(Tag::new(state.label()))
                    .when(!runtime.is_online(), |el| el.child(Tag::new("offline")))
                    .child(div().flex_1())
                    .children(actions),
            )
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.dim))
                    .child(runtime_detail(runtime)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.faint))
                            .child("Fingerprint"),
                    )
                    .child(mono(runtime_fingerprint(runtime).to_owned())),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(StatusDot::new(match vault_state {
                        RuntimeVaultState::Wrapped => DotTone::Live,
                        RuntimeVaultState::NotApproved => DotTone::Idle,
                        RuntimeVaultState::NoKey | RuntimeVaultState::Missing => DotTone::Warning,
                    }))
                    .child(
                        div()
                            .text_size(text::small())
                            .text_color(color(if vault_state.wrapped() {
                                base.dim
                            } else {
                                base.faint
                            }))
                            .child(status_label(vault_state)),
                    ),
            )
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.dim))
                    .child(runtime_approval_detail(runtime)),
            );
        if let Some(notice) = runtime_key_changed_notice(runtime) {
            card = card.child(Banner::warning(notice));
        }
        card.into_any_element()
    }

    fn section(&self, title: &str, hint: Option<&str>, runtimes: &[Runtime], cx: &mut Context<Self>) -> AnyElement {
        if runtimes.is_empty() {
            return div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(section_head(title.to_owned(), hint))
                .child(EmptyNote::new("Nothing here.").compact())
                .into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section_head(title.to_owned(), hint))
            .children(runtimes.iter().map(|runtime| self.card(runtime, cx)))
            .into_any_element()
    }

    fn vault_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let local = self.local_vault.is_some();
        let remote = self.vault.is_some();
        let status = if self.awaiting_restore {
            "Restore needed"
        } else if local && remote {
            "Ready"
        } else if local {
            "Local vault"
        } else {
            "Not set up"
        };
        let tone = if self.awaiting_restore {
            DotTone::Warning
        } else if local && remote {
            DotTone::Live
        } else {
            DotTone::Idle
        };
        let mut actions: Vec<AnyElement> = Vec::new();
        if !remote && !local {
            actions.push(
                Button::new("vault-create", "Set up vault")
                    .primary()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.create_vault(cx)))
                    .into_any_element(),
            );
        }
        if remote {
            actions.push(
                Button::new("vault-restore", "Restore vault")
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_recovery(window, cx)
                    }))
                    .into_any_element(),
            );
        }
        if local {
            actions.push(
                Button::new("vault-show-recovery", "Show recovery key")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.show_recovery_key(cx)
                    }))
                    .into_any_element(),
            );
        }
        let mut panel = Panel::new()
            .surface(autopilot_ui::Surface::Raised)
            .p(px(14.))
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(StatusDot::new(tone))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Credential vault"),
                    )
                    .child(Tag::new(status))
                    .child(div().flex_1())
                    .children(actions),
            )
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.dim))
                    .child(vault_summary(&self.runtimes, self.vault.as_ref())),
            )
            .child(hint_text(
                "The vault key is created here and kept in this device's secure store. The control plane receives only encrypted credentials and one sealed copy of the vault key per approved runtime.",
            ));
        if self.awaiting_restore {
            panel = panel.child(Banner::warning(
                "The control plane has a vault this device cannot open. Restore it with the recovery key before adding a credential; creating a new vault would orphan the stored ciphertext.",
            ));
        }
        if let Some(note) = self.note.clone() {
            panel = panel.child(Banner::neutral(note));
        }
        panel.into_any_element()
    }

    fn credentials_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let profiles = credential_profiles(&self.harnesses);
        let mut panel = Panel::new()
            .surface(autopilot_ui::Surface::Raised)
            .p(px(14.))
            .gap(px(10.))
            .child(section_head(
                "Harness credentials".to_owned(),
                Some("Headless only. A refresh-token login is refused."),
            ))
            .child(hint_text(
                "A profile is ready on a runtime when its CLI is installed and this credential decrypts there; nobody has to log in on that machine. A local login still works for profiles without a vault credential.",
            ));
        if profiles.is_empty() {
            panel = panel.child(EmptyNote::new(
                "No harness profile yet. Create or import one for Claude Code, Codex, OpenCode, Grok or DeepSeek, then attach its headless credential here.",
            ));
            return panel.into_any_element();
        }
        for profile in profiles {
            let attached = profile.attached();
            let pid = profile.profile_id.clone();
            let row = div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .px(px(10.))
                .py(px(9.))
                .rounded(px(7.))
                .border_1()
                .border_color(color(base.line_soft))
                .bg(color(base.panel_2))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(profile.title()),
                        )
                        .child(Tag::new(profile.status()))
                        .child(div().flex_1())
                        .child(
                            Button::new(
                                SharedString::from(format!("credential-open-{pid}")),
                                if attached { "Replace credential" } else { "Add credential" },
                            )
                            .primary()
                            .disabled(self.awaiting_restore)
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                if let Some(profile) = credential_profiles(&this.harnesses)
                                    .into_iter()
                                    .find(|profile| profile.profile_id == pid)
                                {
                                    this.open_credential(profile, window, cx);
                                }
                            })),
                        ),
                )
                .child(
                    div()
                        .text_size(text::small())
                        .text_color(color(base.dim))
                        .child(format!("{} · {}", profile.spec.label, profile.spec.env_var)),
                )
                .child(hint_text(profile.spec.help))
                .when_some(profile.credential_detail.clone(), |el, detail| {
                    el.child(
                        div()
                            .text_size(text::small())
                            .text_color(color(if profile.unreadable() { base.red } else { base.faint }))
                            .child(detail),
                    )
                });
            panel = panel.child(row);
        }
        panel.into_any_element()
    }

    fn credential_dialog(&self, profile: &CredentialProfile, cx: &mut Context<Self>) -> AnyElement {
        let spec: &CredentialSpec = profile.spec;
        let title = format!("Add credential · {}", profile.title());
        let saving = self.credential_saving;
        let can_save = !self.credential_input.read(cx).text().trim().is_empty() && !saving;
        let mut dialog = Dialog::new("credential-dialog", title)
            .on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.close_credential(cx)))
            .child(Banner::neutral(format!(
                "{} · {}",
                spec.label, spec.env_var
            )))
            .child(Field::new(spec.label, self.credential_input.clone()).hint(spec.help))
            .child(Banner::warning(REFRESH_TOKEN_REFUSAL))
            .child(hint_text(
                "The value is encrypted on this device with the vault key and only ciphertext is sent. It cannot be read back here.",
            ));
        if let Some(error) = self.credential_error.clone() {
            dialog = dialog.child(Banner::error(error));
        }
        let close = Button::new("credential-cancel", "Cancel")
            .disabled(saving)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close_credential(cx)));
        let save = Button::new("credential-save", "Store credential")
            .primary()
            .pending(saving)
            .pending_label("Storing…")
            .disabled(!can_save)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_credential(cx)));
        dialog
            .footer(div().flex().gap(px(8.)).child(close).child(save))
            .into_any_element()
    }

    fn recovery_dialog(&self, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.recovery_busy;
        let mut dialog = Dialog::new("vault-recovery-dialog", "Restore the credential vault")
            .on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.close_recovery(cx)))
            .child(Banner::neutral(
                "Enter the recovery key you wrote down when the vault was created. It opens the recovery wrap on the control plane; the key itself never leaves this device.",
            ))
            .child(Field::new("Recovery key", self.recovery_input.clone()).hint(
                "VRK-… · case, spaces and hyphens are ignored",
            ));
        if let Some(error) = self.recovery_error.clone() {
            dialog = dialog.child(Banner::error(error));
        }
        let close = Button::new("recovery-cancel", "Cancel")
            .disabled(busy)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close_recovery(cx)));
        let restore = Button::new("recovery-restore", "Restore vault")
            .primary()
            .pending(busy)
            .pending_label("Restoring…")
            .disabled(busy)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.restore_vault(cx)));
        dialog
            .footer(div().flex().gap(px(8.)).child(close).child(restore))
            .into_any_element()
    }

    fn recovery_key_dialog(&self, key: &str, cx: &mut Context<Self>) -> AnyElement {
        Dialog::new("recovery-key-dialog", "Write down this recovery key")
            .on_close(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.recovery_key_view = None;
                cx.notify();
            }))
            .child(Banner::warning(
                "This is the only way to restore the vault on a fresh device. Store it away from this machine; anyone with it can open the vault.",
            ))
            .child(
                div()
                    .p(px(12.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(color(theme().base.line))
                    .bg(color(theme().base.panel_2))
                    .child(mono(key.to_owned())),
            )
            .child(hint_text(
                "The key is also kept in this device's secure store, so the app can show it again on this device.",
            ))
            .footer(
                Button::new("recovery-key-close", "I have stored it")
                    .primary()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.recovery_key_view = None;
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    fn dialogs(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if let Some(profile) = self.credential_form.as_ref() {
            out.push(self.credential_dialog(profile, cx));
        }
        if self.recovery_open {
            out.push(self.recovery_dialog(cx));
        }
        if let Some(key) = self.recovery_key_view.as_deref() {
            out.push(self.recovery_key_dialog(key, cx));
        }
        out
    }
}

fn status_label(state: RuntimeVaultState) -> &'static str {
    match state {
        RuntimeVaultState::Wrapped => "Vault key wrapped for this runtime",
        RuntimeVaultState::Missing => "Vault key not wrapped for this runtime",
        RuntimeVaultState::NoKey => "Runtime has not presented a key yet",
        RuntimeVaultState::NotApproved => "Vault key not shared until approved",
    }
}

/// Seal to every approved runtime, treating `approved_now` as approved even
/// when the cached list still shows it pending (the approval request has just
/// succeeded but the refreshed list has not arrived).
fn seal_recipients_with_approved(
    runtimes: &[Runtime],
    vault_key: &str,
    approved_now: Option<&Runtime>,
) -> Result<Vec<VaultRecipient>, String> {
    let mut all = runtimes.to_vec();
    if let Some(runtime) = approved_now {
        // The approval request has succeeded, so this row is approved even if
        // the cached list still says pending.
        let mut approved = runtime.clone();
        approved.approval_state = "approved".to_owned();
        match all.iter_mut().find(|row| row.id == runtime.id) {
            Some(row) => *row = approved,
            None => all.push(approved),
        }
    }
    seal_recipients(&all, vault_key)
}

fn seal_recipients(runtimes: &[Runtime], vault_key: &str) -> Result<Vec<VaultRecipient>, String> {
    let mut recipients = Vec::new();
    for runtime in runtimes
        .iter()
        .filter(|runtime| runtime.approval() == RuntimeApprovalState::Approved)
    {
        let Some(public_key) = runtime.public_key.as_deref().filter(|key| !key.is_empty()) else {
            continue;
        };
        let fingerprint = runtime.fingerprint.clone().ok_or_else(|| {
            format!(
                "runtime {} is approved but has no fingerprint; it must reconnect",
                runtime.id
            )
        })?;
        let envelope = seal_vault_key_for_recipient(vault_key, public_key, None)?;
        recipients.push(VaultRecipient {
            kind: "runtime".to_owned(),
            id: runtime.id.clone(),
            fingerprint: Some(fingerprint),
            envelope,
        });
    }
    Ok(recipients)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Approve,
    Reject,
    Remove,
}

impl Action {
    fn request(self, client: &ApiClient, id: &str) -> ApiResult<()> {
        match self {
            Action::Approve => client.approve_runtime(id),
            Action::Reject => client.reject_runtime(id),
            Action::Remove => client.remove_runtime(id),
        }
    }

    fn verb(self) -> &'static str {
        match self {
            Action::Approve => "Approved",
            Action::Reject => "Rejected",
            Action::Remove => "Removed",
        }
    }
}

type RuntimeSignature = (String, String, Option<String>, Option<String>, Option<String>);
type HarnessSignature = (String, Vec<(String, String, Vec<String>)>);

fn signature(runtimes: &[Runtime]) -> Vec<RuntimeSignature> {
    runtimes
        .iter()
        .map(|runtime| {
            (
                runtime.id.clone(),
                runtime.approval_state.clone(),
                runtime.fingerprint.clone(),
                runtime.key_changed_at.clone(),
                runtime.public_key.clone(),
            )
        })
        .collect()
}

fn harness_signature(harnesses: &[Harness]) -> Vec<HarnessSignature> {
    harnesses
        .iter()
        .map(|harness| {
            (
                harness.id.clone(),
                harness
                    .profiles
                    .iter()
                    .map(|profile| {
                        (
                            profile.id.clone(),
                            profile.name.clone(),
                            profile
                                .credentials
                                .iter()
                                .map(|credential| credential.kind.clone())
                                .collect(),
                        )
                    })
                    .collect(),
            )
        })
        .collect()
}

impl Render for RuntimesScreen {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        let pending: Vec<Runtime> = self
            .runtimes
            .iter()
            .filter(|runtime| runtime.is_pending())
            .cloned()
            .collect();
        let approved: Vec<Runtime> = self
            .runtimes
            .iter()
            .filter(|runtime| runtime.approval() == RuntimeApprovalState::Approved)
            .cloned()
            .collect();
        let other: Vec<Runtime> = self
            .runtimes
            .iter()
            .filter(|runtime| {
                !runtime.is_pending() && runtime.approval() != RuntimeApprovalState::Approved
            })
            .cloned()
            .collect();
        let refresh = Button::new("runtimes-refresh", "Refresh").on_click(
            cx.listener(|this, _: &ClickEvent, _, cx| {
                this.refresh(cx);
                this.refresh_vault(cx);
            }),
        );
        let sub = div()
            .child(if self.loading {
                "Reading runtimes…".to_owned()
            } else {
                format!(
                    "{} runtime{} · {} awaiting approval · {} wrapped for credentials",
                    self.runtimes.len(),
                    if self.runtimes.len() == 1 { "" } else { "s" },
                    pending.len(),
                    wrapped_runtime_count(&self.runtimes, self.vault.as_ref())
                )
            });
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(color(base.bg))
            .text_color(color(base.text))
            .child(header("Runtimes", sub, vec![refresh.into_any_element()], None))
            .child(
                div()
                    .id("runtimes-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(18.))
                    .px(px(20.))
                    .py(px(16.))
                    .when_some(self.error.clone(), |el, error| {
                        el.child(Banner::error(error))
                    })
                    .when_some(self.vault_error.clone(), |el, error| {
                        el.child(Banner::error(error))
                    })
                    .child(self.vault_panel(cx))
                    .child(self.credentials_panel(cx))
                    .child(self.section(
                        "Pending approval",
                        Some("These machines are connected but receive no leases."),
                        &pending,
                        cx,
                    ))
                    .child(self.section(
                        "Approved",
                        Some("These machines may receive leases; the vault key is wrapped only for the approved key."),
                        &approved,
                        cx,
                    ))
                    .when(!other.is_empty(), |el| {
                        el.child(self.section("Not approved", None, &other, cx))
                    })
                    .when(self.runtimes.is_empty() && !self.loading, |el| {
                        el.child(EmptyNote::new(
                            "No runtime has connected yet. Start a worker and its fingerprint will appear here for approval.",
                        ))
                    }),
            )
            .children(self.dialogs(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_shared::api::HarnessProfile;
    use autopilot_shared::harness_credentials::{decrypt_harness_credential, HarnessCredentialSummary};

    fn runtime(state: &str) -> Runtime {
        serde_json::from_value(serde_json::json!({
            "id": "rt_1",
            "name": "MacBook",
            "status": "online",
            "fingerprint": "rtfp-E805-33A1-553B-90EF-3A88",
            "publicKey": "x25519:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
            "approvalState": state,
            "host": "mbp",
            "os": "darwin",
            "arch": "arm64",
        }))
        .unwrap()
    }

    #[test]
    fn actions_match_the_state() {
        assert!(runtime("pending").is_pending());
        assert_eq!(runtime("rejected").approval(), RuntimeApprovalState::Rejected);
        assert_eq!(runtime("removed").approval(), RuntimeApprovalState::Removed);
        assert_eq!(runtime("approved").approval(), RuntimeApprovalState::Approved);
        assert_eq!(runtime("pending").name_or_id(), "MacBook");
    }

    #[test]
    fn the_signature_tracks_approval_keys_and_key_changes() {
        let before = vec![runtime("pending")];
        assert_eq!(signature(&before), signature(&before.clone()));
        let mut after = before.clone();
        after[0].approval_state = "approved".to_owned();
        assert_ne!(signature(&before), signature(&after));
        after[0].key_changed_at = Some("2025-01-01T00:00:00Z".to_owned());
        assert_ne!(signature(&before), signature(&after));
        after[0].public_key = None;
        assert_ne!(signature(&before), signature(&after));
    }

    #[test]
    fn the_harness_signature_tracks_attached_credentials() {
        let mut harness = Harness {
            id: "claude".into(),
            profiles: vec![HarnessProfile {
                id: "prof_1".into(),
                name: "work".into(),
                file_count: 2,
                credentials: Vec::new(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let before = harness_signature(std::slice::from_ref(&harness));
        harness.profiles[0].credentials.push(HarnessCredentialSummary {
            kind: "claude_code_oauth_token".into(),
            env_var: "CLAUDE_CODE_OAUTH_TOKEN".into(),
            created_at: "2026-01-01T00:00:00.000Z".into(),
        });
        assert_ne!(before, harness_signature(std::slice::from_ref(&harness)));
    }

    #[test]
    fn recipients_are_only_the_approved_runtimes_with_keys() {
        let mut pending = runtime("pending");
        pending.id = "rt_pending".into();
        let mut no_key = runtime("approved");
        no_key.id = "rt_no_key".into();
        no_key.public_key = None;
        let recipients = seal_recipients(
            &[runtime("approved"), pending, no_key],
            "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
        )
        .unwrap();
        assert_eq!(recipients.len(), 1);
        assert_eq!(recipients[0].id, "rt_1");
        assert_eq!(recipients[0].kind, "runtime");
        assert!(recipients[0].fingerprint.is_some());
    }

    #[test]
    fn a_just_approved_runtime_is_wrapped_without_waiting_for_the_refreshed_list() {
        let pending = runtime("pending");
        // The cached list still shows the old state; the approval request has
        // already succeeded.
        let recipients = seal_recipients_with_approved(
            std::slice::from_ref(&pending),
            "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
            Some(&pending),
        )
        .unwrap();
        assert_eq!(recipients.len(), 1);
        assert_eq!(recipients[0].id, "rt_1");
    }

    #[test]
    fn a_refresh_login_never_reaches_encryption() {
        let mut value = r#"{"claudeAiOauth":{"refreshToken":"x"}}"#.to_owned();
        assert_eq!(
            refresh_token_refusal(&value),
            Some(REFRESH_TOKEN_REFUSAL)
        );
        value.zeroize();
        assert!(value.is_empty());
    }

    #[test]
    fn a_round_trip_through_the_shared_scheme_keeps_the_value() {
        // The screen's crypto is the shared implementation; this guards against
        // accidentally wiring the wrong AAD or envelope shape into the UI.
        let vault_key = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
        let ciphertext = encrypt_harness_credential(vault_key, "sk-ant-oat01-ui-test", None).unwrap();
        assert_eq!(
            decrypt_harness_credential(vault_key, &ciphertext).unwrap(),
            "sk-ant-oat01-ui-test"
        );
    }
}
