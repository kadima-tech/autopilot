use autopilot_kit::OtherTabs;
use autopilot_shared::layout::WorkspaceConfig;
use autopilot_shared::panel_sizes::{panels, Edge};
use autopilot_shared::stream::StreamMessage;
use autopilot_shared::open_work::{self, OpenWorkView};
use autopilot_kit::screen::{self, section_head, Coalesced, ScreenEvent};
use autopilot_shared::api::{
    command_outcome, AccountView, ApiClient, ApiError, ApiResult, AttachedDeviceView, DeviceView, Harness, MadeState, PhonePermission, PhoneState, Runtime,
};
use autopilot_shared::broker::{
    broker_unavailable_banner, vault_seal_banner, BrokerAccountView, BrokerSettingsView,
};
use autopilot_shared::client_identity;
use autopilot_shared::vendor_login::DevicePrompt;
use autopilot_shared::harness::{accounts_unreported, found_candidates, CONTROL_PLANE_OUTDATED};
use autopilot_shared::harness_credentials::{
    encrypt_harness_credential, prepare_vault_rotation, refresh_token_refusal, restore_vault_key,
    seal_vault_key_for_recipient, wrap_vault_key_for_recovery, CredentialSpec, CredentialToRotate,
    ComputerView, InstallableHarness, RotationRecipient, VaultDeviceView, VaultRecipient,
    VaultSettingsView, VaultView, REFRESH_TOKEN_REFUSAL,
    agent_limit_choices,
    pasted_secret,
};
use autopilot_shared::present::{
    audit_action_label, audit_actor, audit_subject, computer_detail, computer_roles_label,
    can_reset, computer_state_label, computer_unavailable_heading, computer_work_line, declared_facts, engine_problems, engines_line, measured_facts, made_device_line, phone_line, phone_needs_you, typed_fact, DECLARE_FACT_HINT, PHONE_HINT, COMPUTER_SIGN_IN_HEADING, credential_created_line, credential_profiles,
    credential_profiles_line, credential_used_line, device_approval_label, device_approval_line,
    device_detail, device_fingerprint, device_kind_label, device_vault_label,
    replace_credential_hint, runtime_key_changed_notice, vault_summary, CredentialProfile,
    WRITE_ONLY_HINT,
};
use autopilot_shared::harness_credentials::VaultRecipientKind;
use autopilot_shared::runtime_identity::RuntimeApprovalState;
use autopilot_shared::vault_store::{self, VaultState};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{
    hint_text, mono, Banner, Button, Dialog, DotTone, EmptyNote, Field, InputEvent, Panel, Select, StatusDot, Tag,
    TextInput,
};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, Entity, EventEmitter, Focusable,
    FontWeight, SharedString, Subscription, Window,
};
use std::time::Duration;
use zeroize::Zeroize;

/// How long the server may take to find a computer for a run that just changed.
const WORK_SETTLES: Duration = Duration::from_millis(1500);

pub struct SettingsScreen {
    client: ApiClient,
    runtimes: Vec<Runtime>,
    devices: Vec<DeviceView>,
    work: Vec<OpenWorkView>,
    work_read: Coalesced,
    templates: Entity<crate::templates::TemplatesPanel>,
    fact_input: Entity<TextInput>,
    declaring: Option<String>,
    harnesses: Vec<Harness>,
    loading: bool,
    error: Option<String>,
    note: Option<String>,
    busy: Option<String>,

    vault: Option<VaultView>,
    settings: Option<VaultSettingsView>,
    settings_error: Option<String>,
    local_vault: Option<VaultState>,
    vault_loading: bool,
    vault_error: Option<String>,
    awaiting_restore: bool,
    revoke_form: Option<RevokeTarget>,
    this_device_id: Option<String>,
    expanded_computers: std::collections::HashSet<String>,
    installing: Option<String>,
    revoke_busy: bool,
    revoke_error: Option<String>,
    revoked: Option<String>,
    rotate_open: bool,
    rotate_busy: bool,
    rotate_error: Option<String>,

    credential_form: Option<CredentialProfile>,
    credential_input: Entity<TextInput>,
    credential_error: Option<String>,
    credential_saving: bool,
    credential_signing_in: bool,

    recovery_open: bool,
    recovery_input: Entity<TextInput>,
    recovery_error: Option<String>,
    recovery_busy: bool,
    recovery_key_view: Option<String>,

    broker: Option<BrokerSettingsView>,
    broker_error: Option<String>,
    broker_busy: bool,
    broker_signing_in: bool,
    broker_form: Option<BrokerForm>,
    accounts: Vec<AccountView>,
    section: SettingsSection,
    sections: Vec<SettingsSection>,
    others: OtherTabs,
    voice: Entity<crate::voice::VoicePanel>,
    access: Entity<crate::access::AccessPanel>,
    install_jev: Entity<crate::jev::InstallJevPanel>,
    opened: Option<SettingsSection>,
    defaults_editor: Option<Entity<autopilot_kit::harness_editor::HarnessEditor>>,
    _defaults_events: Option<Subscription>,
    _voice_events: [Subscription; 3],
    add_account: Option<AddAccountForm>,
    add_account_busy: bool,
    add_account_signing_in: bool,
    add_account_error: Option<String>,
    device_prompt_inbox: std::sync::Arc<std::sync::Mutex<Option<DevicePrompt>>>,
    device_prompt: Option<DevicePrompt>,
    broker_name_input: Entity<TextInput>,
    broker_account_input: Entity<TextInput>,
    broker_plan_input: Entity<TextInput>,
    broker_token_input: Entity<TextInput>,

    _inputs: Vec<Subscription>,
}

#[derive(Clone)]
struct RevokeTarget {
    name: String,
    keys: Vec<VaultDeviceView>,
}

#[derive(Clone)]
struct AddAccountForm {
    harness_id: String,
    method_id: String,
}

