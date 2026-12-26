use super::ChatWidgetData;
use autopilot_contracts::discovery::DISCOVERY_CHOICE_ACTION;
use autopilot_contracts::questions::AGENT_QUESTION_ACTION;
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ChoiceOption {
    pub number: u32,
    pub title: String,
    /// What an agent's question says about it; the other fields describe an approach of a discovery.
    pub detail: String,
    pub size: String,
    pub changes: String,
    pub manual: String,
    pub has_manual_steps: bool,
    pub repositories: String,
    pub risk: Option<String>,
    pub breaks: Option<String>,
}

impl ChoiceOption {
    pub fn facts(&self) -> Vec<&str> {
        [Some(self.detail.as_str()), Some(self.changes.as_str()), Some(self.manual.as_str()), Some(self.repositories.as_str()), self.risk.as_deref()]
            .into_iter()
            .flatten()
            .filter(|fact| !fact.is_empty())
            .collect()
    }

    pub fn tags(&self) -> Vec<(&'static str, &'static str)> {
        let mut tags = Vec::new();
        if self.has_manual_steps {
            tags.push(("needs_action", "Manual steps"));
        }
        if self.breaks.is_some() {
            tags.push(("failed", "Breaks a constraint"));
        }
        tags
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoveryChoice {
    pub title: String,
    pub detail: String,
    pub constraints: Vec<String>,
    pub options: Vec<ChoiceOption>,
    pub own_label: String,
    pub own_hint: &'static str,
}

impl DiscoveryChoice {
    pub fn from_data(data: &ChatWidgetData) -> Option<Self> {
        let own_hint = match data.text("action").as_str() {
            DISCOVERY_CHOICE_ACTION => "Describe another approach; the agent continues with it.",
            AGENT_QUESTION_ACTION => "The agent goes on with what you write.",
            _ => return None,
        };
        let scope = data.data.get("scope").cloned().unwrap_or(Value::Null);
        let options: Vec<ChoiceOption> = scope
            .get("options")
            .and_then(Value::as_array)
            .map(|options| options.iter().filter_map(|option| serde_json::from_value(option.clone()).ok()).collect())
            .unwrap_or_default();
        let constraints = scope
            .get("constraints")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        Some(Self {
            title: data.text("title"),
            detail: data.text("detail"),
            constraints,
            options,
            own_label: data.approval_answer_label().unwrap_or_else(|| "Write your own".to_owned()),
            own_hint,
        })
    }

    pub fn constraints_line(&self) -> Option<String> {
        constraints_line(&self.constraints)
    }
}

pub fn constraints_line(constraints: &[String]) -> Option<String> {
    (!constraints.is_empty()).then(|| {
        let quoted: Vec<String> = constraints.iter().map(|c| format!("\"{c}\"")).collect();
        format!("Your constraints: {}", quoted.join("; "))
    })
}

const CHOOSE_DECISION: &str = "choose:";

pub fn choose_decision(number: u32) -> String {
    format!("{CHOOSE_DECISION}{number}")
}

pub fn chosen_option(decision: &str) -> Option<u32> {
    decision.strip_prefix(CHOOSE_DECISION)?.parse().ok().filter(|number| *number > 0)
}

pub fn choose_label(option: &ChoiceOption) -> String {
    format!("Choose {}", option.number)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn data(value: Value) -> ChatWidgetData {
        ChatWidgetData { data: value, ..Default::default() }
    }

    fn card() -> Value {
        json!({
            "approvalId": "apv_1",
            "action": "discovery_choice",
            "title": "Choose how to solve this ticket",
            "detail": "P3009 blocks deploys.",
            "scope": {
                "projectTaskId": "ptask_1",
                "answerLabel": "Write your own",
                "constraints": ["No database operations by hand"],
                "options": [
                    {
                        "number": 1, "title": "No-op migration plus a runbook", "size": "Small",
                        "changes": "Changes: Marks it applied.", "manual": "You would still do by hand: Run migrate resolve",
                        "hasManualSteps": true, "repositories": "Repositories: iam-service", "risk": null,
                        "breaks": "Breaks your constraint: \"No database operations by hand\""
                    },
                    {
                        "number": 2, "title": "Resolve mode in the migration runner", "size": "Medium",
                        "changes": "Changes: Adds a resolve mode.", "manual": "No manual steps: nothing is left for a person to do by hand.",
                        "hasManualSteps": false, "repositories": "Repositories: iam-service, migration-runner, deploy-config",
                        "risk": "Risk: Shared runner.", "breaks": null
                    }
                ]
            }
        })
    }

    #[test]
    fn a_choice_card_reads_every_option_in_the_servers_words() {
        let choice = DiscoveryChoice::from_data(&data(card())).expect("a choice");
        assert_eq!(choice.options.len(), 2);
        assert_eq!(choice.own_label, "Write your own");
        assert_eq!(choice.constraints_line().as_deref(), Some("Your constraints: \"No database operations by hand\""));
        let manual = &choice.options[0];
        assert_eq!(manual.tags(), vec![("needs_action", "Manual steps"), ("failed", "Breaks a constraint")]);
        assert_eq!(manual.facts(), vec!["Changes: Marks it applied.", "You would still do by hand: Run migrate resolve", "Repositories: iam-service"]);
        let clean = &choice.options[1];
        assert!(clean.tags().is_empty());
        assert_eq!(clean.facts().last(), Some(&"Risk: Shared runner."));
        assert_eq!(choose_label(clean), "Choose 2");
    }

    #[test]
    fn a_question_of_an_agent_is_a_choice_card() {
        let asked = autopilot_contracts::questions::AgentQuestion {
            question: "Test on what?".into(),
            options: vec![autopilot_contracts::questions::QuestionOption { number: 1, title: "Emulator".into(), detail: "No camera".into() }],
        };
        let card = json!({ "action": "agent_question", "title": "Test on what?", "scope": asked.scope() });
        let choice = DiscoveryChoice::from_data(&data(card)).expect("a choice");
        assert_eq!((choice.options[0].facts(), choice.own_label.as_str()), (vec!["No camera"], "Answer in your own words"));
    }

    #[test]
    fn only_a_question_is_a_choice_card() {
        assert_eq!(DiscoveryChoice::from_data(&data(json!({ "action": "discovery_access", "scope": {} }))), None);
        let bare = DiscoveryChoice::from_data(&data(json!({ "action": "discovery_choice" }))).expect("a choice");
        assert!(bare.options.is_empty());
        assert_eq!(bare.constraints_line(), None);
    }

    #[test]
    fn a_choose_decision_names_the_option_by_number() {
        assert_eq!(chosen_option(&choose_decision(2)), Some(2));
        assert_eq!(chosen_option("choose:0"), None);
        assert_eq!(chosen_option("approve"), None);
        assert_eq!(chosen_option("choose:x"), None);
    }
}
