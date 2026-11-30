//! The TypeScript names of every schema, for the conformance fixture: each
//! exported zod schema, each command payload and each event payload maps to
//! its Rust schema here.

use crate::schema::{Contract, Schema};

macro_rules! named {
    ($($name:literal => $ty:ty),* $(,)?) => {
        fn named_type(name: &str) -> Option<&'static Schema> {
            match name {
                $($name => Some(<$ty as Contract>::schema()),)*
                _ => None,
            }
        }
    };
}

named! {
    "schema:AttachmentRef" => crate::attachments::AttachmentRef,
    "schema:ImageOutput" => crate::attachments::ImageOutput,
    "schema:ConfigurationScope" => crate::configuration::ConfigurationScope,
    "schema:ConfigurationStatus" => crate::configuration::ConfigurationStatus,
    "schema:CredentialCiphertextSchema" => crate::harness_credentials::CredentialCiphertext,
    "schema:SealedBoxEnvelopeSchema" => crate::harness_credentials::SealedBoxEnvelope,
    "schema:RecoveryWrapSchema" => crate::harness_credentials::RecoveryWrap,
    "schema:VaultRecipientSchema" => crate::harness_credentials::VaultRecipient,
    "schema:DesignArtifactSchema" => crate::design_review::DesignArtifact,
    "schema:DesignCurrentStateSchema" => crate::design_review::DesignCurrentState,
    "schema:DesignDirectionDecision" => crate::design_review::DesignDirectionDecision,
    "schema:DesignGate" => crate::design_review::DesignGate,
    "schema:DesignGroundingMissingSchema" => crate::design_review::DesignGroundingMissing,
    "schema:DesignGroundingProvenanceSchema" => crate::design_review::DesignGroundingProvenance,
    "schema:DesignGroundingSchema" => crate::design_review::DesignGrounding,
    "schema:DesignGroundingScreenSchema" => crate::design_review::DesignGroundingScreen,
    "schema:DesignIntent" => crate::design_review::DesignIntent,
    "schema:DesignOutputMode" => crate::design_review::DesignOutputMode,
    "schema:DesignProposalImpactSchema" => crate::design_review::DesignProposalImpact,
    "schema:DesignQuestionSchema" => crate::design_review::DesignQuestion,
    "schema:DesignQuestionsOutputSchema" => crate::design_review::DesignQuestionsOutput,
    "schema:DesignReviewStatus" => crate::design_review::DesignReviewStatus,
    "schema:DesignSessionStage" => crate::design_review::DesignSessionStage,
    "schema:DesignStage" => crate::design_review::DesignStage,
    "schema:VisualEvidence" => crate::visual_evidence::VisualEvidence,
    "schema:VisualEvidenceStatus" => crate::visual_evidence::VisualEvidenceStatus,
    "schema:EnvironmentBlockerKind" => crate::environments::EnvironmentBlockerKind,
    "schema:EnvironmentCheckState" => crate::environments::EnvironmentCheckState,
    "schema:EnvironmentHealth" => crate::environments::EnvironmentHealth,
    "schema:EnvironmentKind" => crate::environments::EnvironmentKind,
    "schema:EnvironmentRequirementSchema" => crate::environments::EnvironmentRequirement,
    "schema:ProjectApplicationSchema" => crate::applications::ProjectApplication,
    "schema:EnvironmentStateSource" => crate::environments::EnvironmentStateSource,
    "schema:ReleaseStatus" => crate::environments::ReleaseStatus,
    "schema:ToolDefinitionInputSchema" => crate::tools::ToolDefinitionInput,
    "schema:ToolDefinitionUpdateSchema" => crate::tools::ToolDefinitionUpdate,
    "schema:ToolGrantInputSchema" => crate::tools::ToolGrantInput,
    "schema:ToolParameterSchema" => crate::tools::ToolParameter,
    "schema:ToolParameterType" => crate::tools::ToolParameterType,
    "schema:ToolRole" => crate::tools::ToolRole,
    "schema:ToolScopeKind" => crate::tools::ToolScopeKind,
    "schema:McpClientCreateInputSchema" => crate::mcp::McpClientCreateInput,
    "schema:McpGrantInputSchema" => crate::mcp::McpGrantInput,
    "schema:McpScopeSchema" => crate::mcp::McpScope,
    "schema:MemoryCandidateSchema" => crate::memory::MemoryCandidateInput,
    "schema:MemoryCorrectionSchema" => crate::memory::MemoryCorrection,
    "schema:MemoryQuerySchema" => crate::memory::MemoryQuery,
    "schema:MemoryShareSchema" => crate::memory::MemoryShareInput,
    "schema:MemoryToolSchema" => crate::memory::MemoryTool,
    "schema:bugReportClientErrorSchema" => crate::bug_report::BugReportClientError,
    "schema:bugReportComputerSchema" => crate::bug_report::BugReportComputer,
    "schema:bugReportFailingCallSchema" => crate::bug_report::BugReportFailingCall,
    "schema:bugReportContextSchema" => crate::bug_report::BugReportContext,
    "schema:bugReportRequestSchema" => crate::bug_report::BugReportRequest,
    "schema:AttentionAction" => crate::domain::AttentionAction,
    "schema:PushRefusalKind" => crate::domain::PushRefusalKind,
    "schema:WorkspaceMode" => crate::domain::WorkspaceMode,
    "schema:ChatDecisionWidget" => crate::domain::ChatDecisionWidget,
    "schema:ChatDeliveryMode" => crate::domain::ChatDeliveryMode,
    "schema:NoteCaptureStatus" => crate::domain::NoteCaptureStatus,
    "schema:ProjectNoteStatus" => crate::domain::ProjectNoteStatus,
    "schema:ProjectStage" => crate::domain::ProjectStage,
    "schema:ProjectTaskKind" => crate::domain::ProjectTaskKind,
    "schema:ProjectTaskStatus" => crate::domain::ProjectTaskStatus,
    "schema:Risk" => crate::domain::Risk,
    "schema:RunStatus" => crate::domain::RunStatus,
    "schema:Severity" => crate::domain::Severity,
    "schema:WorkstreamStatus" => crate::domain::WorkstreamStatus,
    "schema:BreakoutOpenSchema" => crate::planning::BreakoutOpenInput,
    "schema:BreakoutReturnSchema" => crate::planning::BreakoutReturnInput,
    "schema:DesignDecisionSchema" => crate::planning::DesignDecision,
    "schema:PlanningActionSchema" => crate::planning::PlanningActionInput,
    "schema:PlanningFocusSchema" => crate::planning::PlanningFocus,
    "schema:PlanningSettingsSchema" => crate::planning::PlanningSettings,
    "schema:RefineNoteProposalSchema" => crate::planning::RefineNoteProposal,
    "schema:RepositoryVisibilitySchema" => crate::planning::RepositoryVisibility,
    "schema:ChatRef" => crate::chat::ChatRef,
    "schema:ChatSurface" => crate::chat::ChatSurface,
    "schema:ImageAttachmentInput" => crate::commands::ImageAttachmentInput,
    "schema:RepositoryInput" => crate::commands::RepositoryInput,
    "schema:LocalCheckoutInput" => crate::project_vault::LocalCheckoutInput,
    "schema:StoredEvent" => crate::events::StoredEvent,
    "schema:PmOperation" => crate::pm_reports::PmOperation,
    "schema:PmReportDisposition" => crate::pm_reports::PmReportDisposition,
    "schema:PmReportKind" => crate::pm_reports::PmReportKind,
    "schema:PmReportSchema" => crate::pm_reports::PmReport,
    "schema:PmReportStep" => crate::pm_reports::PmReportStep,
    "schema:SupervisorMessage" => crate::supervisor::SupervisorMessage,
    "schema:VoiceMessage" => crate::voice::VoiceMessage,
    "schema:VoiceOrigin" => crate::voice::VoiceOrigin,
    "schema:VoiceTargetKind" => crate::voice::VoiceTargetKind,
    "schema:VoiceTargetSchema" => crate::voice::VoiceTarget,
    "schema:VoiceView" => crate::voice::VoiceView,
    "schema:NodeTurnResultSchema" => crate::node_turns::NodeTurnResult,
    "schema:ProjectWorkflowLinkSchema" => crate::project_workflow::ProjectWorkflowLink,
    "schema:ProjectWorkflowNodeSchema" => crate::project_workflow::ProjectWorkflowNode,
    "schema:ProjectWorkflowSchema" => crate::project_workflow::ProjectWorkflow,
    "schema:Layout" => crate::workspace::Layout,
    "schema:LayoutView" => crate::workspace::LayoutView,
    "schema:PluginClient" => crate::workspace::PluginClient,
    "schema:PluginContribution" => crate::workspace::PluginContribution,
    "schema:PluginManifest" => crate::workspace::PluginManifest,
    "schema:PluginServer" => crate::workspace::PluginServer,
    "schema:PluginSource" => crate::workspace::PluginSource,
    "schema:PluginWorker" => crate::workspace::PluginWorker,
}

