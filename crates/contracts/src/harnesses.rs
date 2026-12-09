//! What a harness is (`harnesses/*.ts` and the harness declaration types in
//! `index.ts`), and the registry of the harnesses in effect.
//!
//! A harness is a plugin: its definition is registered when the plugin is in
//! effect, so the contracts know no harness by name. Every table that lists
//! harnesses is read from the registry when it is needed, never computed once.

use std::collections::BTreeSet;
use std::sync::{Arc, RwLock};

use serde_json::Value;

use crate::credential_broker::BillingMode;
use crate::design_review::{DesignHarnessNeed, DesignOutputMode};
use crate::view;

/// A configuration field a harness understands, rendered generically by the UI.
#[view]
pub struct HarnessSettingField {
    pub key: String,
    pub label: String,
    /// `text`, `select`, `boolean` or `number`.
    #[contract(rename = "type")]
    pub kind: HarnessSettingFieldType,
    #[contract(optional)]
    pub options: Option<Vec<String>>,
    /// A string, number or boolean.
    #[contract(optional)]
    pub default: Option<Value>,
    #[contract(optional)]
    pub help: Option<String>,
    #[contract(optional)]
    pub placeholder: Option<String>,
}

#[crate::contract]
pub enum HarnessSettingFieldType {
    Text,
    Select,
    Boolean,
    Number,
}

/// The install/settings part of a harness declaration.
#[view]
pub struct HarnessSpec {
    pub id: String,
    pub name: String,
    /// Executable names to look for on PATH, in order of preference.
    pub binaries: Vec<String>,
    /// Adapter that drives it; null when one is not implemented yet.
    pub adapter: Option<String>,
    pub homepage: String,
    /// Arguments that print a version, and return non-zero when unusable.
    pub version_args: Vec<String>,
    /// Absolute locations to probe in addition to PATH.
    #[contract(optional)]
    pub extra_paths: Option<Vec<String>>,
    /// npm package that installs the CLI, when the vendor publishes one.
    #[contract(optional)]
    pub npm_package: Option<String>,
    /// The vendor's own installer script (an https URL), for a CLI not on npm.
    #[contract(optional)]
    pub install_script: Option<String>,
    /// Harness-specific settings, on top of [`common_harness_settings`].
    #[contract(optional)]
    pub settings: Option<Vec<HarnessSettingField>>,
}

/// Where the harness keeps its config, for detection and per-run profiles.
#[view]
pub struct HarnessConfigLayout {
    /// Directories under the home directory to look for (`~/.claude`, …).
    pub dirs: Vec<String>,
    /// Single files next to them (`~/.claude.json`).
    #[contract(optional)]
    pub files: Option<Vec<String>>,
    /// The variable that points the CLI at another config directory.
    pub config_dir_env: Option<String>,
    /// A nested layout (XDG_CONFIG_HOME/opencode) names its subdirectory.
    pub subdir: Option<String>,
    /// What an imported profile captures; never transcripts or credentials.
    #[contract(optional)]
    pub profile_files: Option<ProfileFiles>,
    /// Files that are the CLI's own refresh-token login; never copied.
    #[contract(optional)]
    pub login_files: Option<Vec<String>>,
}

#[view]
pub struct ProfileFiles {
    pub files: Vec<String>,
    pub dirs: Vec<String>,
}

/// The CLI's own interactive sign-in on one machine (`claude /login`).
#[view]
pub struct HarnessLocalLogin {
    pub command: String,
    /// The variable that scopes the login to one config directory.
    pub home_env: String,
}

/// Where the credential and its identity live in a vendor login file. Each
/// list is tried in order (see `LoginFieldPaths` in the TypeScript source).
#[view]
pub struct HarnessSignInFields {
    pub secret: Vec<String>,
    pub account_id: Vec<String>,
    #[contract(optional)]
    pub email: Option<Vec<String>>,
    #[contract(optional)]
    pub plan: Option<Vec<String>>,
}

/// How Autopilot obtains a credential by running the vendor CLI in a private
/// throwaway home.
#[view]
pub struct HarnessSignInSpec {
    /// argv; the first entry is the harness binary.
    pub command: Vec<String>,
    pub home_env: String,
    #[contract(optional)]
    pub login_file: Option<String>,
    #[contract(optional)]
    pub fields: Option<HarnessSignInFields>,
    /// For a CLI that prints the credential: a regular expression over its output.
    #[contract(optional)]
    pub output_pattern: Option<String>,
    #[contract(optional)]
    pub terminal: Option<bool>,
    /// A device-code sign-in: a regular expression over the CLI's output that
    /// finds the page where the user approves it (the code is in the URL or
    /// printed beside it). The app opens that page and shows the code; the CLI
    /// needs no browser or terminal of its own.
    #[contract(optional)]
    pub verification_url_pattern: Option<String>,
}