#[derive(Clone)]
struct BrokerForm {
    harness_id: String,
    reconnect_id: Option<String>,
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
        let broker_name_input = cx.new(|cx| TextInput::new("Personal", cx));
        let broker_account_input = cx.new(|cx| TextInput::new("The vendor account id", cx));
        let broker_plan_input = cx.new(|cx| TextInput::new("plus, pro, business…", cx));
        let broker_token_input = cx.new(|cx| TextInput::new("Paste the refresh token", cx).secret());
        let fact_input = cx.new(|cx| TextInput::new("access.gcloud=my-project", cx));
        let inputs = vec![
            cx.subscribe(&fact_input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Submit { .. }) {
                    this.declare_fact(cx);
                }
            }),
            cx.observe(&fact_input, |_, _, cx| cx.notify()),
            cx.observe(&credential_input, |_, _, cx| cx.notify()),
            cx.observe(&recovery_input, |_, _, cx| cx.notify()),
            cx.observe(&broker_name_input, |_, _, cx| cx.notify()),
            cx.observe(&broker_account_input, |_, _, cx| cx.notify()),
            cx.observe(&broker_plan_input, |_, _, cx| cx.notify()),
            cx.observe(&broker_token_input, |_, _, cx| cx.notify()),
        ];
        let install_jev = {
            let client = client.clone();
            cx.new(|cx| crate::jev::InstallJevPanel::new(client, cx))
        };
        let voice = {
            let jev = install_jev.clone();
            cx.new(|cx| crate::voice::VoicePanel::new(jev, cx))
        };
        let access = {
            let client = client.clone();
            cx.new(|cx| crate::access::AccessPanel::new(client, cx))
        };
        let templates = {
            let client = client.clone();
            cx.new(|cx| crate::templates::TemplatesPanel::new(client, cx))
        };
        let voice_events = [
            cx.subscribe(&access, |_, _, event: &ScreenEvent, cx| cx.emit(event.clone())),
            cx.subscribe(&voice, |_, _, event: &ScreenEvent, cx| cx.emit(event.clone())),
            cx.subscribe(&voice, |this, _, open: &crate::voice::OpenSection, cx| this.show_section(open.0, cx)),
        ];
        let mut screen = Self {
            voice,
            access,
            install_jev,
            opened: None,
            _voice_events: voice_events,
            client,
            runtimes,
            devices: Vec::new(),
            work: Vec::new(),
            work_read: Coalesced::default(),
            templates,
            fact_input,
            declaring: None,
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
            this_device_id: None,
            expanded_computers: std::collections::HashSet::new(),
            installing: None,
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
            credential_signing_in: false,
            recovery_open: false,
            recovery_input,
            recovery_error: None,
            recovery_busy: false,
            recovery_key_view: None,
            broker: None,
            broker_error: None,
            broker_busy: false,
            broker_signing_in: false,
            broker_form: None,
            accounts: Vec::new(),
            section: SettingsSection::default(),
            sections: SettingsSection::ALL.to_vec(),
            others: OtherTabs::default(),
            defaults_editor: None,
            _defaults_events: None,
            add_account: None,
            add_account_busy: false,
            add_account_signing_in: false,
            add_account_error: None,
            device_prompt_inbox: Default::default(),
            device_prompt: None,
            broker_name_input,
            broker_account_input,
            broker_plan_input,
            broker_token_input,
            _inputs: inputs,
        };
        screen.refresh(cx);
        screen.refresh_settings(cx);
        screen.read_work(Duration::ZERO, cx);
        screen
    }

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
            if let Some(editor) = &self.defaults_editor {
                let list = harnesses.clone();
                editor.update(cx, |editor, cx| editor.set_harnesses(list, cx));
            }
            self.harnesses = harnesses;
            cx.notify();
        }
    }

    /// Reads the open work and the devices it is on, once for everything that changes meanwhile.
    fn read_work(&mut self, after: Duration, cx: &mut Context<Self>) {
        if !self.work_read.start() {
            return;
        }
        let read = move |client: ApiClient| {
            std::thread::sleep(after);
            Ok((client.open_work()?, client.devices()?))
        };
        screen::fetch(&self.client, cx, read, |this, result, cx| {
            if let Ok((work, devices)) = result {
                this.work = work;
                this.devices = devices;
            }
            if this.work_read.finish() {
                this.read_work(WORK_SETTLES, cx);
            }
        });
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
            |client| Ok((client.runtimes()?, client.devices().unwrap_or_default())),
            |this, result, cx| {
                this.loading = false;
                match result {
                    Ok((runtimes, devices)) => {
                        this.runtimes = runtimes;
                        this.devices = devices;
                        this.error = None;
                    }
                    Err(error) => this.error = Some(error.panel_message("runtimes")),
                }
                cx.notify();
            },
        );
    }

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
                let mut this_device_id = None;
                match client_identity::register_this_device(&client, store.as_ref()) {
                    Ok(device) => this_device_id = Some(device.id),
                    Err(error) => warning = Some(error),
                }
                let settings = client.vault_settings()?;
                let broker = client.broker_settings();
                let accounts = client.accounts().unwrap_or_default();
                Ok((settings, local, warning, broker, this_device_id, accounts))
            },
            |this, result, cx| {
                this.vault_loading = false;
                match result {
                    Ok((settings, local, warning, broker, this_device_id, accounts)) => {
                        this.accounts = accounts;
                        if this_device_id.is_some() {
                            this.this_device_id = this_device_id;
                        }
                        this.awaiting_restore = match (&settings.vault, &local) {
                            (Some(remote), Some(local)) => {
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
                        match broker {
                            Ok(broker) => {
                                this.broker = Some(broker);
                                this.broker_error = None;
                            }
                            Err(error) => this.broker_error = Some(error.message()),
                        }
                        this.vault_error = None;
                    }
                    Err(error) => this.settings_error = Some(error.message()),
                }
                cx.notify();
            },
        );
    }

    fn client_devices(&self) -> Vec<VaultDeviceView> {
        self.settings
            .as_ref()
            .map(|settings| {
                settings
                    .devices
                    .iter()
                    .filter(|device| device.kind == VaultRecipientKind::Device)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    fn recipient_targets(&self) -> Result<Vec<RotationRecipient>, String> {
        recipient_targets(&self.runtimes, &self.client_devices(), &[], &[])
    }

    fn open_revoke(&mut self, device: VaultDeviceView, cx: &mut Context<Self>) {
        self.revoke_form = Some(RevokeTarget {
            name: device.name.clone(),
            keys: vec![device],
        });
        self.revoke_error = None;
        cx.notify();
    }

    fn open_revoke_computer(&mut self, computer: &ComputerView, cx: &mut Context<Self>) {
        let keys: Vec<VaultDeviceView> = computer
            .keys
            .iter()
            .filter(|key| {
                Some(key.approval_state) != Some(RuntimeApprovalState::Removed)
            })
            .cloned()
            .collect();
        if keys.is_empty() {
            return;
        }
        self.revoke_form = Some(RevokeTarget {
            name: computer.name.clone(),
            keys,
        });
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

    fn confirm_revoke(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.revoke_form.clone() else {
            return;
        };
        if self.revoke_busy {
            return;
        }
        let name = target.name.clone();
        let keys = target.keys.clone();
        self.revoke_busy = true;
        self.revoke_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                for key in &keys {
                    if key.kind == VaultRecipientKind::Device {
                        client.remove_client_device(&key.id)?;
                    } else {
                        client.remove_runtime(&key.id)?;
                    }
                }
                Ok(())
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
        let targets = match self.recipient_targets() {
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
                    .map(|credential| CredentialToRotate::credential(&credential.id, &credential.ciphertext))
                    .collect();
                let broker_credentials: Vec<CredentialToRotate> = rotation
                    .broker_accounts
                    .iter()
                    .map(|account| CredentialToRotate::credential(&account.id, &account.ciphertext))
                    .collect();
                let access_credentials: Vec<CredentialToRotate> =
                    rotation.access_grants.iter().map(|g| CredentialToRotate::credential(&g.id, &g.ciphertext)).collect();
                let project_files: Vec<CredentialToRotate> =
                    rotation.project_files.iter().map(CredentialToRotate::project_file).collect();
                let prepared = prepare_vault_rotation(
                    &state.vault_key,
                    &state.recovery_key,
                    &credentials,
                    &broker_credentials,
                    &project_files,
                    &access_credentials,
                    &targets,
                )
                .map_err(ApiError::Local)?;
                let vault = client.rotate_vault(
                    &prepared.recovery_wrap,
                    &prepared.recipients,
                    &prepared.credentials,
                    &prepared.broker_accounts,
                    &prepared.project_files,
                    &prepared.access_grants,
                )?;
                let mut broker_sealed = false;
                if let Ok(broker) = client.broker_settings() {
                    if !broker.accounts.is_empty() {
                        if let Some(public_key) = broker.public_key.as_deref() {
                            let envelope = seal_vault_key_for_recipient(
                                &prepared.vault_key,
                                public_key,
                                None,
                            )
                            .map_err(ApiError::Local)?;
                            client.seal_broker_vault_key(&envelope)?;
                            broker_sealed = true;
                        }
                    }
                }
                let store = vault_store::default_store();
                let next = VaultState {
                    vault_key: prepared.vault_key.clone(),
                    recovery_key: state.recovery_key.clone(),
                };
                vault_store::persist_vault(store.as_ref(), &next).map_err(ApiError::Local)?;
                Ok((vault, next, credentials.len(), targets.len(), broker_sealed, broker_credentials.len(), project_files.len()))
            },
            move |this, result, cx| {
                this.rotate_busy = false;
                match result {
                    Ok((vault, next, credentials, devices, broker_sealed, broker_accounts, project_files)) => {
                        this.vault = Some(vault);
                        this.local_vault = Some(next);
                        this.rotate_open = false;
                        this.revoked = None;
                        this.note = Some(format!(
                            "Vault key rotated; {credentials} credential{}, {broker_accounts} subscription account{} and {project_files} project vault file{} re-encrypted, {devices} device{} re-wrapped{}. ",
                            if credentials == 1 { "" } else { "s" },
                            if broker_accounts == 1 { "" } else { "s" },
                            if project_files == 1 { "" } else { "s" },
                            if devices == 1 { "" } else { "s" },
                            if broker_sealed { "; vault key sealed to the broker" } else { "; broker accounts will need the vault key sealed again" },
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
                            this.rewrap_after_approval(vec![approved_runtime], Vec::new(), name.clone(), cx);
                        }
                        cx.emit(ScreenEvent::Refresh);
                    }
                    Err(error) => this.error = Some(error.message()),
                }
                cx.notify();
            },
        );
    }

    fn rewrap_after_approval(
        &mut self,
        approved: Vec<Runtime>,
        approved_devices: Vec<String>,
        name: String,
        cx: &mut Context<Self>,
    ) {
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
            &approved,
            &approved_devices,
        ) {
            Ok(recipients) => recipients,
            Err(error) => {
                self.vault_error = Some(error);
                cx.notify();
                return;
            }
        };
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
        if self.recovery_busy {
            return;
        }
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

    fn seal_broker_vault_key(&mut self, cx: &mut Context<Self>) {
        if self.broker_busy {
            return;
        }
        let Some(state) = self.local_vault.clone() else {
            self.broker_error = Some(
                "This device does not hold the vault key. Create or restore the vault first."
                    .to_owned(),
            );
            cx.notify();
            return;
        };
        let Some(public_key) = self
            .broker
            .as_ref()
            .and_then(|broker| broker.public_key.clone())
        else {
            self.broker_error = Some(
                "The control plane did not report a broker public key. Set AUTOPILOT_BROKER_SECRET_KEY in the API environment."
                    .to_owned(),
            );
            cx.notify();
            return;
        };
        self.broker_busy = true;
        self.broker_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                let envelope = seal_vault_key_for_recipient(&state.vault_key, &public_key, None)
                    .map_err(ApiError::Local)?;
                client.seal_broker_vault_key(&envelope)?;
                Ok(())
            },
            move |this, result, cx| {
                this.broker_busy = false;
                match result {
                    Ok(()) => {
                        this.note = Some(
                            "Vault key sealed to the credential broker; subscription runs can mint."
                                .to_owned(),
                        );
                        this.refresh_settings(cx);
                    }
                    Err(error) => this.broker_error = Some(error.message()),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn open_broker_form(
        &mut self,
        harness_id: &str,
        account: Option<&BrokerAccountView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.awaiting_restore || (self.vault.is_some() && self.local_vault.is_none()) {
            self.broker_error = Some(
                "Restore the vault with your recovery key before connecting a subscription account."
                    .to_owned(),
            );
            cx.notify();
            return;
        }
        self.broker_form = Some(BrokerForm {
            harness_id: harness_id.to_owned(),
            reconnect_id: account.map(|account| account.id.clone()),
        });
        self.broker_error = None;
        let name = account.map(|account| account.display_name.clone()).unwrap_or_default();
        let account_id = account.map(|account| account.account_id.clone()).unwrap_or_default();
        let plan = account
            .and_then(|account| account.plan_type.clone())
            .unwrap_or_default();
        self.broker_name_input.update(cx, |input, cx| input.set_text(&name, cx));
        self.broker_account_input.update(cx, |input, cx| input.set_text(&account_id, cx));
        self.broker_plan_input.update(cx, |input, cx| input.set_text(&plan, cx));
        self.broker_token_input.update(cx, |input, cx| input.clear(cx));
        window.focus(&self.broker_token_input.focus_handle(cx));
        cx.notify();
    }

    fn close_broker_form(&mut self, cx: &mut Context<Self>) {
        if self.broker_busy {
            return;
        }
        self.broker_form = None;
        self.broker_error = None;
        self.broker_token_input.update(cx, |input, cx| input.clear(cx));
        cx.notify();
    }

    fn save_broker_account(&mut self, cx: &mut Context<Self>) {
        if self.broker_busy {
            return;
        }
        let Some(form) = self.broker_form.clone() else {
            return;
        };
        let Some(state) = self.local_vault.clone() else {
            self.broker_error = Some(
                "This device does not hold the vault key. Restore it with your recovery key first."
                    .to_owned(),
            );
            cx.notify();
            return;
        };
        let display_name = self.broker_name_input.read(cx).text().trim().to_owned();
        let account_id = self.broker_account_input.read(cx).text().trim().to_owned();
        let plan = self.broker_plan_input.read(cx).text().trim().to_owned();
        let mut plaintext = pasted_secret(self.broker_token_input.read(cx).text());
        if plaintext.is_empty() {
            self.broker_error = Some("Paste the refresh token from the re-login first.".to_owned());
            cx.notify();
            return;
        }
        if account_id.is_empty() {
            self.broker_error = Some("Enter the vendor account id.".to_owned());
            plaintext.zeroize();
            cx.notify();
            return;
        }
        if let Some(refusal) = refresh_token_refusal(&plaintext) {
            self.broker_error = Some(refusal.to_owned());
            plaintext.zeroize();
            cx.notify();
            return;
        }
        let plan = if plan.is_empty() { None } else { Some(plan) };
        let reconnect_id = form.reconnect_id.clone();
        let harness_id = form.harness_id.clone();
        self.broker_busy = true;
        self.broker_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                let mut plaintext = plaintext;
                let outcome = store_broker_credential(
                    &client,
                    &state,
                    &harness_id,
                    reconnect_id.as_deref(),
                    &display_name,
                    &account_id,
                    plan.as_deref(),
                    None,
                    &plaintext,
                );
                plaintext.zeroize();
                outcome
            },
            move |this, result, cx| this.broker_saved(result, cx),
        );
        cx.notify();
    }

    fn sign_in_broker_account(&mut self, cx: &mut Context<Self>) {
        if self.broker_busy {
            return;
        }
        let Some(form) = self.broker_form.clone() else {
            return;
        };
        let Some(state) = self.local_vault.clone() else {
            self.broker_error = Some(
                "This device does not hold the vault key. Restore it with your recovery key first."
                    .to_owned(),
            );
            cx.notify();
            return;
        };
        let typed_name = self.broker_name_input.read(cx).text().trim().to_owned();
        let vendor = self.vendor_name(&form.harness_id);
        let Some((harness, method)) = self.harness_by_id(&form.harness_id).and_then(|harness| {
            let method = harness.definition.as_ref()?.broker_method()?.clone();
            Some((harness.clone(), method))
        }) else {
            self.broker_error = Some(format!("{vendor} declares no subscription sign-in."));
            cx.notify();
            return;
        };
        self.broker_busy = true;
        self.broker_error = None;
        self.broker_signing_in = true;
        let inbox = self.watch_device_prompt(cx);
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                let report = move |prompt: DevicePrompt| *inbox.lock().unwrap_or_else(|p| p.into_inner()) = Some(prompt);
                let login = autopilot_shared::vendor_login::sign_in_with(&harness, &method, &report).map_err(ApiError::Local)?;
                let display_name = if typed_name.is_empty() { login.label(&vendor) } else { typed_name };
                store_broker_credential(
                    &client,
                    &state,
                    &form.harness_id,
                    form.reconnect_id.as_deref(),
                    &display_name,
                    &login.account_id,
                    login.plan.as_deref(),
                    None,
                    &login.secret,
                )
            },
            move |this, result, cx| {
                this.broker_signing_in = false;
                this.broker_saved(result, cx)
            },
        );
        cx.notify();
    }

    fn broker_saved(&mut self, result: ApiResult<(BrokerAccountView, bool)>, cx: &mut Context<Self>) {
        self.broker_busy = false;
        match result {
            Ok((account, sealed)) => {
                self.broker_form = None;
                self.broker_token_input.update(cx, |input, cx| input.clear(cx));
                self.note = Some(format!(
                    "{} connected{}. Every approved computer can now run it; runs that choose subscription usage are labelled {}.",
                    account.title(),
                    if sealed { "; vault key sealed to the broker" } else { "" },
                    account.billing_label,
                ));
                self.refresh_settings(cx);
            }
            Err(error) => self.broker_error = Some(error.message()),
        }
        cx.notify();
    }

    fn revoke_broker(&mut self, id: String, cx: &mut Context<Self>) {
        if self.broker_busy {
            return;
        }
        self.broker_busy = true;
        self.broker_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.revoke_broker_account(&id),
            move |this, result, cx| {
                this.broker_busy = false;
                match result {
                    Ok(()) => {
                        this.note = Some(
                            "Subscription account revoked; its refresh-token lineage is gone."
                                .to_owned(),
                        );
                        this.refresh_settings(cx);
                    }
                    Err(error) => this.broker_error = Some(error.message()),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn record_broker_billing_evidence(&mut self, id: String, cx: &mut Context<Self>) {
        if self.broker_busy {
            return;
        }
        self.broker_busy = true;
        self.broker_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.record_broker_billing_evidence(&id),
            move |this, result, cx| {
                this.broker_busy = false;
                match result {
                    Ok(()) => {
                        this.note =
                            Some("Live billing test recorded for this harness.".to_owned());
                        this.refresh_settings(cx);
                    }
                    Err(error) => this.broker_error = Some(error.message()),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn accounts_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let mut panel = Panel::new()
            .surface(autopilot_ui::Surface::Raised)
            .p(px(14.))
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(section_head(
                        "Accounts".to_owned(),
                        Some("Every approved computer can use these. Add as many per harness as you like."),
                    ))
                    .child(div().flex_1())
                    .child(
                        Button::new("account-add", "Add account")
                            .primary()
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_add_account(window, cx))),
                    ),
            );
        if let Some(broker) = self.broker.as_ref() {
            if let Some(banner) = broker_unavailable_banner(broker) {
                panel = panel.child(Banner::error(banner));
            }
            if let Some(banner) = vault_seal_banner(broker) {
                panel = panel.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(Banner::warning(banner))
                        .child(
                            Button::new("broker-seal-vault", "Seal vault key to broker")
                                .primary()
                                .pending(self.broker_busy)
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.seal_broker_vault_key(cx))),
                        ),
                );
            }
        }
        if let Some(error) = self.broker_error.clone() {
            panel = panel.child(Banner::error(error));
        }
        if accounts_unreported(&self.harnesses) {
            panel = panel.child(Banner::warning(CONTROL_PLANE_OUTDATED));
        }
        if self.accounts.is_empty() {
            panel = panel.child(EmptyNote::new(
                "No accounts yet. A harness runs only on an account you add here, with a subscription or an API key.",
            ));
        }
        for account in &self.accounts {
            let billing = match (account.billing.as_deref(), account.kind.as_str()) {
                (Some("subscription"), _) => "Subscription",
                (Some("credits"), _) => "API credits",
                (_, "local") => "Not set up",
                _ => "No credential",
            };
            let tone = match account.status.as_str() {
                "ready" if account.kind == "local" => DotTone::Warning,
                "ready" => DotTone::Live,
                "needs_reconnect" | "no_credential" => DotTone::Warning,
                _ => DotTone::Idle,
            };
            let mut row = div()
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
                        .child(StatusDot::new(tone))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(account.name.clone()))
                        .child(Tag::new(account.harness_name.clone()))
                        .child(Tag::new(billing))
                        .when_some(account.method_label.clone(), |el, label| el.child(Tag::new(label)))
                        .when_some(account.plan.clone(), |el, plan| el.child(Tag::new(plan)))
                        .child(div().flex_1())
                        .children(self.account_actions(account, cx)),
                );
            if let Some(detail) = account.detail.clone() {
                row = row.child(div().text_size(text::small()).text_color(color(base.dim)).child(detail));
            }
            panel = panel.child(row);
        }
        panel.children(self.found_accounts(cx)).into_any_element()
    }

    fn found_accounts(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let base = theme().base;
        let candidates = found_candidates(&self.harnesses);
        if candidates.is_empty() {
            return None;
        }
        let rows = candidates.into_iter().enumerate().map(|(ix, candidate)| {
            let harness_id = candidate.harness_id.clone();
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(10.))
                .py(px(7.))
                .rounded(px(7.))
                .border_1()
                .border_color(color(base.line_soft))
                .child(StatusDot::new(DotTone::Idle))
                .child(div().child(candidate.title))
                .child(Tag::new(candidate.harness_name))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(text::small())
                        .text_color(color(base.dim))
                        .child(candidate.detail),
                )
                .child(
                    Button::new(SharedString::from(format!("account-set-up-{ix}")), "Set up").on_click(
                        cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.open_add_account_for(Some(harness_id.clone()), window, cx)
                        }),
                    ),
                )
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .pt(px(6.))
                .child(section_head(
                    "Found on your computers".to_owned(),
                    Some("These sign-ins exist on a computer but are not accounts, so nothing runs on them. Set one up to add it as an account every computer can use."),
                ))
                .children(rows)
                .into_any_element(),
        )
    }

    fn watch_device_prompt(&mut self, cx: &mut Context<Self>) -> std::sync::Arc<std::sync::Mutex<Option<DevicePrompt>>> {
        let inbox = std::sync::Arc::new(std::sync::Mutex::new(None));
        self.device_prompt_inbox = inbox.clone();
        self.device_prompt = None;
        let watched = inbox.clone();
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(std::time::Duration::from_millis(400)).await;
            let running = this.update(cx, |this, cx| {
                if !std::sync::Arc::ptr_eq(&this.device_prompt_inbox, &watched) {
                    return false;
                }
                let latest = watched.lock().unwrap_or_else(|p| p.into_inner()).clone();
                if latest.is_some() && latest != this.device_prompt {
                    if let Some(prompt) = latest.as_ref() {
                        cx.open_url(&prompt.url);
                    }
                    this.device_prompt = latest;
                    cx.notify();
                }
                let busy = this.add_account_busy || this.broker_busy;
                if !busy {
                    this.device_prompt = None;
                }
                busy
            });
            if !matches!(running, Ok(true)) {
                break;
            }
        })
        .detach();
        inbox
    }

    fn device_prompt_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prompt = self.device_prompt.clone()?;
        let text = match prompt.code.as_deref() {
            Some(code) => format!("Approve the sign-in in your browser and check it shows the code {code}. It was opened at {}.", prompt.url),
            None => format!("Approve the sign-in in your browser. It was opened at {}.", prompt.url),
        };
        let url = prompt.url.clone();
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(Banner::neutral(text))
                .child(
                    div().child(
                        Button::new("device-prompt-open", "Open the page again")
                            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.open_url(&url))),
                    ),
                )
                .into_any_element(),
        )
    }

    fn account_harnesses(&self) -> Vec<&Harness> {
        self.harnesses
            .iter()
            .filter(|harness| harness.definition.as_ref().is_some_and(|definition| !definition.credentials.is_empty()))
            .collect()
    }

    fn add_account_method(&self) -> Option<(Harness, autopilot_shared::harness::definition::CredentialMethod)> {
        let form = self.add_account.as_ref()?;
        let harness = self.harness_by_id(&form.harness_id)?.clone();
        let method = harness
            .definition
            .as_ref()?
            .credentials
            .iter()
            .find(|method| method.id == form.method_id)?
            .clone();
        Some((harness, method))
    }

    fn open_add_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_add_account_for(None, window, cx);
    }

    fn open_add_account_for(&mut self, harness_id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let offered = self.account_harnesses();
        let chosen = harness_id
            .and_then(|id| offered.iter().find(|harness| harness.id == id))
            .or_else(|| offered.first());
        let Some(harness) = chosen.map(|harness| (*harness).clone()) else {
            self.broker_error = Some("No harness that accepts accounts is installed on an online computer yet.".to_owned());
            cx.notify();
            return;
        };
        let method_id = harness
            .definition
            .as_ref()
            .and_then(|definition| definition.credentials.first())
            .map(|method| method.id.clone())
            .unwrap_or_default();
        self.add_account = Some(AddAccountForm { harness_id: harness.id.clone(), method_id });
        self.add_account_error = None;
        for input in [&self.broker_name_input, &self.broker_account_input, &self.broker_token_input] {
            input.update(cx, |input, cx| input.clear(cx));
        }
        window.focus(&self.broker_name_input.focus_handle(cx));
        cx.notify();
    }

    fn close_add_account(&mut self, cx: &mut Context<Self>) {
        if self.add_account_busy {
            return;
        }
        self.add_account = None;
        self.add_account_error = None;
        self.broker_token_input.update(cx, |input, cx| input.clear(cx));
        cx.notify();
    }

    fn choose_account_harness(&mut self, harness_id: String, cx: &mut Context<Self>) {
        let method_id = self
            .harness_by_id(&harness_id)
            .and_then(|harness| harness.definition.as_ref())
            .and_then(|definition| definition.credentials.first())
            .map(|method| method.id.clone())
            .unwrap_or_default();
        self.add_account = Some(AddAccountForm { harness_id, method_id });
        self.add_account_error = None;
        cx.notify();
    }

    fn choose_account_method(&mut self, method_id: String, cx: &mut Context<Self>) {
        if let Some(form) = self.add_account.as_mut() {
            form.method_id = method_id;
        }
        self.add_account_error = None;
        cx.notify();
    }

    fn submit_add_account(&mut self, sign_in: bool, cx: &mut Context<Self>) {
        if self.add_account_busy {
            return;
        }
        let Some((harness, method)) = self.add_account_method() else {
            return;
        };
        let broker = method.storage == "broker";
        if self.awaiting_restore || (self.vault.is_some() && self.local_vault.is_none()) {
            self.add_account_error =
                Some("This device does not hold the vault key. Restore it with your recovery key first.".to_owned());
            cx.notify();
            return;
        }
        let broker_state = self.local_vault.clone();
        if broker && broker_state.is_none() {
            self.add_account_error = Some(
                "Set up the credential vault first (Credential vault → Set up vault); subscriptions are stored in it."
                    .to_owned(),
            );
            cx.notify();
            return;
        }
        let typed_name = self.broker_name_input.read(cx).text().trim().to_owned();
        let typed_account = self.broker_account_input.read(cx).text().trim().to_owned();
        let mut typed_secret = pasted_secret(self.broker_token_input.read(cx).text());
        if !sign_in {
            let problem = if typed_secret.is_empty() {
                Some("Paste the value first, or sign in.".to_owned())
            } else if broker && typed_account.is_empty() {
                Some("Enter the vendor account id.".to_owned())
            } else if !broker {
                refresh_token_refusal(&typed_secret).map(str::to_owned)
            } else {
                None
            };
            if let Some(problem) = problem {
                typed_secret.zeroize();
                self.add_account_error = Some(problem);
                cx.notify();
                return;
            }
        }
        let vendor = harness.definition.as_ref().map(|definition| definition.short_name().to_owned()).unwrap_or_default();
        let taken: Vec<String> = harness.profiles.iter().map(|profile| profile.name.clone()).collect();
        let runtimes = self.runtimes.clone();
        let client_devices = self.client_devices();
        self.add_account_busy = true;
        self.add_account_signing_in = sign_in;
        self.add_account_error = None;
        let inbox = self.watch_device_prompt(cx);
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                let mut typed_secret = typed_secret;
                let report = move |prompt: DevicePrompt| *inbox.lock().unwrap_or_else(|p| p.into_inner()) = Some(prompt);
                let outcome = (|| {
                    let login = if sign_in {
                        Some(autopilot_shared::vendor_login::sign_in_with(&harness, &method, &report).map_err(ApiError::Local)?)
                    } else {
                        None
                    };
                    let secret = login.as_ref().map(|login| login.secret.as_str()).unwrap_or(&typed_secret);
                    let account_id = login
                        .as_ref()
                        .map(|login| login.account_id.clone())
                        .filter(|id| !id.is_empty())
                        .unwrap_or_else(|| typed_account.clone());
                    let plan = login.as_ref().and_then(|login| login.plan.clone());
                    let wanted = if !typed_name.is_empty() {
                        typed_name.clone()
                    } else if let Some(login) = login.as_ref() {
                        login.label(&vendor)
                    } else {
                        format!("{vendor} · {}", method.label)
                    };
                    let taken: Vec<&str> = taken.iter().map(String::as_str).collect();
                    let name = unique_account_name(&wanted, &taken);
                    let profile_id = client.create_harness_profile(&harness.id, &name)?;
                    let stored = if broker {
                        let state = broker_state.as_ref().expect("checked before the request");
                        store_broker_credential(
                            &client, state, &harness.id, None, &name, &account_id, plan.as_deref(), Some(&profile_id), secret,
                        )
                        .map(|_| ())
                    } else {
                        let kind = method.kind.clone().unwrap_or_default();
                        store_vault_credential(&client, &runtimes, &client_devices, &profile_id, &kind, secret).map(|_| ())
                    };
                    if let Err(error) = stored {
                        let _ = client.delete_harness_profile(&profile_id);
                        return Err(error);
                    }
                    Ok(name)
                })();
                typed_secret.zeroize();
                outcome
            },
            move |this, result, cx| {
                this.add_account_busy = false;
                this.add_account_signing_in = false;
                match result {
                    Ok(name) => {
                        this.add_account = None;
                        this.broker_token_input.update(cx, |input, cx| input.clear(cx));
                        this.note = Some(format!("{name} added. Every approved computer can use it."));
                        this.refresh_settings(cx);
                        cx.emit(ScreenEvent::Refresh);
                    }
                    Err(error) => this.add_account_error = Some(error.message()),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn add_account_dialog(&self, form: &AddAccountForm, cx: &mut Context<Self>) -> AnyElement {
        let harnesses = self.account_harnesses();
        let harness_ix = harnesses.iter().position(|harness| harness.id == form.harness_id).unwrap_or(0);
        let harness_ids: Vec<String> = harnesses.iter().map(|harness| harness.id.clone()).collect();
        let methods = harnesses
            .get(harness_ix)
            .and_then(|harness| harness.definition.as_ref())
            .map(|definition| definition.credentials.clone())
            .unwrap_or_default();
        let method_ix = methods.iter().position(|method| method.id == form.method_id).unwrap_or(0);
        let method = methods.get(method_ix).cloned();
        let method_ids: Vec<String> = methods.iter().map(|method| method.id.clone()).collect();
        let busy = self.add_account_busy;
        let broker = method.as_ref().is_some_and(|method| method.storage == "broker");
        let vendor = harnesses
            .get(harness_ix)
            .and_then(|harness| harness.definition.as_ref())
            .map(|definition| definition.short_name().to_owned())
            .unwrap_or_default();
        let mut dialog = Dialog::new("add-account-dialog", "Add account")
            .on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.close_add_account(cx)))
            .child(Field::new(
                "Harness",
                Select::new("add-account-harness")
                    .options(harnesses.iter().map(|harness| harness.name.clone()).collect::<Vec<String>>())
                    .selected(Some(harness_ix))
                    .disabled(busy)
                    .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                        if let Some(id) = harness_ids.get(*ix) {
                            this.choose_account_harness(id.clone(), cx);
                        }
                    })),
            ))
            .child(
                Field::new(
                    "Account type",
                    Select::new("add-account-method")
                        .options(
                            methods
                                .iter()
                                .map(|method| {
                                    format!(
                                        "{} · {}",
                                        method.label,
                                        if method.billing == "subscription" { "subscription" } else { "API credits" }
                                    )
                                })
                                .collect::<Vec<String>>(),
                        )
                        .selected(Some(method_ix))
                        .disabled(busy)
                        .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                            if let Some(id) = method_ids.get(*ix) {
                                this.choose_account_method(id.clone(), cx);
                            }
                        })),
                )
                .hint(method.as_ref().map(|method| method.description.clone()).unwrap_or_default()),
            )
            .child(Field::new("Name", self.broker_name_input.clone()).hint("Optional. Defaults to the account's email."));
        if method.as_ref().is_some_and(|method| method.sign_in.is_some()) {
            dialog = dialog.child(
                div().flex().items_center().gap(px(8.)).child(
                    Button::new("add-account-sign-in", format!("Sign in with {vendor}"))
                        .primary()
                        .pending(self.add_account_signing_in)
                        .pending_label("Waiting for the sign-in…")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.submit_add_account(true, cx))),
                ),
            );
            dialog = dialog.child(hint_text(
                "The sign-in is separate from this computer's own login, so neither ever invalidates the other.",
            ));
        }
        let paste_label = method
            .as_ref()
            .and_then(|method| method.field_label.clone())
            .unwrap_or_else(|| if broker { "Refresh token".to_owned() } else { "Key or token".to_owned() });
        dialog = dialog.child(Field::new(paste_label, self.broker_token_input.clone()).hint(
            method.as_ref().and_then(|method| method.help.clone()).unwrap_or_else(|| "Or paste the value.".to_owned()),
        ));
        if broker {
            dialog = dialog.child(Field::new("Vendor account id", self.broker_account_input.clone()));
        }
        if let Some(prompt) = self.device_prompt_banner(cx) {
            dialog = dialog.child(prompt);
        }
        if let Some(error) = self.add_account_error.clone() {
            dialog = dialog.child(Banner::error(error));
        }
        let close = Button::new("add-account-cancel", "Cancel")
            .disabled(busy)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close_add_account(cx)));
        let add = Button::new("add-account-save", "Add with pasted value")
            .pending(busy && !self.add_account_signing_in)
            .disabled(busy)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.submit_add_account(false, cx)));
        dialog.footer(div().flex().gap(px(8.)).child(close).child(add)).into_any_element()
    }

    fn account_actions(&self, account: &AccountView, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(id) = account.broker_account_id.clone() else {
            return Vec::new();
        };
        let busy = self.broker_busy;
        let mut out = Vec::new();
        let broker_account = self
            .broker
            .as_ref()
            .and_then(|broker| broker.accounts.iter().find(|row| row.id == id).cloned());
        let unproven = broker_account.as_ref().is_some_and(|row| !row.evidence_recorded() && row.status == "active");
        if account.status == "needs_reconnect" {
            let harness_id = account.harness_id.clone();
            let broker_account = broker_account.clone();
            out.push(
                Button::new(SharedString::from(format!("account-reconnect-{id}")), "Sign in again")
                    .primary()
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.open_broker_form(&harness_id, broker_account.as_ref(), window, cx)
                    }))
                    .into_any_element(),
            );
        }
        if unproven {
            let evidence_id = id.clone();
            out.push(
                Button::new(SharedString::from(format!("account-evidence-{id}")), "Record live billing test")
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.record_broker_billing_evidence(evidence_id.clone(), cx)
                    }))
                    .into_any_element(),
            );
        }
        if account.status != "revoked" {
            out.push(
                Button::new(SharedString::from(format!("account-revoke-{id}")), "Revoke")
                    .danger()
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.revoke_broker(id.clone(), cx)))
                    .into_any_element(),
            );
        }
        out
    }

    fn broker_dialog(&self, form: &BrokerForm, cx: &mut Context<Self>) -> AnyElement {
        let name = self.vendor_name(&form.harness_id);
        let title = if form.reconnect_id.is_some() {
            format!("Reconnect {name} subscription")
        } else {
            format!("Connect {name} subscription")
        };
        let saving = self.broker_busy;
        let can_save = !self.broker_token_input.read(cx).text().trim().is_empty()
            && !self.broker_account_input.read(cx).text().trim().is_empty()
            && !saving;
        let mut dialog = Dialog::new("broker-dialog", title)
            .on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.close_broker_form(cx)))
            .child(Banner::neutral(format!(
                "Sign in with {name} in your browser. Autopilot keeps this sign-in separate from {name} on this Mac, encrypts it here, and every approved computer can then use the account."
            )))
            .child(Field::new("Account label", self.broker_name_input.clone()).hint(
                "Optional. Defaults to the account's email.",
            ))
            .child(
                div().flex().gap(px(8.)).child(
                    Button::new("broker-sign-in", format!("Sign in with {name}"))
                        .primary()
                        .pending(self.broker_signing_in)
                        .pending_label("Waiting for the browser…")
                        .disabled(saving)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.sign_in_broker_account(cx))),
                ),
            )
            .child(hint_text("Or paste a refresh token from a separate sign-in:"))
            .child(Field::new("Vendor account id", self.broker_account_input.clone()).hint(
                "The ChatGPT account id for Codex, or the xAI account id for Grok.",
            ))
            .child(Field::new("Plan (optional)", self.broker_plan_input.clone()))
            .child(
                Field::new("Refresh token", self.broker_token_input.clone()).hint(
                    "Sign in with the vendor CLI on this machine, then paste the refresh token here. Never paste it into chat or a file.",
                ),
            )
            .child(hint_text(
                "Moving to API credits after a failed refresh is a separate, explicit choice. This account will not fall back on its own.",
            ));
        if let Some(prompt) = self.device_prompt_banner(cx) {
            dialog = dialog.child(prompt);
        }
        if let Some(error) = self.broker_error.clone() {
            dialog = dialog.child(Banner::error(error));
        }
        let close = Button::new("broker-cancel", "Cancel")
            .disabled(saving)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close_broker_form(cx)));
        let save = Button::new(
            "broker-save",
            if form.reconnect_id.is_some() { "Reconnect with token" } else { "Connect with token" },
        )
        .pending(saving)
        .pending_label("Saving…")
        .disabled(!can_save)
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_broker_account(cx)));
        dialog
            .footer(div().flex().gap(px(8.)).child(close).child(save))
            .into_any_element()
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
        if self.credential_saving {
            return;
        }
        self.credential_form = None;
        self.credential_error = None;
        self.credential_input.update(cx, |input, cx| input.clear(cx));
        cx.notify();
    }

    fn vendor_name(&self, harness_id: &str) -> String {
        self.harness_by_id(harness_id)
            .and_then(|harness| harness.definition.as_ref().map(|definition| definition.short_name().to_owned()))
            .unwrap_or_else(|| harness_id.to_owned())
    }

    fn harness_by_id(&self, harness_id: &str) -> Option<&Harness> {
        self.harnesses.iter().find(|harness| harness.id == harness_id)
    }

    fn sign_in_credential(&mut self, cx: &mut Context<Self>) {
        if self.credential_signing_in || self.credential_saving {
            return;
        }
        let Some(profile) = self.credential_form.clone() else {
            return;
        };
        let Some((harness, method)) = self.harness_by_id(&profile.harness_id).and_then(|harness| {
            let method = harness.definition.as_ref()?.vault_method()?.clone();
            Some((harness.clone(), method))
        }) else {
            return;
        };
        self.credential_signing_in = true;
        self.credential_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |_client| autopilot_shared::vendor_login::sign_in(&harness, &method).map_err(ApiError::Local),
            move |this, result, cx| {
                this.credential_signing_in = false;
                match result {
                    Ok(login) => {
                        this.credential_input.update(cx, |input, cx| input.set_text(&login.secret, cx));
                        drop(login);
                        this.save_credential(cx);
                    }
                    Err(error) => this.credential_error = Some(error.message()),
                }
                cx.notify();
            },
        );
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
                let outcome = store_vault_credential(&client, &runtimes, &client_devices, &profile_id, &kind, &plaintext);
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
        let state = device.approval_state;
        let tone = match state {
            RuntimeApprovalState::Approved => DotTone::Live,
            RuntimeApprovalState::Pending => DotTone::Warning,
            RuntimeApprovalState::Rejected | RuntimeApprovalState::Removed => DotTone::Idle,
        };
        let busy = self.busy.as_deref() == Some(device.id.as_str());
        let id = device.id.clone();
        let is_runtime = device.kind != VaultRecipientKind::Device;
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
                            .ne(&VaultRecipientKind::Device)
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
                            .ne(&VaultRecipientKind::Device)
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

    fn decide_computer(&mut self, computer: ComputerView, approve: bool, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let keys: Vec<VaultDeviceView> = computer
            .keys
            .iter()
            .filter(|key| {
                let state = key.approval_state;
                if approve {
                    state != RuntimeApprovalState::Approved
                } else {
                    state == RuntimeApprovalState::Pending
                }
            })
            .cloned()
            .collect();
        if keys.is_empty() {
            return;
        }
        let approved_runtimes: Vec<Runtime> = keys
            .iter()
            .filter(|key| key.kind != VaultRecipientKind::Device)
            .filter_map(|key| self.runtimes.iter().find(|runtime| runtime.id == key.id).cloned())
            .collect();
        let approved_devices: Vec<String> = keys
            .iter()
            .filter(|key| key.kind == VaultRecipientKind::Device)
            .map(|key| key.id.clone())
            .collect();
        let name = computer.name.clone();
        self.busy = Some(computer.id.clone());
        self.error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                for key in &keys {
                    match (key.kind == VaultRecipientKind::Device, approve) {
                        (true, true) => client.approve_client_device(&key.id)?,
                        (true, false) => client.reject_client_device(&key.id)?,
                        (false, true) => Action::Approve.request(&client, &key.id)?,
                        (false, false) => Action::Reject.request(&client, &key.id)?,
                    }
                }
                Ok(())
            },
            move |this, result, cx| {
                this.busy = None;
                match result {
                    Ok(()) => {
                        this.note = Some(format!(
                            "{} {name}",
                            if approve { "Approved" } else { "Rejected" }
                        ));
                        this.refresh(cx);
                        this.refresh_settings(cx);
                        if approve {
                            this.rewrap_after_approval(approved_runtimes, approved_devices, name.clone(), cx);
                        }
                        cx.emit(ScreenEvent::Refresh);
                    }
                    Err(error) => this.error = Some(error.message()),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn set_agent_limit(&mut self, runtime_id: String, limit: Option<i64>, cx: &mut Context<Self>) {
        self.error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.set_runtime_limit(&runtime_id, limit),
            |this, result, cx| {
                match result {
                    Ok(()) => this.refresh(cx),
                    Err(error) => this.error = Some(error.panel_message("The limit could not be saved")),
                }
                cx.notify();
            },
        );
    }

    fn change_facts(&mut self, change: impl FnOnce(ApiClient) -> ApiResult<()> + Send + 'static, cx: &mut Context<Self>) {
        self.error = None;
        screen::fetch(&self.client, cx, change, |this, result, cx| {
            match result {
                Ok(()) => {
                    this.declaring = None;
                    this.fact_input.update(cx, |input, cx| input.clear(cx));
                    this.refresh(cx);
                }
                Err(error) => this.error = Some(error.message()),
            }
            cx.notify();
        });
    }

    fn declare_fact(&mut self, cx: &mut Context<Self>) {
        let Some(device_id) = self.declaring.clone() else { return };
        let (key, value) = typed_fact(self.fact_input.read(cx).text());
        if !key.is_empty() {
            self.change_facts(move |client| client.declare_fact(&device_id, &key, value.as_deref()), cx);
        }
    }

    fn open_declare(&mut self, device_id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.declaring = Some(device_id);
        self.fact_input.update(cx, |input, cx| input.clear(cx));
        window.focus(&self.fact_input.focus_handle(cx));
        cx.notify();
    }

    fn device_facts(&self, device: &DeviceView, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let id = device.id.clone();
        let label = |text: &'static str| div().text_size(text::small()).text_color(color(base.faint)).child(text);
        let row = || div().flex().flex_wrap().items_center().gap(px(6.));
        let declare = if self.declaring.as_deref() == Some(id.as_str()) {
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(div().w(px(260.)).child(self.fact_input.clone()))
                        .child(
                            Button::new(SharedString::from(format!("fact-add-{id}")), "Add")
                                .primary()
                                .disabled(self.fact_input.read(cx).text().trim().is_empty())
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.declare_fact(cx))),
                        )
                        .child(Button::new(SharedString::from(format!("fact-cancel-{id}")), "Cancel").on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.declaring = None;
                                cx.notify();
                            },
                        ))),
                )
                .child(hint_text(DECLARE_FACT_HINT))
                .into_any_element()
        } else {
            let target = id.clone();
            Button::new(SharedString::from(format!("fact-declare-{id}")), "Declare…")
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.open_declare(target.clone(), window, cx)))
                .into_any_element()
        };
        let declared = declared_facts(device);
        let measured = measured_facts(device);
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(label("Measured on this computer"))
            .child(if measured.is_empty() {
                label("Nothing yet: it is measured when its worker connects.").into_any_element()
            } else {
                row().children(measured.into_iter().map(Tag::new)).into_any_element()
            })
            .child(label("Declared by you"))
            .child(
                row()
                    .children(declared.into_iter().map(|(key, shown)| {
                        let device_id = id.clone();
                        Button::new(SharedString::from(format!("fact-remove-{id}-{key}")), format!("{shown} ×")).on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                let (device_id, key) = (device_id.clone(), key.clone());
                                this.change_facts(move |client| client.retract_fact(&device_id, &key), cx)
                            },
                        ))
                    }))
                    .child(declare),
            )
            .into_any_element()
    }

    fn permit_phone(&mut self, phone_id: String, allowed: PhonePermission, cx: &mut Context<Self>) {
        self.change_facts(move |client| client.permit_phone(&phone_id, allowed), cx);
    }

    fn phone_row(&self, phone: &AttachedDeviceView, now: i64, cx: &mut Context<Self>) -> AnyElement {
        let tone = match (phone.state, phone.allowed) {
            (PhoneState::Absent | PhoneState::Making | PhoneState::Removing, _) | (_, PhonePermission::No) => DotTone::Idle,
            (PhoneState::Ready, PhonePermission::Yes) => DotTone::Live,
            _ => DotTone::Warning,
        };
        let answer = |key: &str, label: &'static str, allowed: PhonePermission| {
            let id = phone.id.clone();
            Button::new(SharedString::from(format!("phone-{key}-{}", phone.id)), label)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.permit_phone(id.clone(), allowed, cx)))
        };
        let reset = || {
            let id = phone.id.clone();
            Button::new(SharedString::from(format!("phone-reset-{}", phone.id)), "Reset").on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let id = id.clone();
                this.change_facts(move |client| client.reset_phone(&id), cx)
            }))
        };
        let buttons = match phone.allowed {
            _ if can_reset(phone) => vec![reset()],
            _ if !phone.physical => Vec::new(),
            PhonePermission::Ask => vec![answer("yes", "Let agents use it", PhonePermission::Yes).primary(), answer("no", "Not this phone", PhonePermission::No)],
            PhonePermission::Yes => vec![answer("no", "Stop agents using it", PhonePermission::No)],
            PhonePermission::No => vec![answer("yes", "Let agents use it", PhonePermission::Yes)],
        };
        let hint = (phone.allowed == PhonePermission::Ask).then(|| hint_text(PHONE_HINT).into_any_element());
        device_row(tone, phone.title(), phone_line(phone, now), hint).children(buttons).into_any_element()
    }

    fn computer_worker(&self, computer: &ComputerView) -> Option<&Runtime> {
        self.runtimes
            .iter()
            .find(|runtime| computer.keys.iter().any(|key| key.id == runtime.id))
    }

    fn install_harness(&mut self, harness: InstallableHarness, cx: &mut Context<Self>) {
        if self.installing.is_some() {
            return;
        }
        self.installing = Some(format!("{}:{}", harness.runtime_id, harness.harness_id));
        self.error = None;
        let runtime_id = harness.runtime_id.clone();
        let harness_id = harness.harness_id.clone();
        let name = harness.name.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.install_harness(&runtime_id, &harness_id),
            move |this, result, cx| {
                this.installing = None;
                match command_outcome(result, &format!("Installing {name} failed.")) {
                    Ok(result) => {
                        this.note = Some(
                            result
                                .as_ref()
                                .and_then(|value| value.get("message"))
                                .and_then(|value| value.as_str())
                                .map(str::to_owned)
                                .unwrap_or_else(|| format!("Installed {name}.")),
                        );
                        this.refresh(cx);
                        this.refresh_settings(cx);
                        cx.emit(ScreenEvent::Refresh);
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn toggle_computer(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.expanded_computers.remove(&id) {
            self.expanded_computers.insert(id);
        }
        cx.notify();
    }

    fn computer_card(&self, computer: &ComputerView, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let state = computer.approval_state;
        let tone = match state {
            RuntimeApprovalState::Pending => DotTone::Warning,
            RuntimeApprovalState::Approved if computer.online => DotTone::Live,
            _ => DotTone::Idle,
        };
        let busy = self.busy.as_deref() == Some(computer.id.as_str());
        let this_computer = self
            .this_device_id
            .as_deref()
            .is_some_and(|id| computer.keys.iter().any(|key| key.id == id));
        let id = computer.id.clone();
        let mut actions: Vec<AnyElement> = Vec::new();
        match state {
            RuntimeApprovalState::Pending => {
                let approve = computer.clone();
                actions.push(
                    Button::new(SharedString::from(format!("computer-approve-{id}")), "Approve")
                        .primary()
                        .pending(busy)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.decide_computer(approve.clone(), true, cx)
                        }))
                        .into_any_element(),
                );
                let reject = computer.clone();
                actions.push(
                    Button::new(SharedString::from(format!("computer-reject-{id}")), "Reject")
                        .pending(busy)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.decide_computer(reject.clone(), false, cx)
                        }))
                        .into_any_element(),
                );
            }
            RuntimeApprovalState::Approved => {
                let remove = computer.clone();
                actions.push(
                    Button::new(SharedString::from(format!("computer-remove-{id}")), "Remove")
                        .danger()
                        .pending(busy)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.open_revoke_computer(&remove, cx)
                        }))
                        .into_any_element(),
                );
            }
            RuntimeApprovalState::Rejected | RuntimeApprovalState::Removed => {
                let approve = computer.clone();
                actions.push(
                    Button::new(SharedString::from(format!("computer-reapprove-{id}")), "Approve")
                        .pending(busy)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.decide_computer(approve.clone(), true, cx)
                        }))
                        .into_any_element(),
                );
            }
        }
        let expanded = self.expanded_computers.contains(&computer.id);
        let toggle_id = computer.id.clone();
        let details = Button::new(
            SharedString::from(format!("computer-details-{id}")),
            if expanded { "Hide details" } else { "Details" },
        )
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.toggle_computer(toggle_id.clone(), cx)
        }));
        let now = autopilot_shared::present::now_seconds();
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
                            .child(computer.name.clone()),
                    )
                    .child(Tag::new(computer_roles_label(computer)))
                    .when(this_computer, |el| el.child(Tag::new("This computer")))
                    .when_some(computer_state_label(computer), |el, label| el.child(Tag::new(label)))
                    .child(div().flex_1())
                    .children(actions)
                    .child(details),
            )
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.dim))
                    .child(computer_work_line(computer)),
            )
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .child(computer_detail(computer, now)),
            );
        let own: Vec<&DeviceView> = self.devices.iter().filter(|device| computer.keys.iter().any(|key| key.id == device.id)).collect();
        card = card.children(own.iter().filter_map(|device| engines_line(device)).map(hint_text));
        let ids: Vec<&str> = own.iter().map(|device| device.id.as_str()).collect();
        card = card.children(open_work::on(&self.work, &ids).into_iter().map(|work| self.work_row(work, DotTone::Live, cx)).collect::<Vec<_>>());
        if let Some(worker) = self.computer_worker(computer) {
            let (labels, values, selected) = agent_limit_choices(worker.max_concurrent_setting, worker.max_concurrent);
            let runtime_id = worker.id.clone();
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.dim))
                            .child(format!("Agents at once · {} running", worker.active_runs)),
                    )
                    .child(
                        div().w(px(130.)).child(
                            Select::new(SharedString::from(format!("computer-limit-{id}")))
                                .compact()
                                .options(labels)
                                .selected(Some(selected))
                                .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                                    if let Some(limit) = values.get(*ix) {
                                        this.set_agent_limit(runtime_id.clone(), *limit, cx);
                                    }
                                })),
                        ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(text::small())
                            .text_color(color(base.faint))
                            .child("Runs, PM turns and design stages together, across every harness and account."),
                    ),
            );
            card = card.child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .child(autopilot_shared::present::worker_version_line(&worker.capabilities)),
            );
        }
        if !computer.installable.is_empty() && state == RuntimeApprovalState::Approved && computer.online {
            let installing = self.installing.clone();
            card = card.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.faint))
                            .child("Not installed here:"),
                    )
                    .children(computer.installable.iter().map(|harness| {
                        let key = format!("{}:{}", harness.runtime_id, harness.harness_id);
                        let busy = installing.as_deref() == Some(key.as_str());
                        let target = harness.clone();
                        Button::new(SharedString::from(format!("computer-install-{key}")), format!("Install {}", harness.name))
                            .pending(busy)
                            .pending_label("Installing…")
                            .disabled(installing.is_some() && !busy)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.install_harness(target.clone(), cx)
                            }))
                            .into_any_element()
                    })),
            );
        }
        if !computer.sign_in.is_empty() && state == RuntimeApprovalState::Approved {
            card = card.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.faint))
                            .child(COMPUTER_SIGN_IN_HEADING),
                    )
                    .children(computer.sign_in.iter().map(|harness| {
                        let key = format!("{}:{}", harness.runtime_id, harness.harness_id);
                        let harness_id = harness.harness_id.clone();
                        Button::new(SharedString::from(format!("computer-sign-in-{key}")), format!("Sign in {}…", harness.name))
                            .primary()
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.open_add_account_for(Some(harness_id.clone()), window, cx)
                            }))
                            .into_any_element()
                    })),
            );
        }
        if let Some(heading) = computer_unavailable_heading(computer) {
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.faint))
                            .child(heading),
                    )
                    .children(computer.unavailable.iter().map(|limit| {
                        div()
                            .text_size(text::small())
                            .text_color(color(base.dim))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(limit.feature.clone()),
                            )
                            .child(div().text_color(color(base.faint)).child(limit.reason.clone()))
                    })),
            );
        }
        let phones: Vec<&AttachedDeviceView> = own.iter().flat_map(|device| &device.attached).collect();
        card = card.children(phones.into_iter().map(|phone| self.phone_row(phone, now, cx)).collect::<Vec<_>>());
        let made = self.devices.iter().filter_map(|device| Some((device, device.made.as_ref()?)));
        let made = made.filter(|(_, made)| made.state != MadeState::Gone && computer.keys.iter().any(|key| key.id == made.made_by));
        card = card.children(made.map(|(device, made)| {
            let tone = if made.state == MadeState::Ready && made.awake && device.online { DotTone::Live } else { DotTone::Idle };
            let moved = open_work::on(&self.work, &[&device.id]).into_iter().find_map(|work| work.moved.as_ref());
            let line = [Some(made_device_line(made, device.online)), moved.map(open_work::moved_line)].into_iter().flatten().collect::<Vec<_>>().join(" ");
            device_row(tone, device.name.clone(), line, None)
        }).collect::<Vec<_>>());
        if expanded {
            card = card.children(own.iter().flat_map(|device| engine_problems(device)).map(hint_text));
            card = card.children(own.iter().map(|device| self.device_facts(device, cx)).collect::<Vec<_>>());
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .pt(px(4.))
                    .children(computer.keys.iter().map(|key| self.card(key, cx))),
            );
        }
        card.into_any_element()
    }

    fn work_row(&self, work: &OpenWorkView, tone: DotTone, cx: &mut Context<Self>) -> AnyElement {
        let id = work.workstream_id.clone();
        let open = Button::new(SharedString::from(format!("work-open-{}", work.run_id)), "Open")
            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.emit(ScreenEvent::OpenWorkstream(id.clone()))));
        device_row(tone, work.title.clone(), open_work::line(work, &self.harnesses), None).child(open).into_any_element()
    }

    fn waiting_section(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let rows: Vec<AnyElement> = open_work::waiting(&self.work).map(|work| self.work_row(work, DotTone::Warning, cx)).collect();
        (!rows.is_empty()).then(|| {
            let panel = Panel::new().surface(autopilot_ui::Surface::Raised).p(px(14.)).gap(px(10.)).children(rows);
            div().flex().flex_col().gap(px(8.)).pb(px(10.)).child(section_head("Waiting for a computer", None)).child(panel).into_any_element()
        })
    }

    fn computers_section(&self, computers: &[ComputerView], cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(self.waiting_section(cx))
            .child(section_head(
                "Computers".to_owned(),
                Some("Each computer that runs the app or takes work. Approve a computer before it can take work or use stored credentials."),
            ))
            .children(computers.iter().map(|computer| self.computer_card(computer, cx)))
            .child(div().pt(px(10.)).child(self.templates.clone()))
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
                                && Some(device.approval_state)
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
                Some(device.approval_state)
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
        let spec: &CredentialSpec = &profile.spec;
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
            .when(spec.sign_in.is_some(), |dialog| {
                let vendor = self.vendor_name(&profile.harness_id);
                dialog.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            Button::new("credential-sign-in", format!("Sign in with {vendor}"))
                                .primary()
                                .pending(self.credential_signing_in)
                                .pending_label("Waiting for the sign-in…")
                                .disabled(saving)
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.sign_in_credential(cx))),
                        )
                        .child(hint_text("Or paste the value below.")),
                )
            })
            .child(Field::new(spec.label.clone(), self.credential_input.clone()).hint(spec.help.clone()))
            .child(Banner::warning(REFRESH_TOKEN_REFUSAL))
            .child(hint_text(replace_credential_hint(
                &profile.title(),
                &spec.env_var,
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

    fn revoke_dialog(&self, target: &RevokeTarget, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.revoke_busy;
        let mut dialog = Dialog::new(
            "revoke-device-dialog",
            format!("Remove {}?", target.name),
        )
        .on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.close_revoke(cx)))
        .child(Banner::warning(autopilot_shared::present::revoke_warning(
            &target.name,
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
        let revoke = Button::new("revoke-confirm", "Remove")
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
                            && Some(device.approval_state)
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
        if let Some(form) = self.broker_form.as_ref() {
            out.push(self.broker_dialog(form, cx));
        }
        if let Some(form) = self.add_account.as_ref() {
            out.push(self.add_account_dialog(form, cx));
        }
        if let Some(target) = self.revoke_form.as_ref() {
            out.push(self.revoke_dialog(target, cx));
        }
        out.extend(self.templates.update(cx, |templates, cx| templates.dialog(cx)));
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

fn store_vault_credential(
    client: &ApiClient,
    runtimes: &[Runtime],
    client_devices: &[VaultDeviceView],
    profile_id: &str,
    kind: &str,
    plaintext: &str,
) -> ApiResult<(VaultView, autopilot_shared::harness_credentials::HarnessCredentialSummary, VaultState, usize)> {
    let store = vault_store::default_store();
    let state = vault_store::ensure_vault(store.as_ref()).map_err(ApiError::Local)?;
    let recipients = seal_recipients(runtimes, client_devices, &state.vault_key).map_err(ApiError::Local)?;
    let recovery =
        wrap_vault_key_for_recovery(&state.vault_key, &state.recovery_key, None, None).map_err(ApiError::Local)?;
    let vault = client.save_vault(&recovery, &recipients)?;
    let ciphertext = encrypt_harness_credential(&state.vault_key, plaintext, None).map_err(ApiError::Local)?;
    let credential = client.save_harness_credential(profile_id, kind, &ciphertext)?;
    Ok((vault, credential, state, recipients.len()))
}

fn unique_account_name(wanted: &str, taken: &[&str]) -> String {
    if !taken.contains(&wanted) {
        return wanted.to_owned();
    }
    (2..)
        .map(|n| format!("{wanted} {n}"))
        .find(|name| !taken.contains(&name.as_str()))
        .unwrap_or_else(|| wanted.to_owned())
}

#[expect(clippy::too_many_arguments, reason = "each argument is a distinct field of the stored broker credential")]
fn store_broker_credential(
    client: &ApiClient,
    state: &VaultState,
    harness_id: &str,
    reconnect_id: Option<&str>,
    display_name: &str,
    account_id: &str,
    plan: Option<&str>,
    profile_id: Option<&str>,
    refresh_token: &str,
) -> ApiResult<(BrokerAccountView, bool)> {
    let ciphertext =
        encrypt_harness_credential(&state.vault_key, refresh_token, None).map_err(ApiError::Local)?;
    let account = match reconnect_id {
        Some(id) => client.reconnect_broker_account(id, &ciphertext, plan)?,
        None => client.save_broker_account(harness_id, display_name, account_id, plan, profile_id, &ciphertext)?,
    };
    let mut sealed = false;
    if let Ok(broker) = client.broker_settings() {
        if !broker.vault_key_sealed {
            if let Some(public_key) = broker.public_key.as_deref() {
                let envelope =
                    seal_vault_key_for_recipient(&state.vault_key, public_key, None).map_err(ApiError::Local)?;
                client.seal_broker_vault_key(&envelope)?;
                sealed = true;
            }
        }
    }
    Ok((account, sealed))
}

fn recipient_targets(
    runtimes: &[Runtime],
    client_devices: &[VaultDeviceView],
    approved_now: &[Runtime],
    approved_devices_now: &[String],
) -> Result<Vec<RotationRecipient>, String> {
    let mut all = runtimes.to_vec();
    for runtime in approved_now {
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
            kind: VaultRecipientKind::Runtime,
            id: runtime.id.clone(),
            fingerprint: Some(fingerprint),
            public_key: public_key.to_owned(),
        });
    }
    for device in client_devices.iter().filter(|device| {
        device.kind == VaultRecipientKind::Device
            && (Some(device.approval_state) == Some(RuntimeApprovalState::Approved)
                || approved_devices_now.contains(&device.id))
    }) {
        let (Some(public_key), Some(fingerprint)) = (
            device.public_key.as_deref().filter(|key| !key.is_empty()),
            device.fingerprint.as_deref().filter(|value| !value.is_empty()),
        ) else {
            continue;
        };
        targets.push(RotationRecipient {
            kind: VaultRecipientKind::Device,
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
            kind: target.kind,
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
    approved_now: &[Runtime],
    approved_devices_now: &[String],
) -> Result<Vec<VaultRecipient>, String> {
    let targets = recipient_targets(runtimes, client_devices, approved_now, approved_devices_now)?;
    seal_targets(vault_key, &targets)
}

fn seal_recipients(
    runtimes: &[Runtime],
    client_devices: &[VaultDeviceView],
    vault_key: &str,
) -> Result<Vec<VaultRecipient>, String> {
    seal_recipients_with_approved(runtimes, client_devices, vault_key, &[], &[])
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

/// A phone or another device under the computer it belongs to; buttons go behind it.
fn device_row(tone: DotTone, title: String, line: String, hint: Option<AnyElement>) -> gpui::Div {
    div().flex().items_center().gap(px(8.)).child(StatusDot::new(tone)).child(
        div()
            .flex_1()
            .min_w_0()
            .text_size(text::small())
            .child(div().child(title))
            .child(div().text_color(color(theme().base.dim)).child(line))
            .children(hint),
    )
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsSection {
    #[default]
    Accounts,
    Computers,
    HarnessDefaults,
    Security,
    ExternalAccess,
    Activity,
    Voice,
}

impl SettingsSection {
    pub const ALL: [SettingsSection; 7] = [
        SettingsSection::Accounts,
        SettingsSection::Computers,
        SettingsSection::HarnessDefaults,
        SettingsSection::Security,
        SettingsSection::ExternalAccess,
        SettingsSection::Activity,
        SettingsSection::Voice,
    ];

    pub fn key(self) -> &'static str {
        match self {
            SettingsSection::Accounts => "accounts",
            SettingsSection::Computers => "computers",
            SettingsSection::HarnessDefaults => "harness-defaults",
            SettingsSection::Security => "security",
            SettingsSection::ExternalAccess => "external-access",
            SettingsSection::Activity => "activity",
            SettingsSection::Voice => "voice",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SettingsSection::Accounts => "Accounts",
            SettingsSection::Computers => "Computers",
            SettingsSection::HarnessDefaults => "Harness defaults",
            SettingsSection::Security => "Security",
            SettingsSection::ExternalAccess => "Access",
            SettingsSection::Activity => "Activity",
            SettingsSection::Voice => "Voice",
        }
    }

    pub fn summary(self) -> &'static str {
        match self {
            SettingsSection::Accounts => "The subscriptions and API keys your agents run on. Every approved computer can use them.",
            SettingsSection::Computers => "The computers that run the app or take work, and whether they are allowed to.",
            SettingsSection::HarnessDefaults => "How every project runs unless it overrides a setting in its Harnesses tab.",
            SettingsSection::Security => "Advanced: the encrypted store your accounts are kept in, its recovery key, and per-account keys.",
            SettingsSection::ExternalAccess => "What agents may reach: environments they read through a retained grant, and the computers, apps, live systems and logins they investigate, with the rules and reach you approved. Each write requires its own approval.",
            SettingsSection::Activity => "Who approved, removed or changed what, and when.",
            SettingsSection::Voice => "Talk to Autopilot: the wake phrase, how speech becomes text, where audio goes, and the voice that answers.",
        }
    }
}

pub fn attention_items(
    computers: &[ComputerView],
    accounts: &[AccountView],
    devices: &[DeviceView],
    awaiting_restore: bool,
) -> Vec<(SettingsSection, String)> {
    let mut out = Vec::new();
    for computer in computers.iter().filter(|computer| computer.approval_state == RuntimeApprovalState::Pending) {
        out.push((SettingsSection::Computers, format!("{} is waiting for approval.", computer.name)));
    }
    for device in devices {
        out.extend(device.attached.iter().filter_map(|phone| phone_needs_you(phone, &device.name)).map(|line| (SettingsSection::Computers, line)));
    }
    for account in accounts.iter().filter(|account| account.status == "needs_reconnect") {
        out.push((SettingsSection::Accounts, format!("{} needs you to sign in again.", account.name)));
    }
    if awaiting_restore {
        out.push((
            SettingsSection::Security,
            "This computer cannot open your stored accounts yet. Restore them with your recovery key.".to_owned(),
        ));
    }
    out
}

impl SettingsScreen {
    pub fn set_sections(&mut self, mut sections: Vec<SettingsSection>, cx: &mut Context<Self>) {
        if let Some(opened) = self.opened.filter(|opened| !sections.contains(opened)) {
            sections.push(opened);
        }
        if sections == self.sections || sections.is_empty() {
            return;
        }
        self.sections = sections;
        if !self.sections.contains(&self.section) {
            self.section = self.sections[0];
        }
        cx.notify();
    }

    pub fn with_other_sections(mut self, others: OtherTabs) -> Self {
        self.others = others;
        self
    }

    pub fn sync_other_sections(&mut self, config: &WorkspaceConfig, cx: &mut Context<Self>) {
        if self.others.sync(config) {
            cx.notify();
        }
    }

    pub fn on_stream(&mut self, message: &StreamMessage, cx: &mut Context<Self>) {
        self.others.on_stream(message, cx);
        if self.section == SettingsSection::Computers && matches!(message, StreamMessage::Workstream(_)) {
            self.read_work(WORK_SETTLES, cx);
        }
    }

    pub fn open_section(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(section) = SettingsSection::ALL.into_iter().find(|section| section.key() == key) else {
            return false;
        };
        if !self.sections.contains(&section) {
            self.sections.push(section);
            self.opened = Some(section);
        }
        self.show_section(section, cx);
        true
    }

    pub fn set_voice(&mut self, snapshot: autopilot_shared::voice::settings::Snapshot, cx: &mut Context<Self>) {
        self.voice.update(cx, |voice, cx| voice.set_snapshot(snapshot, cx));
    }

    fn show_section(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        self.others.close();
        self.section = section;
        if section == SettingsSection::Computers {
            self.read_work(Duration::ZERO, cx);
        }
        if section == SettingsSection::ExternalAccess {
            self.access.update(cx, |access, cx| access.refresh(cx));
        }
        cx.notify();
    }

    fn defaults_editor(&mut self, cx: &mut Context<Self>) -> Entity<autopilot_kit::harness_editor::HarnessEditor> {
        if let Some(editor) = &self.defaults_editor {
            return editor.clone();
        }
        let (client, harnesses) = (self.client.clone(), self.harnesses.clone());
        let editor = cx.new(|_| autopilot_kit::harness_editor::HarnessEditor::for_defaults(client, harnesses));
        self._defaults_events = Some(cx.subscribe(&editor, |_, _, event: &ScreenEvent, cx| cx.emit(event.clone())));
        self.defaults_editor = Some(editor.clone());
        editor
    }

    fn sidebar(&self, attention: &[(SettingsSection, String)], cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let on_own_section = self.others.selected().is_none();
        let row = |label: SharedString, selected: bool, count: usize| {
            div()
                .id(SharedString::from(format!("settings-section-{label}")))
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .py(px(6.))
                .rounded(px(6.))
                .cursor_pointer()
                .text_color(color(if selected { base.text } else { base.dim }))
                .when(selected, |el| el.bg(color(base.panel_2)))
                .hover(|el| el.bg(color(base.panel_2)))
                .child(div().flex_1().child(label))
                .when(count > 0, |el| el.child(Tag::new(count.to_string())))
        };
        let nav = div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(10.))
            .py(px(14.))
            .border_r_1()
            .border_color(color(base.line_soft))
            .children(self.sections.clone().into_iter().map(|section| {
                let selected = self.section == section && on_own_section;
                let count = attention.iter().filter(|(target, _)| *target == section).count();
                row(section.label().into(), selected, count)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.show_section(section, cx)))
                    .into_any_element()
            }))
            .children(self.others.titles().enumerate().map(|(ix, title)| {
                row(title.into(), self.others.selected() == Some(ix), 0)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.others.open(ix, window, cx);
                        cx.notify();
                    }))
                    .into_any_element()
            }));
        autopilot_ui::Resizable::new(panels::SETTINGS_NAV, Edge::Right, nav).into_any_element()
    }

    fn attention_panel(&self, items: &[(SettingsSection, String)], cx: &mut Context<Self>) -> AnyElement {
        let mut panel = Panel::new()
            .surface(autopilot_ui::Surface::Raised)
            .p(px(14.))
            .gap(px(8.))
            .child(section_head("Needs your attention".to_owned(), None));
        for (ix, (section, text)) in items.iter().enumerate() {
            let target = *section;
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(StatusDot::new(DotTone::Warning))
                    .child(div().flex_1().min_w_0().child(text.clone()))
                    .child(
                        Button::new(SharedString::from(format!("attention-{ix}")), format!("Open {}", target.label()))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.show_section(target, cx))),
                    ),
            );
        }
        panel.into_any_element()
    }
}