/// Schemas that are not a single contract type.
fn named_schema_value(name: &str) -> Option<&'static Schema> {
    use std::sync::OnceLock;
    static ID: OnceLock<Schema> = OnceLock::new();
    static CREDENTIAL_KIND: OnceLock<Schema> = OnceLock::new();
    static SECRET_REF: OnceLock<Schema> = OnceLock::new();
    static PROVIDER: OnceLock<Schema> = OnceLock::new();
    static MEMORY_ASSESS: OnceLock<Schema> = OnceLock::new();
    static MEMORY_SEARCH: OnceLock<Schema> = OnceLock::new();
    match name {
        "schema:ToolSecretRefSchema" => Some(SECRET_REF.get_or_init(crate::tools::tool_secret_ref_schema)),
        "schema:ProjectIntegrationProvider" => Some(PROVIDER.get_or_init(crate::domain::project_integration_provider_schema)),
        "schema:MemoryAssessSchema" => Some(MEMORY_ASSESS.get_or_init(|| {
            Schema::with_tag("operation", "assess", <crate::memory::MemoryAssess as Contract>::schema())
        })),
        "schema:MemorySearchSchema" => Some(MEMORY_SEARCH.get_or_init(|| {
            Schema::with_tag("operation", "search", <crate::memory::MemorySearch as Contract>::schema())
        })),
        "schema:Id" => Some(ID.get_or_init(|| Schema::string().min(1usize))),
        "schema:HarnessCredentialKindSchema" => {
            Some(CREDENTIAL_KIND.get_or_init(crate::harness_credentials::harness_credential_kind_schema))
        }
        _ => None,
    }
}