/// Where a refreshed id token names the account and plan: a claim holding an
/// object with these keys.
#[view]
pub struct HarnessBrokerIdentity {
    pub claim: String,
    pub account_id: String,
    pub plan_type: String,
}

/// The public OAuth client the broker refreshes with.
#[view]
pub struct HarnessBrokerProvider {
    pub token_endpoint: String,
    pub client_id: String,
    pub scope: Option<String>,
    #[contract(optional)]
    pub identity: Option<HarnessBrokerIdentity>,
}

#[crate::contract]
pub enum CredentialStorage {
    Vault,
    Broker,
}

/// One way an account for a harness can be added.
#[view]
pub struct HarnessCredentialMethod {
    /// Stable id (`claude-subscription`, `openai-api-key`).
    pub id: String,
    pub label: String,
    pub description: String,
    pub billing: BillingMode,
    pub storage: CredentialStorage,
    /// Vault credential kind; the storage key for `vault` methods.
    #[contract(optional)]
    pub kind: Option<String>,
    /// The variable a run receives (vault methods).
    #[contract(optional)]
    pub env_var: Option<String>,
    #[contract(optional)]
    pub field_label: Option<String>,
    #[contract(optional)]
    pub placeholder: Option<String>,
    #[contract(optional)]
    pub help: Option<String>,
    #[contract(optional)]
    pub max_length: Option<u32>,
    #[contract(optional)]
    pub sign_in: Option<HarnessSignInSpec>,
    #[contract(optional)]
    pub broker: Option<HarnessBrokerProvider>,
}

#[view]
pub struct HarnessDesignCapability {
    pub modes: Vec<DesignOutputMode>,
    pub needs: Vec<DesignHarnessNeed>,
}

/// A harness's full declaration.
#[view]
pub struct HarnessDefinition {
    #[contract(flatten)]
    pub spec: HarnessSpec,
    /// Where it sits in the catalog; lower first, and one without it after those with.
    #[contract(optional)]
    pub catalog_order: Option<f64>,
    /// Other names in imported data (Conductor's `agent_type`).
    #[contract(optional)]
    pub aliases: Option<Vec<String>>,
    /// "Codex" where `name` is "Codex CLI".
    #[contract(optional)]
    pub short_name: Option<String>,
    #[contract(optional)]
    pub config_layout: Option<HarnessConfigLayout>,
    #[contract(optional)]
    pub local_login: Option<HarnessLocalLogin>,
    /// Ways to add an account, in the order Add account lists them.
    #[contract(optional)]
    pub credentials: Option<Vec<HarnessCredentialMethod>>,
    #[contract(optional)]
    pub design: Option<HarnessDesignCapability>,
    /// Position in the default chat fallback order; lower first.
    #[contract(optional)]
    pub fallback_rank: Option<f64>,
    /// Its worker half can give a run the project's MCP servers.
    #[contract(optional)]
    pub mcp_servers: Option<bool>,
}

impl HarnessDefinition {
    pub fn id(&self) -> &str {
        &self.spec.id
    }

    pub fn credentials(&self) -> &[HarnessCredentialMethod] {
        self.credentials.as_deref().unwrap_or(&[])
    }

    pub fn aliases(&self) -> &[String] {
        self.aliases.as_deref().unwrap_or(&[])
    }

    /// Whether a project can grant this harness its MCP servers.
    pub fn takes_mcp_servers(&self) -> bool {
        self.mcp_servers == Some(true)
    }
}

fn registry() -> &'static RwLock<Arc<Vec<HarnessDefinition>>> {
    static REGISTRY: std::sync::LazyLock<RwLock<Arc<Vec<HarnessDefinition>>>> = std::sync::LazyLock::new(Default::default);
    &REGISTRY
}

/// The harnesses in effect, in catalog order. A snapshot: a later
/// [`set_harness_definitions`] does not change it.
pub fn harness_definitions() -> Arc<Vec<HarnessDefinition>> {
    registry().read().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
}

