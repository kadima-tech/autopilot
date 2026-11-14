//! Settings: the install's credential vault and every approved device.
//!
//! One screen lists each stored credential (harness, kind, profiles, last used,
//! created) and every device that may hold a wrapped copy of the vault key:
//! approved runtimes and trusted client devices, with fingerprint, OS and
//! approval history. Credentials are write-only; the value is encrypted here
//! with the vault key and only ciphertext is uploaded. Plaintext never enters a
//! request, row, log or error, and a refresh-token login is refused with the
//! headless alternative.
//!
//! Revoking a device deletes its wrapped key and disconnects a runtime. A vault
//! rotation re-encrypts every credential and re-wraps the new key for the
//! remaining devices in one local pass, then one atomic command. Every
//! approval, revocation and rotation lands in the audit list below.

use crate::screen::{self, header, section_head, ScreenEvent};
use autopilot_shared::api::{ApiClient, ApiError, ApiResult, Harness, Runtime};
use autopilot_shared::client_identity;
use autopilot_shared::harness_credentials::{
    encrypt_harness_credential, prepare_vault_rotation, refresh_token_refusal, restore_vault_key,
    seal_vault_key_for_recipient, wrap_vault_key_for_recovery, CredentialSpec, CredentialToRotate,
    RotationRecipient, VaultDeviceView, VaultRecipient,
    VaultSettingsView, VaultView, REFRESH_TOKEN_REFUSAL,
};
use autopilot_shared::present::{
    audit_action_label, audit_actor, audit_subject, credential_created_line, credential_profiles,
    credential_profiles_line, credential_used_line, device_approval_label, device_approval_line,
    device_detail, device_fingerprint, device_kind_label, device_vault_label,
    replace_credential_hint, runtime_key_changed_notice, vault_summary, CredentialProfile,
    WRITE_ONLY_HINT,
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

pub struct SettingsScreen {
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
    /// Credentials, devices and audit in one read.
    settings: Option<VaultSettingsView>,
    settings_error: Option<String>,
    /// This device's keys, when the OS secure store has them.
    local_vault: Option<VaultState>,
    vault_loading: bool,
    vault_error: Option<String>,
    /// The server has a vault this device cannot open yet.
    awaiting_restore: bool,
    /// A device revocation waiting for confirmation.
    revoke_form: Option<VaultDeviceView>,
    revoke_busy: bool,
    revoke_error: Option<String>,
    /// The revoked device whose replacement rotation is offered.
    revoked: Option<String>,
    rotate_open: bool,
    rotate_busy: bool,
    rotate_error: Option<String>,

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

impl EventEmitter<ScreenEvent> for SettingsScreen {}

impl SettingsScreen {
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
            settings: None,
            settings_error: None,
            local_vault: None,
            vault_loading: false,
            vault_error: None,
            awaiting_restore: false,
            revoke_form: None,
            revoke_busy: false,
            revoke_error: None,
            revoked: None,
            rotate_open: false,
            rotate_busy: false,
            rotate_error: None,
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
        screen.refresh_settings(cx);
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

    /// Read credentials, devices, audit, the vault and this device's keys.
    ///
    /// The native app is a client device: it registers its public key on this
    /// read so it can be approved and listed beside the runtimes. A registration
    /// failure is reported but must not hide the rest of Settings.
    fn refresh_settings(&mut self, cx: &mut Context<Self>) {
        if self.vault_loading {
            return;
        }
        self.vault_loading = true;
        self.settings_error = None;
        screen::fetch(
            &self.client,
            cx,
            |client| {
                let store = vault_store::default_store();
                let local = vault_store::load_vault(store.as_ref()).map_err(ApiError::Local)?;
                let mut warning = None;
                match client_identity::ensure_client_identity(store.as_ref()) {
                    Ok(identity) => {
                        if let Err(error) = client.register_client_device(
                            &client_identity::device_name(),
                            None,
                            std::env::consts::OS,
                            std::env::consts::ARCH,
                            &identity.public_key,
                        ) {
                            warning = Some(error.message());
                        }
                    }
                    Err(error) => warning = Some(error),
                }
                let settings = client.vault_settings()?;
                Ok((settings, local, warning))
            },
            |this, result, cx| {
                this.vault_loading = false;
                match result {
                    Ok((settings, local, warning)) => {
                        this.awaiting_restore = match (&settings.vault, &local) {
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
                        this.vault = settings.vault.clone();
                        this.settings = Some(settings);
                        this.local_vault = local;
                        this.settings_error = warning;
                        this.vault_error = None;
                    }
                    Err(error) => this.settings_error = Some(error.message()),
                }
                cx.notify();
            },
        );
    }

    /// Trusted client devices from the Settings read.
    fn client_devices(&self) -> Vec<VaultDeviceView> {
        self.settings
            .as_ref()
            .map(|settings| {
                settings
                    .devices
                    .iter()
                    .filter(|device| device.kind == "device")
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The approved runtimes and client devices that must receive a wrap.
    fn recipient_targets(
        &self,
        approved_now: Option<&Runtime>,
    ) -> Result<Vec<RotationRecipient>, String> {
        recipient_targets(&self.runtimes, &self.client_devices(), approved_now)
    }

    fn open_revoke(&mut self, device: VaultDeviceView, cx: &mut Context<Self>) {
        self.revoke_form = Some(device);
        self.revoke_error = None;
        cx.notify();
    }

    fn close_revoke(&mut self, cx: &mut Context<Self>) {
        if self.revoke_busy {
            return;
        }
        self.revoke_form = None;
        self.revoke_error = None;
        cx.notify();
    }

    /// Remove a runtime or revoke a trusted client device.
    ///
    /// The server deletes the wrapped vault key in the same transaction; for a
    /// runtime the route also disconnects the socket so no new lease is handed
    /// out. A rotation is offered afterwards but never forced: another device
    /// still needs to hold the key.
    fn confirm_revoke(&mut self, cx: &mut Context<Self>) {
        let Some(device) = self.revoke_form.clone() else {
            return;
        };
        if self.revoke_busy {
            return;
        }
        let id = device.id.clone();
        let name = device.name.clone();
        let is_runtime = device.kind != "device";
        self.revoke_busy = true;
        self.revoke_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                if is_runtime {
                    client.remove_runtime(&id)
                } else {
                    client.remove_client_device(&id)
                }
            },
            move |this, result, cx| {
                this.revoke_busy = false;
                match result {
                    Ok(()) => {
                        this.revoke_form = None;
                        this.revoked = Some(name.clone());
                        this.note = Some(format!(
                            "Revoked {name}. Its wrapped vault key is deleted; rotate the vault key for the remaining devices."
                        ));
                        this.refresh_settings(cx);
                        cx.emit(ScreenEvent::Refresh);
                    }
                    Err(error) => this.revoke_error = Some(error.message()),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn open_rotate(&mut self, cx: &mut Context<Self>) {
        self.rotate_open = true;
        self.rotate_error = None;
        cx.notify();
    }

    fn close_rotate(&mut self, cx: &mut Context<Self>) {
        if self.rotate_busy {
            return;
        }
        self.rotate_open = false;
        self.rotate_error = None;
        cx.notify();
    }

    /// Rotate the vault key: decrypt, re-encrypt and re-wrap locally, then send
    /// one command. The new key is persisted only after the server accepts the
    /// whole set, so a refused rotation leaves this device on the old key.
    fn rotate_vault(&mut self, cx: &mut Context<Self>) {
        if self.rotate_busy {
            return;
        }
        let Some(state) = self.local_vault.clone() else {
            self.rotate_error = Some(
                "This device does not hold the vault key. Restore it with your recovery key first."
                    .to_owned(),
            );
            cx.notify();
            return;
        };
        if self.awaiting_restore {
            self.rotate_error = Some(
                "Restore the vault with your recovery key before rotating it.".to_owned(),
            );
            cx.notify();
            return;
        }
        let targets = match self.recipient_targets(None) {
            Ok(targets) => targets,
            Err(error) => {
                self.rotate_error = Some(error);
                cx.notify();
                return;
            }
        };
        self.rotate_busy = true;
        self.rotate_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                let rotation = client.vault_rotation()?;
                let credentials: Vec<CredentialToRotate> = rotation
                    .credentials
                    .iter()
                    .map(|credential| CredentialToRotate {
                        id: credential.id.clone(),
                        ciphertext: credential.ciphertext.clone(),
                    })
                    .collect();
                let prepared = prepare_vault_rotation(
                    &state.vault_key,
                    &state.recovery_key,
                    &credentials,
                    &targets,
                )
                .map_err(ApiError::Local)?;
                let vault = client.rotate_vault(
                    &prepared.recovery_wrap,
                    &prepared.recipients,
                    &prepared.credentials,
                )?;
                let store = vault_store::default_store();
                let next = VaultState {
                    vault_key: prepared.vault_key.clone(),
                    recovery_key: state.recovery_key.clone(),
                };
                vault_store::persist_vault(store.as_ref(), &next).map_err(ApiError::Local)?;
                Ok((vault, next, credentials.len(), targets.len()))
            },
            move |this, result, cx| {
                this.rotate_busy = false;
                match result {
                    Ok((vault, next, credentials, devices)) => {
                        this.vault = Some(vault);
                        this.local_vault = Some(next);
                        this.rotate_open = false;
                        this.revoked = None;
                        this.note = Some(format!(
                            "Vault key rotated; {credentials} credential{} re-encrypted and {devices} device{} re-wrapped.",
                            if credentials == 1 { "" } else { "s" },
                            if devices == 1 { "" } else { "s" },
                        ));
                        this.refresh_settings(cx);
                        cx.emit(ScreenEvent::Refresh);
                    }
                    Err(error) => this.rotate_error = Some(error.message()),
                }
                cx.notify();
            },
        );
        cx.notify();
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
                        if action == Action::Remove {
                            this.revoked = Some(name.clone());
                        }
                        this.refresh(cx);
                        this.refresh_settings(cx);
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
        let client_devices = self.client_devices();
        let recipients = match seal_recipients_with_approved(
            &self.runtimes,
            &client_devices,
            &state.vault_key,
            Some(&approved),
        ) {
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
                        "Vault key wrapped for {name} ({wraps} approved device{})",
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
        let client_devices = self.client_devices();
        let state_for_request = state.clone();
        self.vault_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                let recipients = seal_recipients(&runtimes, &client_devices, &state_for_request.vault_key)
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
                        "Credential vault created; wrapped for {wraps} approved device{}.",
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
        let client_devices = self.client_devices();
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
                let recipients = seal_recipients(&runtimes, &client_devices, &vault_key)
                    .map_err(ApiError::Local)?;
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
                            "Vault restored; wrapped for {wraps} approved device{}.",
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
        let client_devices = self.client_devices();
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
                    let recipients = seal_recipients(&runtimes, &client_devices, &state.vault_key)
                        .map_err(ApiError::Local)?;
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
                            "{} stored for {}; wrapped for {wraps} approved device{}.",
                            credential.env_var,
                            profile.title(),
                            if wraps == 1 { "" } else { "s" }
                        ));
                        cx.emit(ScreenEvent::Refresh);
                        this.refresh_settings(cx);
                    }
                    Err(error) => this.credential_error = Some(error.message()),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /* Rendering ------------------------------------------------------- */

    fn decide_client_device(
        &mut self,
        device: VaultDeviceView,
        approve: bool,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        let id = device.id.clone();
        let name = device.name.clone();
        self.busy = Some(id.clone());
        self.error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                if approve {
                    client.approve_client_device(&id)
                } else {
                    client.reject_client_device(&id)
                }
            },
            move |this, result, cx| {
                this.busy = None;
                match result {
                    Ok(()) => {
                        this.note = Some(format!(
                            "{} client device {name}",
                            if approve { "Approved" } else { "Rejected" }
                        ));
                        this.refresh_settings(cx);
                        cx.emit(ScreenEvent::Refresh);
                    }
                    Err(error) => this.error = Some(error.message()),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn card(&self, device: &VaultDeviceView, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let state = RuntimeApprovalState::parse(&device.approval_state).unwrap_or_default();
        let tone = match state {
            RuntimeApprovalState::Approved => DotTone::Live,
            RuntimeApprovalState::Pending => DotTone::Warning,
            RuntimeApprovalState::Rejected | RuntimeApprovalState::Removed => DotTone::Idle,
        };
        let busy = self.busy.as_deref() == Some(device.id.as_str());
        let id = device.id.clone();
        let is_runtime = device.kind != "device";
        let runtime = is_runtime
            .then(|| self.runtimes.iter().find(|runtime| runtime.id == id).cloned())
            .flatten();
        let mut actions: Vec<AnyElement> = Vec::new();
        if state == RuntimeApprovalState::Pending || state == RuntimeApprovalState::Removed {
            let device_for_approve = device.clone();
            actions.push(
                Button::new(SharedString::from(format!("device-approve-{id}")), "Approve")
                    .primary()
                    .pending(busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(runtime) = device_for_approve
                            .kind
                            .ne("device")
                            .then(|| this.runtimes.iter().find(|row| row.id == device_for_approve.id).cloned())
                            .flatten()
                        {
                            this.decide(runtime, Action::Approve, cx);
                        } else {
                            this.decide_client_device(device_for_approve.clone(), true, cx);
                        }
                    }))
                    .into_any_element(),
            );
        }
        if state == RuntimeApprovalState::Pending {
            let device_for_reject = device.clone();
            actions.push(
                Button::new(SharedString::from(format!("device-reject-{id}")), "Reject")
                    .pending(busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(runtime) = device_for_reject
                            .kind
                            .ne("device")
                            .then(|| this.runtimes.iter().find(|row| row.id == device_for_reject.id).cloned())
                            .flatten()
                        {
                            this.decide(runtime, Action::Reject, cx);
                        } else {
                            this.decide_client_device(device_for_reject.clone(), false, cx);
                        }
                    }))
                    .into_any_element(),
            );
        }
        if state == RuntimeApprovalState::Approved {
            let device_for_revoke = device.clone();
            actions.push(
                Button::new(SharedString::from(format!("device-revoke-{id}")), "Revoke")
                    .danger()
                    .pending(busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.open_revoke(device_for_revoke.clone(), cx);
                    }))
                    .into_any_element(),
            );
        }

        let wrapped = device.wrapped;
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
                            .child(device.name.clone()),
                    )
                    .child(Tag::new(device_kind_label(device)))
                    .child(Tag::new(device_approval_label(device)))
                    .when(!device.online && is_runtime, |el| el.child(Tag::new("offline")))
                    .child(div().flex_1())
                    .children(actions),
            )
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.dim))
                    .child(device_detail(device, autopilot_shared::present::now_seconds())),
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
                    .child(mono(device_fingerprint(device).to_owned())),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(StatusDot::new(if wrapped {
                        DotTone::Live
                    } else if state == RuntimeApprovalState::Approved {
                        DotTone::Warning
                    } else {
                        DotTone::Idle
                    }))
                    .child(
                        div()
                            .text_size(text::small())
                            .text_color(color(if wrapped { base.dim } else { base.faint }))
                            .child(device_vault_label(device)),
                    ),
            )
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.dim))
                    .child(device_approval_line(
                        device,
                        autopilot_shared::present::now_seconds(),
                    )),
            );
        if let Some(notice) = runtime
            .as_ref()
            .and_then(runtime_key_changed_notice)
        {
            card = card.child(Banner::warning(notice));
        }
        card.into_any_element()
    }

    fn section(&self, title: &str, hint: Option<&str>, devices: &[VaultDeviceView], cx: &mut Context<Self>) -> AnyElement {
        if devices.is_empty() {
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
            .children(devices.iter().map(|device| self.card(device, cx)))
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
        if local && remote && !self.awaiting_restore {
            actions.push(
                Button::new("vault-rotate", "Rotate vault key")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_rotate(cx)))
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
                    .child(self.device_vault_summary()),
            )
            .child(hint_text(
                "The vault key is created here and kept in this device's secure store. The control plane receives only encrypted credentials and one sealed copy of the vault key per approved device.",
            ));
        if self.awaiting_restore {
            panel = panel.child(Banner::warning(
                "The control plane has a vault this device cannot open. Restore it with the recovery key before adding a credential; creating a new vault would orphan the stored ciphertext.",
            ));
        }
        if let Some(name) = self.revoked.clone() {
            let remaining = self
                .settings
                .as_ref()
                .map(|settings| {
                    settings
                        .devices
                        .iter()
                        .filter(|device| {
                            device.wrapped
                                && RuntimeApprovalState::parse(&device.approval_state)
                                    == Some(RuntimeApprovalState::Approved)
                        })
                        .count()
                })
                .unwrap_or(0);
            let credentials = self
                .settings
                .as_ref()
                .map(|settings| settings.credentials.len())
                .unwrap_or(0);
            panel = panel.child(
                Banner::warning(autopilot_shared::present::revoke_warning(&name))
                    .action(
                        Button::new("vault-rotate-after-revoke", "Rotate vault key")
                            .primary()
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.open_rotate(cx)
                            })),
                    )
                    .into_any_element(),
            );
            panel = panel.child(hint_text(autopilot_shared::present::rotate_vault_offer(
                remaining,
                credentials,
            )));
        }
        if let Some(note) = self.note.clone() {
            panel = panel.child(Banner::neutral(note));
        }
        panel.into_any_element()
    }

    fn device_vault_summary(&self) -> String {
        let Some(settings) = self.settings.as_ref() else {
            return vault_summary(&self.runtimes, self.vault.as_ref());
        };
        let approved = settings
            .devices
            .iter()
            .filter(|device| {
                RuntimeApprovalState::parse(&device.approval_state)
                    == Some(RuntimeApprovalState::Approved)
            })
            .count();
        let wrapped = settings
            .devices
            .iter()
            .filter(|device| device.wrapped)
            .count();
        format!(
            "Vault key wrapped for {wrapped} of {approved} approved device{}",
            if approved == 1 { "" } else { "s" }
        )
    }

    fn credentials_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let credentials = self
            .settings
            .as_ref()
            .map(|settings| settings.credentials.clone())
            .unwrap_or_default();
        let mut panel = Panel::new()
            .surface(autopilot_ui::Surface::Raised)
            .p(px(14.))
            .gap(px(10.))
            .child(section_head(
                "Credentials".to_owned(),
                Some("Write-only. Values are never rendered or read back."),
            ))
            .child(hint_text(WRITE_ONLY_HINT));
        if credentials.is_empty() {
            panel = panel.child(EmptyNote::new(
                "No credential is stored yet. Create or import a harness profile, then add its headless credential here.",
            ));
            return panel.into_any_element();
        }
        let profiles = credential_profiles(&self.harnesses);
        for credential in credentials {
            let profile = profiles
                .iter()
                .find(|profile| {
                    profile.spec.kind == credential.kind
                        && credential
                            .profiles
                            .iter()
                            .any(|ref_| ref_.id == profile.profile_id)
                })
                .cloned();
            let replace = profile.clone();
            let busy = self.credential_saving;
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
                                .child(credential.label.clone()),
                        )
                        .child(Tag::new(credential.harness_name.clone()))
                        .child(mono(credential.env_var.clone()))
                        .child(div().flex_1())
                        .when_some(replace, |el, profile| {
                            el.child(
                                Button::new(
                                    SharedString::from(format!("credential-replace-{}", credential.id)),
                                    "Replace value",
                                )
                                .primary()
                                .pending(busy)
                                .disabled(self.awaiting_restore)
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.open_credential(profile.clone(), window, cx);
                                })),
                            )
                        }),
                )
                .child(
                    div()
                        .text_size(text::small())
                        .text_color(color(base.dim))
                        .child(credential_profiles_line(&credential.profiles)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .text_size(text::small())
                        .text_color(color(base.faint))
                        .child(credential_used_line(
                            &credential,
                            autopilot_shared::present::now_seconds(),
                        ))
                        .child(credential_created_line(
                            &credential,
                            autopilot_shared::present::now_seconds(),
                        ))
                        .child(format!("kind {}", credential.kind)),
                );
            panel = panel.child(row);
        }
        panel.into_any_element()
    }

    fn credential_dialog(&self, profile: &CredentialProfile, cx: &mut Context<Self>) -> AnyElement {
        let spec: &CredentialSpec = profile.spec;
        let attached = profile.attached();
        let title = format!(
            "{} credential · {}",
            if attached { "Replace" } else { "Add" },
            profile.title()
        );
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
            .child(hint_text(replace_credential_hint(
                &profile.title(),
                spec.env_var,
            )))
            .child(hint_text(
                "The value is encrypted on this device with the vault key and only ciphertext is sent. It cannot be read back here.",
            ));
        if let Some(error) = self.credential_error.clone() {
            dialog = dialog.child(Banner::error(error));
        }
        let close = Button::new("credential-cancel", "Cancel")
            .disabled(saving)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close_credential(cx)));
        let save = Button::new(
            "credential-save",
            if attached { "Replace credential" } else { "Store credential" },
        )
        .primary()
        .pending(saving)
        .pending_label("Storing…")
        .disabled(!can_save)
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_credential(cx)));
        dialog
            .footer(div().flex().gap(px(8.)).child(close).child(save))
            .into_any_element()
    }

    fn revoke_dialog(&self, device: &VaultDeviceView, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.revoke_busy;
        let mut dialog = Dialog::new(
            "revoke-device-dialog",
            format!("Revoke {}?", device.name),
        )
        .on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.close_revoke(cx)))
        .child(Banner::warning(autopilot_shared::present::revoke_warning(
            &device.name,
        )))
        .child(hint_text(
            "The wrapped vault key is deleted now. A runtime is disconnected and receives no further leases. Rotating the vault key afterwards re-wraps it for the remaining devices.",
        ));
        if let Some(error) = self.revoke_error.clone() {
            dialog = dialog.child(Banner::error(error));
        }
        let close = Button::new("revoke-cancel", "Cancel")
            .disabled(busy)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close_revoke(cx)));
        let revoke = Button::new("revoke-confirm", "Revoke device")
            .danger()
            .pending(busy)
            .pending_label("Revoking…")
            .disabled(busy)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.confirm_revoke(cx)));
        dialog
            .footer(div().flex().gap(px(8.)).child(close).child(revoke))
            .into_any_element()
    }

    fn rotate_dialog(&self, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.rotate_busy;
        let credentials = self
            .settings
            .as_ref()
            .map(|settings| settings.credentials.len())
            .unwrap_or(0);
        let remaining = self
            .settings
            .as_ref()
            .map(|settings| {
                settings
                    .devices
                    .iter()
                    .filter(|device| {
                        device.wrapped
                            && RuntimeApprovalState::parse(&device.approval_state)
                                == Some(RuntimeApprovalState::Approved)
                    })
                    .count()
            })
            .unwrap_or(0);
        let mut dialog = Dialog::new("rotate-vault-dialog", "Rotate the vault key")
            .on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.close_rotate(cx)))
            .child(Banner::warning(
                "Every stored credential is decrypted and re-encrypted on this device. The new vault key is sealed to each remaining approved device and re-wrapped for your recovery key. Neither key nor plaintext is sent to the control plane.",
            ))
            .child(hint_text(autopilot_shared::present::rotate_vault_offer(
                remaining,
                credentials,
            )));
        if let Some(error) = self.rotate_error.clone() {
            dialog = dialog.child(Banner::error(error));
        }
        let close = Button::new("rotate-cancel", "Cancel")
            .disabled(busy)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close_rotate(cx)));
        let rotate = Button::new("rotate-confirm", "Rotate vault key")
            .primary()
            .pending(busy)
            .pending_label("Rotating…")
            .disabled(busy)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.rotate_vault(cx)));
        dialog
            .footer(div().flex().gap(px(8.)).child(close).child(rotate))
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

    fn audit_panel(&self, _cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let entries = self
            .settings
            .as_ref()
            .map(|settings| settings.audit.iter().take(40).cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        let mut panel = Panel::new()
            .surface(autopilot_ui::Surface::Raised)
            .p(px(14.))
            .gap(px(8.))
            .child(section_head(
                "Audit".to_owned(),
                Some("Approvals, revocations and rotations, newest first."),
            ));
        if entries.is_empty() {
            panel = panel.child(EmptyNote::new(
                "No vault action has been recorded yet. Approvals, revocations and rotations appear here with the actor and time.",
            ));
            return panel.into_any_element();
        }
        for entry in entries {
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(color(base.line_soft))
                    .bg(color(base.panel_2))
                    .child(
                        div()
                            .text_size(text::small())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(audit_action_label(&entry.action)),
                    )
                    .child(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.dim))
                            .child(audit_subject(&entry)),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.faint))
                            .child(audit_actor(&entry)),
                    ),
            );
        }
        panel.into_any_element()
    }

    fn dialogs(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if let Some(profile) = self.credential_form.as_ref() {
            out.push(self.credential_dialog(profile, cx));
        }
        if let Some(device) = self.revoke_form.as_ref() {
            out.push(self.revoke_dialog(device, cx));
        }
        if self.rotate_open {
            out.push(self.rotate_dialog(cx));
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

/// The approved devices with a key, treating `approved_now` as approved even
/// when the cached list still says pending (the approval request just
/// succeeded but the refreshed list has not arrived).
fn recipient_targets(
    runtimes: &[Runtime],
    client_devices: &[VaultDeviceView],
    approved_now: Option<&Runtime>,
) -> Result<Vec<RotationRecipient>, String> {
    let mut all = runtimes.to_vec();
    if let Some(runtime) = approved_now {
        let mut approved = runtime.clone();
        approved.approval_state = "approved".to_owned();
        match all.iter_mut().find(|row| row.id == runtime.id) {
            Some(row) => *row = approved,
            None => all.push(approved),
        }
    }
    let mut targets = Vec::new();
    for runtime in all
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
        targets.push(RotationRecipient {
            kind: "runtime".to_owned(),
            id: runtime.id.clone(),
            fingerprint: Some(fingerprint),
            public_key: public_key.to_owned(),
        });
    }
    for device in client_devices.iter().filter(|device| {
        device.kind == "device"
            && RuntimeApprovalState::parse(&device.approval_state) == Some(RuntimeApprovalState::Approved)
    }) {
        let (Some(public_key), Some(fingerprint)) = (
            device.public_key.as_deref().filter(|key| !key.is_empty()),
            device.fingerprint.as_deref().filter(|value| !value.is_empty()),
        ) else {
            continue;
        };
        targets.push(RotationRecipient {
            kind: "device".to_owned(),
            id: device.id.clone(),
            fingerprint: Some(fingerprint.to_owned()),
            public_key: public_key.to_owned(),
        });
    }
    Ok(targets)
}

fn seal_targets(vault_key: &str, targets: &[RotationRecipient]) -> Result<Vec<VaultRecipient>, String> {
    let mut recipients = Vec::with_capacity(targets.len());
    for target in targets {
        let envelope = seal_vault_key_for_recipient(vault_key, &target.public_key, None)?;
        recipients.push(VaultRecipient {
            kind: target.kind.clone(),
            id: target.id.clone(),
            fingerprint: target.fingerprint.clone(),
            envelope,
        });
    }
    Ok(recipients)
}

fn seal_recipients_with_approved(
    runtimes: &[Runtime],
    client_devices: &[VaultDeviceView],
    vault_key: &str,
    approved_now: Option<&Runtime>,
) -> Result<Vec<VaultRecipient>, String> {
    let targets = recipient_targets(runtimes, client_devices, approved_now)?;
    seal_targets(vault_key, &targets)
}

fn seal_recipients(
    runtimes: &[Runtime],
    client_devices: &[VaultDeviceView],
    vault_key: &str,
) -> Result<Vec<VaultRecipient>, String> {
    seal_recipients_with_approved(runtimes, client_devices, vault_key, None)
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

impl Render for SettingsScreen {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        let devices = self
            .settings
            .as_ref()
            .map(|settings| settings.devices.clone())
            .unwrap_or_default();
        let pending: Vec<VaultDeviceView> = devices
            .iter()
            .filter(|device| device.approval_state == "pending")
            .cloned()
            .collect();
        let approved: Vec<VaultDeviceView> = devices
            .iter()
            .filter(|device| device.approval_state == "approved")
            .cloned()
            .collect();
        let other: Vec<VaultDeviceView> = devices
            .iter()
            .filter(|device| device.approval_state != "pending" && device.approval_state != "approved")
            .cloned()
            .collect();
        let credentials = self
            .settings
            .as_ref()
            .map(|settings| settings.credentials.len())
            .unwrap_or(0);
        let refresh = Button::new("settings-refresh", "Refresh").on_click(
            cx.listener(|this, _: &ClickEvent, _, cx| {
                this.refresh(cx);
                this.refresh_settings(cx);
            }),
        );
        let sub = div().child(if self.vault_loading || self.loading {
            "Reading Settings…".to_owned()
        } else {
            format!(
                "{credentials} credential{} · {} approved device{} · {} awaiting approval",
                if credentials == 1 { "" } else { "s" },
                approved.len(),
                if approved.len() == 1 { "" } else { "s" },
                pending.len(),
            )
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(color(base.bg))
            .text_color(color(base.text))
            .child(header("Settings", sub, vec![refresh.into_any_element()], None))
            .child(
                div()
                    .id("settings-body")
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
                    .when_some(self.settings_error.clone(), |el, error| {
                        el.child(Banner::error(error))
                    })
                    .child(self.vault_panel(cx))
                    .child(self.credentials_panel(cx))
                    .child(self.section(
                        "Pending approval",
                        Some("These devices are connected but receive no leases and no vault key."),
                        &pending,
                        cx,
                    ))
                    .child(self.section(
                        "Approved devices",
                        Some("These devices may receive leases; the vault key is wrapped only for the approved key."),
                        &approved,
                        cx,
                    ))
                    .when(!other.is_empty(), |el| {
                        el.child(self.section("Not approved", None, &other, cx))
                    })
                    .when(devices.is_empty() && !self.vault_loading, |el| {
                        el.child(EmptyNote::new(
                            "No device has connected yet. Start a worker or open this settings screen on another Mac, then approve its fingerprint here.",
                        ))
                    })
                    .child(self.audit_panel(cx)),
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

    fn client_device(state: &str) -> VaultDeviceView {
        VaultDeviceView {
            kind: "device".into(),
            id: "cdev_1".into(),
            name: "Studio Mac".into(),
            host: None,
            os: Some("darwin".into()),
            arch: Some("arm64".into()),
            public_key: Some("x25519:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8".into()),
            fingerprint: Some("rtfp-1111-2222-3333-4444-5555".into()),
            approval_state: state.into(),
            approved_by: None,
            approved_at: None,
            removed_at: None,
            online: false,
            last_seen: None,
            created_at: "2026-01-01T00:00:00.000Z".into(),
            wrapped: state == "approved",
        }
    }

    #[test]
    fn recipients_are_only_the_approved_devices_with_keys() {
        let mut pending = runtime("pending");
        pending.id = "rt_pending".into();
        let mut no_key = runtime("approved");
        no_key.id = "rt_no_key".into();
        no_key.public_key = None;
        let recipients = seal_recipients(
            &[runtime("approved"), pending, no_key],
            &[client_device("approved"), client_device("pending")],
            "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
        )
        .unwrap();
        assert_eq!(recipients.len(), 2);
        assert_eq!(recipients[0].id, "rt_1");
        assert_eq!(recipients[0].kind, "runtime");
        assert!(recipients[0].fingerprint.is_some());
        assert_eq!(recipients[1].id, "cdev_1");
        assert_eq!(recipients[1].kind, "device");
    }

    #[test]
    fn a_just_approved_runtime_is_wrapped_without_waiting_for_the_refreshed_list() {
        let pending = runtime("pending");
        // The cached list still shows the old state; the approval request has
        // already succeeded.
        let recipients = seal_recipients_with_approved(
            std::slice::from_ref(&pending),
            &[],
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