/// The Rust schema for a fixture name (`schema:…`, `command:…`, `event:…`).
pub fn named_schema(name: &str) -> Option<&'static Schema> {
    if let Some(kind) = name.strip_prefix("command:") {
        return crate::commands::command_payload_schema(kind);
    }
    if let Some(kind) = name.strip_prefix("event:") {
        return crate::events::event_payload_schema(kind);
    }
    named_type(name).or_else(|| named_schema_value(name))
}

/* ------------------------------------------------------------------ */
/* Constants                                                           */
/* ------------------------------------------------------------------ */

/// `Record<Enum, string>` label maps, rebuilt from the Rust enum.
fn labels<T: Copy>(all: &[T], wire: fn(T) -> &'static str, label: impl Fn(T) -> String) -> serde_json::Value {
    serde_json::Value::Object(all.iter().map(|value| (wire(*value).to_string(), serde_json::Value::String(label(*value)))).collect())
}

fn value<T: serde::Serialize>(value: T) -> serde_json::Value {
    serde_json::to_value(value).expect("a constant serialises")
}

macro_rules! constants {
    ($($name:literal => $value:expr),* $(,)?) => {
        /// Every exported TypeScript constant's Rust value, by name.
        pub const CONSTANT_NAMES: &[&str] = &[$($name),*];

        /// The Rust value of one exported TypeScript constant, as JSON.
        pub fn constant(name: &str) -> Option<serde_json::Value> {
            match name {
                $($name => Some(value($value)),)*
                _ => None,
            }
        }
    };
}

use crate::*;