impl Render for SettingsScreen {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        let computers = self
            .settings
            .as_ref()
            .map(|settings| settings.computers.clone())
            .unwrap_or_default();
        let attention = attention_items(&computers, &self.accounts, &self.devices, self.awaiting_restore);
        let refresh = Button::new("settings-refresh", "Refresh").on_click(
            cx.listener(|this, _: &ClickEvent, _, cx| {
                this.refresh(cx);
                this.refresh_settings(cx);
                this.read_work(Duration::ZERO, cx);
                this.templates.update(cx, |templates, cx| templates.read(cx));
            }),
        );
        let section = self.section;
        let other = self.others.element();
        let own = other.is_none();
        let about = (own).then(|| {
            div()
                .pb(px(9.))
                .text_size(text::control())
                .text_color(color(base.dim))
                .child(if self.vault_loading || self.loading {
                    "Reading Settings…".to_owned()
                } else {
                    section.summary().to_owned()
                })
                .into_any_element()
        });
        let content: AnyElement = match section {
            _ if other.is_some() => other
                .map(IntoElement::into_any_element)
                .unwrap_or_else(|| div().into_any_element()),
            SettingsSection::Accounts => self.accounts_panel(cx),
            SettingsSection::Computers if computers.is_empty() && !self.vault_loading => EmptyNote::new(
                "No computer has connected yet. Start a worker or open Autopilot on another computer, then approve it here.",
            )
            .into_any_element(),
            SettingsSection::Computers => self.computers_section(&computers, cx),
            SettingsSection::HarnessDefaults => div()
                .flex()
                .flex_col()
                .gap(px(18.))
                .child(self.install_jev.clone())
                .child(self.defaults_editor(cx))
                .into_any_element(),
            SettingsSection::Security => div()
                .flex()
                .flex_col()
                .gap(px(18.))
                .child(self.vault_panel(cx))
                .child(self.credentials_panel(cx))
                .into_any_element(),
            SettingsSection::Activity => self.audit_panel(cx),
            SettingsSection::ExternalAccess => self.access.clone().into_any_element(),
            SettingsSection::Voice => self.voice.clone().into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .bg(color(base.bg))
            .text_color(color(base.text))
            .child(self.sidebar(&attention, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .when(own, |el| {
                        el.child(screen::toolbar(about, vec![refresh.into_any_element()]))
                    })
                    .child(
                        div()
                            .id("settings-body")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(px(18.))
                            .px(px(screen::PAGE_MARGIN))
                            .py(px(20.))
                            .when_some(self.error.clone().filter(|_| own), |el, error| el.child(Banner::error(error)))
                            .when_some(self.vault_error.clone().filter(|_| own), |el, error| el.child(Banner::error(error)))
                            .when_some(self.settings_error.clone().filter(|_| own), |el, error| el.child(Banner::error(error)))
                            .when_some(self.note.clone().filter(|_| own && section != SettingsSection::Security), |el, note| {
                                el.child(Banner::neutral(note))
                            })
                            .when(own && !attention.is_empty(), |el| el.child(self.attention_panel(&attention, cx)))
                            .child(content),
                    ),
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
            kind: VaultRecipientKind::Device,
            id: "cdev_1".into(),
            name: "Studio Mac".into(),
            host: None,
            os: Some("darwin".into()),
            arch: Some("arm64".into()),
            machine_id: None,
            public_key: Some("x25519:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8".into()),
            fingerprint: Some("rtfp-1111-2222-3333-4444-5555".into()),
            approval_state: RuntimeApprovalState::from_wire(state).unwrap(),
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
        assert_eq!(recipients[0].kind, VaultRecipientKind::Runtime);
        assert!(recipients[0].fingerprint.is_some());
        assert_eq!(recipients[1].id, "cdev_1");
        assert_eq!(recipients[1].kind, VaultRecipientKind::Device);
    }

    #[test]
    fn a_just_approved_runtime_is_wrapped_without_waiting_for_the_refreshed_list() {
        let pending = runtime("pending");
        let recipients = seal_recipients_with_approved(
            std::slice::from_ref(&pending),
            &[],
            "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
            std::slice::from_ref(&pending),
            &[],
        )
        .unwrap();
        assert_eq!(recipients.len(), 1);
        assert_eq!(recipients[0].id, "rt_1");
    }

    #[test]
    fn what_needs_attention_points_at_the_section_that_fixes_it() {
        let computer: ComputerView = serde_json::from_value(serde_json::json!({
            "id": "machine:m", "name": "Mac Studio", "online": true, "approvalState": "pending"
        }))
        .unwrap();
        let account = AccountView { name: "Codex · me".into(), status: "needs_reconnect".into(), ..Default::default() };
        let fine = AccountView { name: "Claude".into(), status: "ready".into(), ..Default::default() };
        let items = attention_items(&[computer], &[account, fine], &[], true);
        assert_eq!(
            items.iter().map(|(section, _)| *section).collect::<Vec<_>>(),
            vec![SettingsSection::Computers, SettingsSection::Accounts, SettingsSection::Security]
        );
        assert_eq!(items[0].1, "Mac Studio is waiting for approval.");
        assert!(attention_items(&[], &[], &[], false).is_empty());
    }

    #[test]
    fn a_new_account_gets_a_name_no_account_of_its_harness_uses() {
        assert_eq!(unique_account_name("Codex · me@x.io", &[]), "Codex · me@x.io");
        assert_eq!(unique_account_name("Work", &["Work"]), "Work 2");
        assert_eq!(unique_account_name("Work", &["Work", "Work 2"]), "Work 3");
    }

    #[test]
    fn approving_a_computer_wraps_its_app_key_and_its_worker_key_together() {
        let pending = runtime("pending");
        let device = client_device("pending");
        let recipients = seal_recipients_with_approved(
            std::slice::from_ref(&pending),
            std::slice::from_ref(&device),
            "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
            std::slice::from_ref(&pending),
            std::slice::from_ref(&device.id),
        )
        .unwrap();
        let ids: Vec<&str> = recipients.iter().map(|recipient| recipient.id.as_str()).collect();
        assert_eq!(ids, vec!["rt_1", "cdev_1"]);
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
        let vault_key = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
        let ciphertext = encrypt_harness_credential(vault_key, "sk-ant-oat01-ui-test", None).unwrap();
        assert_eq!(
            decrypt_harness_credential(vault_key, &ciphertext).unwrap(),
            "sk-ant-oat01-ui-test"
        );
    }
}