/// Replace the harnesses in effect (when the plugins in effect change).
/// Catalog order is each definition's `catalogOrder`, then the order given.
pub fn set_harness_definitions(definitions: Vec<HarnessDefinition>) {
    let mut ordered = definitions;
    // A stable sort keeps the given order among equal (and absent) ranks.
    ordered.sort_by(|a, b| a.catalog_order.unwrap_or(f64::INFINITY).total_cmp(&b.catalog_order.unwrap_or(f64::INFINITY)));
    *registry().write().unwrap_or_else(|poisoned| poisoned.into_inner()) = Arc::new(ordered);
}

/// What is wrong with a set of definitions: ids, names and adapters must be unique.
pub fn harness_definitions_problem(definitions: &[HarnessDefinition]) -> Option<String> {
    let mut names = BTreeSet::new();
    let mut adapters = BTreeSet::new();
    for definition in definitions {
        for name in std::iter::once(definition.id()).chain(definition.aliases().iter().map(String::as_str)) {
            if !names.insert(name.to_string()) {
                return Some(format!("Two harnesses are named \"{name}\""));
            }
        }
        if let Some(adapter) = &definition.spec.adapter {
            if !adapters.insert(adapter.clone()) {
                return Some(format!("Two harnesses use the adapter \"{adapter}\""));
            }
        }
    }
    None
}

/// The catalog: the registry itself, as the specs every surface lists.
pub fn harness_catalog() -> Vec<HarnessSpec> {
    harness_definitions().iter().map(|definition| definition.spec.clone()).collect()
}

pub fn harness_definition(id: &str) -> Option<HarnessDefinition> {
    harness_definitions().iter().find(|definition| definition.id() == id).cloned()
}

/// The harness an id or one of its aliases names (case-insensitive).
pub fn harness_by_name(name: &str) -> Option<HarnessDefinition> {
    let wanted = name.trim().to_lowercase();
    harness_definitions()
        .iter()
        .find(|definition| definition.id() == wanted || definition.aliases().contains(&wanted))
        .cloned()
}

/// "Codex" for codex; the full name when a harness declares no short one.
pub fn harness_short_name(id: &str) -> String {
    match harness_definition(id) {
        Some(definition) => definition.short_name.clone().unwrap_or_else(|| definition.spec.name.clone()),
        None => id.to_string(),
    }
}

/// Every way to add an account, with the harness it belongs to.
pub fn harness_credential_methods() -> Vec<(String, HarnessCredentialMethod)> {
    harness_definitions()
        .iter()
        .flat_map(|definition| definition.credentials().iter().map(move |method| (definition.id().to_string(), method.clone())))
        .collect()
}

/// The broker method of a harness, if it has one.
pub fn harness_broker_method(id: &str) -> Option<HarnessCredentialMethod> {
    harness_definition(id)?.credentials().iter().find(|method| method.storage == CredentialStorage::Broker).cloned()
}

/// Adapters in default chat fallback order: ranked harnesses first, then the
/// rest of the catalog in order.
pub fn harness_fallback_order() -> Vec<String> {
    let definitions = harness_definitions();
    let driven: Vec<_> = definitions.iter().filter(|definition| definition.spec.adapter.is_some()).collect();
    let mut ranked: Vec<_> = driven.iter().filter(|definition| definition.fallback_rank.is_some()).copied().collect();
    ranked.sort_by(|a, b| a.fallback_rank.unwrap_or(0.0).total_cmp(&b.fallback_rank.unwrap_or(0.0)));
    let mut seen = BTreeSet::new();
    ranked
        .into_iter()
        .chain(driven)
        .filter_map(|definition| definition.spec.adapter.clone())
        .filter(|adapter| seen.insert(adapter.clone()))
        .collect()
}

/// Read definitions from JSON (a plugin's declarations, or a test fixture).
pub fn harness_definitions_from_json(json: &str) -> Result<Vec<HarnessDefinition>, serde_json::Error> {
    serde_json::from_str(json)
}

/// Read a harness plugin's `definition.json`: one definition or a list of
/// them. The worker and the control plane both load the built-in plugins'
/// files through this.
pub fn plugin_harness_definitions(json: &str) -> Result<Vec<HarnessDefinition>, serde_json::Error> {
    match serde_json::from_str::<Value>(json)? {
        Value::Array(items) => items.into_iter().map(serde_json::from_value).collect(),
        other => Ok(vec![serde_json::from_value(other)?]),
    }
}