constants! {
    "DISCOVERY_ACCESS_ACTION" => discovery::DISCOVERY_ACCESS_ACTION,
    "INVESTIGATE_APPROVAL_ACTIONS" => investigate::INVESTIGATE_APPROVAL_ACTIONS,
    "ACTIVE_WORKSTREAM_STATUSES" => workstream_presentation::ACTIVE_WORKSTREAM_STATUSES,
    "SIDEBAR_GROUPS" => workstream_presentation::SidebarGroup::WIRE,
    "WORKSTREAM_STATES" => workstream_presentation::WorkstreamState::WIRE,
    "WORKSTREAM_STATE_LABELS" => workstream_presentation::workstream_state_labels(),
    "INVESTIGATION_BEHAVIORS" => investigate::INVESTIGATION_BEHAVIORS,
    "INVESTIGATION_BEHAVIOR_LABELS" => investigate::investigation_behavior_labels(),
    "INVESTIGATION_HOOK_KEY" => investigate::INVESTIGATION_HOOK_KEY,
    "INVESTIGATION_LEVEL_LABELS" => investigate::investigation_level_labels(),
    "INVESTIGATION_MODES" => investigate::INVESTIGATION_MODES,
    "INVESTIGATION_MODE_KEY" => investigate::INVESTIGATION_MODE_KEY,
    "INVESTIGATION_MODE_LABELS" => investigate::investigation_mode_labels(),
    "INVESTIGATION_OUTPUT_LIMIT" => investigate::INVESTIGATION_OUTPUT_LIMIT,
    "INVESTIGATION_REACHES" => investigate::INVESTIGATION_REACHES,
    "INVESTIGATION_REACH_LABELS" => investigate::investigation_reach_labels(),
    "INVESTIGATION_RULE_LEVELS" => investigate::INVESTIGATION_RULE_LEVELS,
    "INVESTIGATION_TARGET_STATE_LABELS" => investigate::investigation_target_state_labels(),
    "INVESTIGATION_TARGET_KINDS" => investigate::INVESTIGATION_TARGET_KINDS,
    "INVESTIGATION_TARGET_KIND_LABELS" => investigate::investigation_target_kind_labels(),
    "INVESTIGATION_LOGIN_PROGRAMS" => investigate::investigation_login_programs(),
    "INVESTIGATION_LOGINS" => investigate::investigation_logins(),
    "INVESTIGATION_CREDENTIAL_ENV" => investigate::INVESTIGATION_CREDENTIAL_ENV,
    "CONTROL_PLANE_TARGET_NAME" => investigate::CONTROL_PLANE_TARGET_NAME,
    "CONTROL_PLANE_VIEWS" => investigate::CONTROL_PLANE_VIEWS,
    "CONTROL_PLANE_VIEW_LABELS" => investigate::control_plane_view_labels(),
    "LIVE_READ_VERBS" => investigate::live_read_verbs(),
    "LIVE_WRITE_VERBS" => investigate::live_write_verbs(),
    "LIVE_READ_PREFIXES" => investigate::live_read_prefixes(),
    "LIVE_WRITE_PREFIXES" => investigate::live_write_prefixes(),
    "LIVE_HTTP_DATA_FLAGS" => investigate::live_http_data_flags(),
    "LIVE_READ_METHODS" => investigate::live_read_methods(),
    "LIVE_WRITE_REASON" => investigate::LIVE_WRITE_REASON,
    "LIVE_READ_REASON" => investigate::LIVE_READ_REASON,
    "SQL_WRITE_WORDS" => investigate::sql_write_words(),
    "SQL_READ_STARTS" => investigate::sql_read_starts(),
    "READ_ONLY_COMMANDS" => investigate::read_only_commands(),
    "READ_ONLY_FILE_COMMANDS" => investigate::read_only_file_commands(),
    "READ_ONLY_SYSTEM_COMMANDS" => investigate::read_only_system_commands(),
    "REDACTED" => investigate::REDACTED,
    "ACCESS_APPROVAL_ACTIONS" => access_grants::ACCESS_APPROVAL_ACTIONS,
    "ACCESS_GRANT_STATE_LABELS" => access_grants::access_grant_state_labels(),
    "ACCESS_SETUP_MODES" => access_grants::ACCESS_SETUP_MODES,
    "ACCESS_WRITE_NEVER_RETAINED" => access_grants::ACCESS_WRITE_NEVER_RETAINED,
    "ACCESS_TOKEN_SAFETY_MARGIN_MS" => credential_broker::ACCESS_TOKEN_SAFETY_MARGIN_MS,
    "APPROVED_PERMISSIONS" => workspace::APPROVED_PERMISSIONS,
    "BROKER_REFRESH_BUDGET_MS" => credential_broker::BROKER_REFRESH_BUDGET_MS,
    "BUILTIN_PLUGINS" => workspace::builtin_plugins(),
    "CONTRIBUTION_KINDS" => workspace::CONTRIBUTION_KINDS,
    "DEFAULT_LAYOUT" => workspace::default_layout(),
    "DEFAULT_PROJECT_WORKFLOW" => project_workflow::default_project_workflow(),
    "LEGACY_LINK_TRIGGERS" => workflow_events::legacy_link_triggers_value(),
    "PROJECT_WORKFLOW_KEY" => project_workflow::PROJECT_WORKFLOW_KEY,
    "PROJECT_WORKFLOW_MAX_LINKS" => project_workflow::PROJECT_WORKFLOW_MAX_LINKS,
    "PROJECT_WORKFLOW_MAX_NODES" => project_workflow::PROJECT_WORKFLOW_MAX_NODES,
    "DEFAULT_AGENTS_PER_COMPUTER" => computers::DEFAULT_AGENTS_PER_COMPUTER,
    "MAX_AGENTS_PER_COMPUTER" => computers::MAX_AGENTS_PER_COMPUTER,
    "INTEGRATIONS_SLOT" => workspace::INTEGRATIONS_SLOT,
    "MANIFEST_VERSION" => workspace::MANIFEST_VERSION,
    "PERMISSION_AGENTS_EXTEND" => workspace::PERMISSION_AGENTS_EXTEND,
    "PERMISSION_WORKER_EXECUTE" => workspace::PERMISSION_WORKER_EXECUTE,
    "PLUGIN_MANIFEST_FILE" => workspace::PLUGIN_MANIFEST_FILE,
    "SERVER_PLUGIN_API_VERSION" => workspace::SERVER_PLUGIN_API_VERSION,
    "VIEW_PLACEMENTS" => workspace::VIEW_PLACEMENTS,
    "WORKER_PLUGIN_API_VERSION" => workspace::WORKER_PLUGIN_API_VERSION,
    "WORKFLOW_EVENT_TYPES" => workflow_events::WORKFLOW_EVENT_TYPES,
    "A2UI_PROMPT" => prompt_parts::a2ui_prompt(),
    "AEAD_NONCE_BYTES" => harness_credentials::AEAD_NONCE_BYTES,
    "AUTOMATIC_ROUTING" => routing::automatic_routing(),
    "AUTOPILOT_RULES" => prompt_parts::autopilot_rules(),
    "AUTO_APPROVE_TOOLS_KEY" => tool_approval::AUTO_APPROVE_TOOLS_KEY,
    "BILLING_MODES" => credential_broker::BillingMode::WIRE,
    "BREAKOUT_RULES" => prompt_parts::breakout_rules(),
    "CANVAS_RULES" => prompt_parts::canvas_rules(),
    "BREAKOUT_TOOLS" => prompt_parts::breakout_tools(),
    "BROKER_ERROR_CODES" => credential_broker::BrokerErrorCode::WIRE,
    "BROKER_REFRESH_AAD" => credential_broker::BROKER_REFRESH_AAD,
    "BROKER_UNAVAILABLE_MESSAGE" => credential_broker::BROKER_UNAVAILABLE_MESSAGE,
    "BUG_REPORT_CALLER_KINDS" => bug_report::BugReportCallerKind::WIRE,
    "BUG_REPORT_LABEL" => bug_report::BUG_REPORT_LABEL,
    "BUG_REPORT_MARKER" => bug_report::BUG_REPORT_MARKER,
    "BUG_REPORT_MAX_EARLIER" => bug_report::BUG_REPORT_MAX_EARLIER,
    "BUG_REPORT_MAX_ERRORS" => bug_report::BUG_REPORT_MAX_ERRORS,
    "BUG_REPORT_MAX_SCREENSHOT_BYTES" => bug_report::BUG_REPORT_MAX_SCREENSHOT_BYTES,
    "CHAT_AGENT_STREAM_TYPES" => chat::CHAT_AGENT_STREAM_TYPES,
    "CHAT_DELIVERY_RULES" => prompt_parts::chat_delivery_rules(),
    "COMMON_HARNESS_SETTINGS" => harnesses::common_harness_settings(),
    "CONDITION_MATCH" => routing::CONDITION_MATCH,
    "CONDITION_RISK" => routing::CONDITION_RISK,
    "CONFIGURATION_MASK" => configuration::CONFIGURATION_MASK,
    "CONFIGURATION_STATUSES" => configuration::CONFIGURATION_STATUSES,
    "CONFLICT_FIX_RULES" => prompt_parts::conflict_fix_rules(),
    "CORE_TOOL_HANDLERS" => tools::CORE_TOOL_HANDLERS,
    "CREDENTIAL_AAD" => harness_credentials::CREDENTIAL_AAD,
    "CREDENTIAL_AEAD_ALGORITHM" => harness_credentials::CREDENTIAL_AEAD_ALGORITHM,
    "DEFAULT_ACCESS_TOKEN_TTL_MS" => credential_broker::DEFAULT_ACCESS_TOKEN_TTL_MS,
    "DEFAULT_DESIGN_PACK_ID" => design_review::DEFAULT_DESIGN_PACK_ID,
    "DEFAULT_TOOL_APPROVAL_RULES" => tool_approval::default_tool_approval_rules(),
    "DESIGN_DECISION_HEADING" => planning::DESIGN_DECISION_HEADING,
    "DESIGN_DECISION_MAX_REASON" => planning::DESIGN_DECISION_MAX_REASON,
    "DESIGN_DEFAULT_COUNT" => design_review::DESIGN_DEFAULT_COUNT,
    "DESIGN_DEVIATION_RULE" => crate::constants::text("DESIGN_DEVIATION_RULE"),
    "DESIGN_GATES" => design_review::design_gates(),
    "DESIGN_INTENTS" => design_review::DesignIntent::WIRE,
    "DESIGN_INTENT_LABELS" => labels(design_review::DesignIntent::ALL, design_review::DesignIntent::as_str, |v| v.label().into()),
    "DESIGN_MAX_COUNT" => design_review::DESIGN_MAX_COUNT,
    "DESIGN_MOCK_RULE" => crate::constants::text("DESIGN_MOCK_RULE"),
    "DESIGN_MAX_QUESTIONS" => design_review::DESIGN_MAX_QUESTIONS,
    "DESIGN_MIN_COUNT" => design_review::DESIGN_MIN_COUNT,
    "DESIGN_MODE_DEFINITIONS" => design_review::design_mode_definitions(),
    "DESIGN_PHASES" => design_review::DesignPhase::WIRE,
    "DESIGN_PHASE_LABELS" => labels(design_review::DesignPhase::ALL, design_review::DesignPhase::as_str, |v| v.label().into()),
    "DESIGN_RULES" => prompt_parts::design_rules(),
    "DISCOVERY_RULES" => prompt_parts::discovery_rules(),
    "DESIGN_SESSION_STAGES" => design_review::DesignSessionStage::WIRE,
    "DESIGN_SESSION_STAGE_LABELS" => labels(design_review::DesignSessionStage::ALL, design_review::DesignSessionStage::as_str, |v| v.label().into()),
    "DESIGN_SKILL_PACKS" => design_review::design_skill_packs(),
    "DESIGN_STAGES" => design_review::DesignStage::WIRE,
    "DESIGN_STAGE_LABELS" => labels(design_review::DesignStage::ALL, design_review::DesignStage::as_str, |v| v.label().into()),
    "DESIGN_STAGE_PROMPTS" => labels(design_review::DesignStage::ALL, design_review::DesignStage::as_str, |v| design_review::design_stage_prompt(v).into()),
    "APPLICATIONS_MAX" => applications::APPLICATIONS_MAX,
    "APPLICATION_NAME_MAX" => applications::APPLICATION_NAME_MAX,
    "ENVIRONMENT_CHECK_STATE_LABELS" => labels(environments::EnvironmentCheckState::ALL, environments::EnvironmentCheckState::as_str, |v| v.label().into()),
    "ENVIRONMENT_HEALTH_LABELS" => labels(environments::EnvironmentHealth::ALL, environments::EnvironmentHealth::as_str, |v| v.label().into()),
    "ENVIRONMENT_KEY_MAX" => environments::ENVIRONMENT_KEY_MAX,
    "ENVIRONMENT_KINDS" => environments::ENVIRONMENT_KINDS,
    "ENVIRONMENT_KIND_LABELS" => labels(environments::EnvironmentKind::ALL, environments::EnvironmentKind::as_str, |v| v.label().into()),
    "ENVIRONMENT_LABEL_MAX" => environments::ENVIRONMENT_LABEL_MAX,
    "ENVIRONMENT_NAME_MAX" => environments::ENVIRONMENT_NAME_MAX,
    "ENVIRONMENT_REQUIREMENTS_MAX" => environments::ENVIRONMENT_REQUIREMENTS_MAX,
    "ENVIRONMENT_STALE_AFTER_MS" => environments::ENVIRONMENT_STALE_AFTER_MS as i64,
    "ENVIRONMENT_URL_MAX" => environments::ENVIRONMENT_URL_MAX,
    "ENVIRONMENT_VERSION_MAX" => environments::ENVIRONMENT_VERSION_MAX,
    "EVENT_TEXT_LIMITS" => events::EVENT_TEXT_LIMITS
        .iter()
        .map(|(kind, limits)| (kind.to_string(), limits.iter().map(|(field, max)| (field.to_string(), *max)).collect::<indexmap::IndexMap<_, _>>()))
        .collect::<indexmap::IndexMap<_, _>>(),
    "FALLBACK" => routing::FALLBACK,
    "FOLLOW_UP_MAX_COUNT" => follow_ups::FOLLOW_UP_MAX_COUNT,
    "FOLLOW_UP_MAX_LENGTH" => follow_ups::FOLLOW_UP_MAX_LENGTH,
    "GITHUB_INTERCEPTS" => github_access::github_intercepts(),
    "MAX_MEMORY_EVIDENCE" => memory_content::MAX_MEMORY_EVIDENCE,
    "MAX_MEMORY_STATEMENT" => memory_content::MAX_MEMORY_STATEMENT,
    "MAX_MEMORY_TAGS" => memory_content::MAX_MEMORY_TAGS,
    "MAX_MEMORY_TITLE" => memory_content::MAX_MEMORY_TITLE,
    "MEMORY_SEARCH_VECTOR_SQL" => memory_content::MEMORY_SEARCH_VECTOR_SQL,
    "OS_LABELS" => computers::os_labels(),
    "PLATFORM_ALIASES" => computers::platform_aliases(),
    "PLATFORM_LIMITS" => computers::platform_limit_table(),
    "HARNESS_DEFAULT_MODEL" => harness::HARNESS_DEFAULT_MODEL,
    "HARNESS_SETTING_KEYS" => harness_settings::HARNESS_SETTING_KEYS,
    "IMAGE_TOOL_PROMPT" => prompt_parts::image_tool_prompt(),
    "INPUT_CONTEXT" => routing::INPUT_CONTEXT,
    "INTENT_ACTIVITY_TYPES" => chat::INTENT_ACTIVITY_TYPES,
    "MAX_ATTACHMENTS" => attachments::MAX_ATTACHMENTS,
    "MAX_ATTACHMENT_BYTES" => attachments::MAX_ATTACHMENT_BYTES,
    "MAX_ATTACHMENT_TOTAL_BYTES" => attachments::MAX_ATTACHMENT_TOTAL_BYTES,
    "MAX_CAPTURE_NOTE" => visual_evidence::MAX_CAPTURE_NOTE,
    "MAX_CONFIGURATION_VALUE" => configuration::MAX_CONFIGURATION_VALUE,
    "MAX_IMAGE_CAPTION" => visual_evidence::MAX_IMAGE_CAPTION,
    "MAX_PROJECT_NOTE_BODY" => domain::MAX_PROJECT_NOTE_BODY,
    "MAX_PROJECT_NOTE_TITLE" => domain::MAX_PROJECT_NOTE_TITLE,
    "MAX_REPORTED_CHANGED_PATHS" => worker_protocol::MAX_REPORTED_CHANGED_PATHS,
    "MAX_RUN_IMAGES" => attachments::MAX_RUN_IMAGES,
    "MCP_DEFAULT_SCOPES" => mcp::MCP_DEFAULT_SCOPES,
    "MCP_SCOPES" => mcp::MCP_SCOPES,
    "MCP_SCOPE_LABELS" => labels(mcp::McpScope::ALL, mcp::McpScope::as_str, |v| v.label().into()),
    "MEMORY_CANDIDATE_PROMPT" => prompt_parts::memory_candidate_prompt(),
    "MEMORY_LIMITS" => memory::memory_limits(),
    "MEMORY_MAX_QUERY_TERMS" => memory::MEMORY_MAX_QUERY_TERMS,
    "MEMORY_QUERY_STOP_WORDS" => memory::MEMORY_QUERY_STOP_WORDS,
    "MEMORY_SOURCES" => memory::MEMORY_SOURCES,
    "MEMORY_STATUSES" => memory::MEMORY_STATUSES,
    "MODEL_TARGET" => routing::MODEL_TARGET,
    "NOTE_CAPTURE_STATUSES" => domain::NOTE_CAPTURE_STATUSES,
    "NOTE_CAPTURE_STATUS_LABELS" => labels(domain::NoteCaptureStatus::ALL, domain::NoteCaptureStatus::as_str, |v| v.label().into()),
    "PLANNING_CONTEXT_MAX_LINE_LENGTH" => planning::PLANNING_CONTEXT_MAX_LINE_LENGTH,
    "PLANNING_RULES" => prompt_parts::planning_rules(),
    "PLANNING_TOOLS" => prompt_parts::planning_tools(),
    "PLANNING_TRANSCRIPT_TYPES" => chat::PLANNING_TRANSCRIPT_TYPES,
    "PM_HANDLED_OPERATIONS" => pm_reports::PM_HANDLED_OPERATIONS,
    "PM_OPERATION_LABELS" => labels(pm_reports::PmOperation::ALL, pm_reports::PmOperation::as_str, |v| v.label().into()),
    "PM_REPORTABLE_EVENT_TYPES" => pm_reports::PM_REPORTABLE_EVENT_TYPES,
    "PM_REPORT_EVENT" => pm_reports::PM_REPORT_EVENT,
    "PM_REPORT_RULES" => pm_reports::pm_report_rules(),
    "PROJECT_NOTE_EXCERPT_LENGTH" => domain::PROJECT_NOTE_EXCERPT_LENGTH,
    "PROJECT_NOTE_STATUSES" => domain::PROJECT_NOTE_STATUSES,
    "PROJECT_NOTE_STATUS_LABELS" => labels(domain::ProjectNoteStatus::ALL, domain::ProjectNoteStatus::as_str, |v| v.label().into()),
    "PROJECT_STAGES" => domain::PROJECT_STAGES,
    "PROJECT_STAGE_LABELS" => labels(domain::ProjectStage::ALL, domain::ProjectStage::as_str, |v| v.label().into()),
    "PROJECT_TASK_KINDS" => domain::PROJECT_TASK_KINDS,
    "PROJECT_TASK_KIND_LABELS" => labels(domain::ProjectTaskKind::ALL, domain::ProjectTaskKind::as_str, |v| v.label().into()),
    "PROJECT_TASK_STATUSES" => domain::PROJECT_TASK_STATUSES,
    "PROMPT_PARTS" => prompt_parts::PromptPartId::ALL
        .iter()
        .filter_map(|part| prompt_parts::prompt_part(*part).map(|text| (part.as_str(), text)))
        .collect::<indexmap::IndexMap<_, _>>(),
    "PULL_REQUEST_SKILL" => pr_skill::pull_request_skill(),
    "PULL_REQUEST_TOOL_PROMPT" => prompt_parts::pull_request_tool_prompt(),
    "REVIEW_RULES" => prompt_parts::review_rules(),
    "RECOVERY_AAD" => harness_credentials::RECOVERY_AAD,
    "PROJECT_VAULT_AAD" => project_vault::PROJECT_VAULT_AAD,
    "PROJECT_VAULT_MAX_FILE_BYTES" => project_vault::PROJECT_VAULT_MAX_FILE_BYTES,
    "PROJECT_VAULT_MAX_TOTAL_BYTES" => project_vault::PROJECT_VAULT_MAX_TOTAL_BYTES,
    "PROJECT_VAULT_MAX_FILES" => project_vault::PROJECT_VAULT_MAX_FILES,
    "PROJECT_VAULT_MAX_PATH" => project_vault::PROJECT_VAULT_MAX_PATH,
    "PROJECT_VAULT_PATH_CASES" => constants::value("PROJECT_VAULT_PATH_CASES"),
    "RECOVERY_AEAD_ALGORITHM" => harness_credentials::RECOVERY_AEAD_ALGORITHM,
    "RECOVERY_INFO" => harness_credentials::RECOVERY_INFO,
    "RECOVERY_KEY_BYTES" => harness_credentials::RECOVERY_KEY_BYTES,
    "RECOVERY_KEY_HEX_GROUP" => harness_credentials::RECOVERY_KEY_HEX_GROUP,
    "RECOVERY_KEY_PREFIX" => harness_credentials::RECOVERY_KEY_PREFIX,
    "RECOVERY_SALT_BYTES" => harness_credentials::RECOVERY_SALT_BYTES,
    "REFRESH_TOKEN_REFUSAL" => harness_credentials::REFRESH_TOKEN_REFUSAL,
    "RELEASE_STATUS_LABELS" => labels(environments::ReleaseStatus::ALL, environments::ReleaseStatus::as_str, |v| v.label().into()),
    "RUNTIME_APPROVAL_STATES" => runtime_identity::RUNTIME_APPROVAL_STATES,
    "RUNTIME_FINGERPRINT_BYTES" => runtime_identity::RUNTIME_FINGERPRINT_BYTES,
    "RUNTIME_FINGERPRINT_DOMAIN" => runtime_identity::RUNTIME_FINGERPRINT_DOMAIN,
    "RUNTIME_FINGERPRINT_GROUP_SIZE" => runtime_identity::RUNTIME_FINGERPRINT_GROUP_SIZE,
    "RUNTIME_FINGERPRINT_PREFIX" => runtime_identity::RUNTIME_FINGERPRINT_PREFIX,
    "RUNTIME_KEY_ALGORITHM" => runtime_identity::RUNTIME_KEY_ALGORITHM,
    "RUNTIME_PUBLIC_KEY_BYTES" => runtime_identity::RUNTIME_PUBLIC_KEY_BYTES,
    "RUNTIME_PUBLIC_KEY_PREFIX" => runtime_identity::RUNTIME_PUBLIC_KEY_PREFIX,
    "SEALED_BOX_ALGORITHM" => harness_credentials::SEALED_BOX_ALGORITHM,
    "SELECT_JEV" => routing::SELECT_JEV,
    "STREAM_HINT_KINDS" => stream::STREAM_HINT_KINDS,
    "STREAM_NOTIFY_CHANNEL" => stream::STREAM_NOTIFY_CHANNEL,
    "SUPERVISOR_ID" => supervisor::SUPERVISOR_ID,
    "SUPERVISOR_LIMITS" => supervisor::SUPERVISOR_LIMITS,
    "SUPERVISOR_RULES" => prompt_parts::supervisor_rules(),
    "TERMINAL_REFRESH_ERROR_CODES" => credential_broker::TERMINAL_REFRESH_ERROR_CODES,
    "TOOL_ENV_SECRET_NAMES" => tools::TOOL_ENV_SECRET_NAMES,
    "TOOL_INTEGRATION_SECRET_FIELDS" => tools::TOOL_INTEGRATION_SECRET_FIELDS,
    "TOOL_PARAMETER_TYPES" => tools::TOOL_PARAMETER_TYPES,
    "TOOL_ROLES" => tools::TOOL_ROLES,
    "TOOL_ROLE_LABELS" => labels(tools::ToolRole::ALL, tools::ToolRole::as_str, |v| v.label().into()),
    "TOOL_SCOPE_KINDS" => tools::TOOL_SCOPE_KINDS,
    "VAULT_KEY_BYTES" => harness_credentials::VAULT_KEY_BYTES,
    "VOICE_CHAT_ID" => voice::VOICE_CHAT_ID,
    "VOICE_FILLER" => voice::VOICE_FILLER,
    "VOICE_ROUTE_REASONS" => voice::VOICE_ROUTE_REASONS,
    "VOICE_RULES" => prompt_parts::voice_rules(),
    "VOICE_PENDING_SPOKEN" => voice::VOICE_PENDING_SPOKEN,
    "VOICE_SENTENCES" => voice::VOICE_SENTENCES.iter().copied().collect::<indexmap::IndexMap<_, _>>(),
    "VOICE_VIEW_SYNONYMS" => voice::VOICE_VIEW_SYNONYMS.iter().copied().collect::<indexmap::IndexMap<_, _>>(),
    "VOICE_TARGET_REQUIRED" => voice::VoiceTargetKind::ALL
        .iter()
        .map(|kind| (kind.as_str(), kind.required()))
        .collect::<indexmap::IndexMap<_, _>>(),
    "WORKER_PROTOCOL_VERSION" => worker_protocol::WORKER_PROTOCOL_VERSION,
    "WORKSTREAM_ACTIVITY_TYPES" => chat::WORKSTREAM_ACTIVITY_TYPES,
}