/// Settings every harness accepts, because Autopilot maps them itself.
pub fn common_harness_settings() -> Vec<HarnessSettingField> {
    let field = |key: &str, label: &str, kind, placeholder: Option<&str>, default: Option<Value>, help: &str| HarnessSettingField {
        key: key.to_string(),
        label: label.to_string(),
        kind,
        options: None,
        default,
        help: Some(help.to_string()),
        placeholder: placeholder.map(str::to_string),
    };
    vec![
        field(
            "model",
            "Model",
            HarnessSettingFieldType::Text,
            Some("harness default"),
            None,
            "Passed as the harness's model flag; empty uses whatever it is configured with.",
        ),
        field(
            "extraArgs",
            "Extra arguments",
            HarnessSettingFieldType::Text,
            Some("--verbose"),
            None,
            "Appended verbatim to the harness command. Escape hatch for anything not modelled here.",
        ),
        field(
            "openshell",
            "Run inside OpenShell",
            HarnessSettingFieldType::Boolean,
            None,
            Some(Value::Bool(false)),
            "Run the harness in an NVIDIA OpenShell sandbox. The harness's own sandbox can then be disabled (danger-full-access / bypass) because OpenShell enforces the boundary outside the agent.",
        ),
        field(
            "openshellImage",
            "OpenShell image",
            HarnessSettingFieldType::Text,
            Some("ghcr.io/you/autopilot-agent:latest"),
            None,
            "OCI image containing this harness and its tools. OpenShell sandboxes start from an image, so the host's CLI is not available inside.",
        ),
        field(
            "openshellPolicy",
            "OpenShell policy file",
            HarnessSettingFieldType::Text,
            Some("/path/to/policy.yaml"),
            None,
            "Use an explicit policy instead of the generated default. The policy controls filesystem and egress access.",
        ),
        field(
            "openshellAllowHosts",
            "Extra allowed hosts",
            HarnessSettingFieldType::Text,
            Some("api.example.com,registry.example.com"),
            None,
            "Comma-separated hosts added to the generated policy's network allowlist. Ignored when a policy file is supplied.",
        ),
    ]
}

/// The built-in plugins' definitions as the TypeScript test setup registers
/// them, for tests that need real harness data.
#[cfg(test)]
pub(crate) const FIXTURE_DEFINITIONS_JSON: &str = include_str!("../data/fixtures/harness-definitions.json");

/// Register the built-in plugins' definitions, as the TypeScript tests do.
#[cfg(test)]
pub(crate) fn register_fixture_definitions() {
    set_harness_definitions(harness_definitions_from_json(FIXTURE_DEFINITIONS_JSON).expect("the definitions fixture parses"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fixture_definitions_round_trip_exactly() {
        let parsed = harness_definitions_from_json(FIXTURE_DEFINITIONS_JSON).unwrap();
        let reparsed: Value = serde_json::to_value(&parsed).unwrap();
        let source: Value = serde_json::from_str(FIXTURE_DEFINITIONS_JSON).unwrap();
        // Equal as values; the declarations order their keys freely.
        assert!(reparsed == source, "the Rust definition types drop or change a field");
    }

    #[test]
    fn lookups_follow_the_registry() {
        register_fixture_definitions();
        assert_eq!(harness_short_name("codex"), "Codex");
        assert_eq!(harness_short_name("unknown"), "unknown");
        assert_eq!(harness_by_name(" Claude-Code ").map(|d| d.id().to_string()).as_deref(), Some("claude"));
        assert_eq!(harness_broker_method("codex").map(|method| method.id), Some("chatgpt-subscription".into()));
        let order = harness_fallback_order();
        assert_eq!(&order[..2], ["claude", "codex"]);
        assert_eq!(harness_definitions_problem(&harness_definitions()), None);
    }

    #[test]
    fn catalog_order_ranks_before_the_given_order() {
        let mut definitions = harness_definitions_from_json(FIXTURE_DEFINITIONS_JSON).unwrap();
        definitions.reverse();
        let ids: Vec<String> = {
            let mut sorted = definitions.clone();
            sorted.sort_by(|a, b| a.catalog_order.unwrap_or(f64::INFINITY).total_cmp(&b.catalog_order.unwrap_or(f64::INFINITY)));
            sorted.iter().map(|d| d.id().to_string()).collect()
        };
        assert_eq!(ids[0], "opencode");
        let mut twice = definitions.clone();
        twice.push(definitions[0].clone());
        assert!(harness_definitions_problem(&twice).unwrap().starts_with("Two harnesses are named"));
    }

    #[test]
    fn a_plugin_file_holds_one_definition_or_a_list() {
        let list = harness_definitions_from_json(FIXTURE_DEFINITIONS_JSON).unwrap();
        let one = serde_json::to_string(&serde_json::to_value(&list[0]).unwrap()).unwrap();
        assert_eq!(plugin_harness_definitions(&one).unwrap(), vec![list[0].clone()]);
        assert_eq!(plugin_harness_definitions(FIXTURE_DEFINITIONS_JSON).unwrap(), list);
        assert!(plugin_harness_definitions("{\"id\": 1}").is_err());
    }

    #[test]
    fn every_harness_is_declared_once_with_unique_names_and_adapters() {
        register_fixture_definitions();
        let definitions = harness_definitions();
        let ids: Vec<&str> = definitions.iter().map(HarnessDefinition::id).collect();
        let unique = |values: &[String]| values.iter().collect::<std::collections::HashSet<_>>().len() == values.len();
        assert!(unique(&ids.iter().map(|id| id.to_string()).collect::<Vec<_>>()));
        let names: Vec<String> = definitions.iter().flat_map(|definition| std::iter::once(definition.id().to_string()).chain(definition.aliases().iter().cloned())).collect();
        assert!(unique(&names), "an alias never names two harnesses");
        let adapters: Vec<String> = definitions
            .iter()
            .filter_map(|definition| serde_json::to_value(definition).unwrap()["adapter"].as_str().map(str::to_string))
            .collect();
        assert!(unique(&adapters));
        assert_eq!(harness_catalog().iter().map(|spec| spec.id.clone()).collect::<Vec<_>>(), ids, "the catalog is the registry");
    }

    #[test]
    fn each_credential_method_declares_what_its_storage_needs() {
        register_fixture_definitions();
        let methods = harness_credential_methods();
        for (_, method) in &methods {
            assert!(!method.label.is_empty() && !method.description.is_empty(), "{} is described", method.id);
            if method.storage == CredentialStorage::Vault {
                assert!(method.kind.is_some() && method.env_var.is_some(), "{} names its vault kind and variable", method.id);
            } else {
                let broker = method.broker.as_ref().unwrap_or_else(|| panic!("{} names its OAuth client", method.id));
                assert!(!broker.token_endpoint.is_empty() && !broker.client_id.is_empty(), "{}", method.id);
                assert_eq!(method.billing, crate::credential_broker::BillingMode::Subscription);
            }
            if let Some(sign_in) = &method.sign_in {
                assert!(!sign_in.command.is_empty() && !sign_in.home_env.is_empty(), "{}", method.id);
                let leaves_a_file = sign_in.login_file.is_some() && sign_in.fields.as_ref().is_some_and(|fields| !fields.secret.is_empty());
                assert!(sign_in.output_pattern.is_some() || leaves_a_file, "{} says where its sign-in leaves the credential", method.id);
            }
        }
        let ids: std::collections::HashSet<&str> = methods.iter().map(|(_, method)| method.id.as_str()).collect();
        assert_eq!(ids.len(), methods.len());
    }

    #[test]
    fn the_credential_tables_and_login_files_derive_from_the_harness_modules() {
        register_fixture_definitions();
        let with_storage = |storage: CredentialStorage| -> Vec<String> {
            harness_definitions()
                .iter()
                .filter(|definition| definition.credentials().iter().any(|method| method.storage == storage))
                .map(|definition| definition.id().to_string())
                .collect()
        };
        let specs: Vec<String> = crate::harness_credentials::harness_credential_specs().into_iter().map(|spec| spec.harness_id).collect();
        assert_eq!(specs, with_storage(CredentialStorage::Vault));
        let broker = with_storage(CredentialStorage::Broker);
        assert_eq!(crate::credential_broker::subscription_harnesses(), broker);
        assert!(broker.iter().all(|id| crate::credential_broker::broker_provider_defaults(id).is_some()));
        assert_eq!(&harness_fallback_order()[..3], ["claude", "codex", "opencode"], "ranked harnesses lead");
        assert_eq!(harness_by_name("grok-build").map(|definition| definition.id().to_string()).as_deref(), Some("grok"));
        assert!(harness_by_name("nope").is_none());
        use crate::harness_credentials::refresh_token_login_file;
        assert_eq!(refresh_token_login_file("/home/me/.claude/.credentials.json").as_deref(), Some("claude"));
        assert!(refresh_token_login_file("auth.json").is_some());
        assert_eq!(refresh_token_login_file("settings.json"), None);
    }
}
