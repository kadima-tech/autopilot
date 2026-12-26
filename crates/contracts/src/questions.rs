//! What an agent asks a person while it works: one question, with options to choose from or room for an answer in words.

use serde_json::{json, Value};

use crate::discovery::DISCOVERY_OPTIONS_MAX;
use crate::{contract, js, view};

pub const AGENT_QUESTION_ACTION: &str = "agent_question";
pub const ASK_COMMAND: &str = "autopilot ask";

pub const QUESTION_MAX: usize = 300;
pub const QUESTION_DETAIL_MAX: usize = 4000;
pub const QUESTION_OPTION_MAX: usize = 200;
pub const QUESTION_OPTION_DETAIL_MAX: usize = 1000;

#[contract]
pub struct QuestionOptionInput {
    #[contract(trim, min(1, "An option needs a title"), max = QUESTION_OPTION_MAX)]
    pub title: String,
    #[contract(trim, max = QUESTION_OPTION_DETAIL_MAX)]
    pub detail: Option<String>,
}

fn a_choice(value: &Value) -> Vec<crate::schema::Issue> {
    let alone = value.get("options").and_then(Value::as_array).is_some_and(|options| options.len() == 1);
    let issue = || crate::schema::Issue::custom(vec![crate::schema::PathSegment::from("options")], "Give at least two options, or none for an answer in words");
    alone.then(issue).into_iter().collect()
}

/// A question to the user, as the tool `ask_user` takes it.
#[contract(refine = a_choice)]
pub struct AgentQuestionInput {
    #[contract(trim, min(1, "Say what you want to know with question"), max = QUESTION_MAX)]
    pub question: String,
    #[contract(trim, max = QUESTION_DETAIL_MAX)]
    pub detail: Option<String>,
    #[contract(max = DISCOVERY_OPTIONS_MAX as usize)]
    pub options: Option<Vec<QuestionOptionInput>>,
}

/// One answer an agent offers to its question.
#[view]
pub struct QuestionOption {
    /// What an answer names it by, from 1.
    pub number: i64,
    pub title: String,
    pub detail: String,
}

/// A question as its approval's scope keeps it.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentQuestion {
    pub question: String,
    pub options: Vec<QuestionOption>,
}

impl AgentQuestionInput {
    pub fn asked(&self) -> AgentQuestion {
        let options = self.options.iter().flatten().zip(1..);
        AgentQuestion {
            question: self.question.clone(),
            options: options.map(|(option, number)| QuestionOption { number, title: option.title.clone(), detail: option.detail.clone().unwrap_or_default() }).collect(),
        }
    }
}

impl AgentQuestion {
    pub fn of_scope(scope: &Value) -> AgentQuestion {
        AgentQuestion {
            question: scope.get("question").and_then(Value::as_str).unwrap_or_default().to_string(),
            options: scope.get("options").and_then(|options| serde_json::from_value(options.clone()).ok()).unwrap_or_default(),
        }
    }

    pub fn scope(&self) -> Value {
        json!({ "question": self.question, "options": self.options, "answerLabel": if self.options.is_empty() { "Answer" } else { "Answer in your own words" }, "alwaysAsk": true })
    }

    fn option(&self, number: Option<i64>) -> Option<&QuestionOption> {
        self.options.iter().find(|option| Some(option.number) == number)
    }

    /// Why this is not an answer.
    pub fn problem(&self, option: Option<i64>, note: Option<&str>) -> Option<String> {
        match option {
            Some(number) if self.options.is_empty() => Some(format!("This question has no options, so there is no option {number}. Answer it with a note.")),
            Some(number) if self.option(option).is_none() => Some(format!("There is no option {number}; choose 1 to {}.", self.options.len())),
            None if note.is_none_or(|note| js::trim(note).is_empty()) => Some(if self.options.is_empty() { "Write an answer." } else { "Choose one of the options, or write an answer." }.to_string()),
            _ => None,
        }
    }

    /// The answer in a few words.
    pub fn answer(&self, option: Option<i64>, note: Option<&str>) -> String {
        let note = note.map(js::trim).unwrap_or_default();
        match self.option(option) {
            Some(chosen) if note.is_empty() => chosen.title.clone(),
            Some(chosen) => format!("{} — {note}", chosen.title),
            None => note.to_string(),
        }
    }

    /// The answer as the agent that asked reads it.
    pub fn told(&self, answered: bool, option: Option<i64>, note: Option<&str>) -> String {
        let note = note.map(js::trim).filter(|note| !note.is_empty());
        let mut lines = match (answered, self.option(option)) {
            (true, Some(chosen)) => {
                let detail = if chosen.detail.is_empty() { String::new() } else { format!(" ({})", chosen.detail) };
                vec![format!("The user chose option {}: {}{detail}", chosen.number, chosen.title)]
            }
            (true, None) => return format!("The user answered: {}", note.unwrap_or_default()),
            (false, _) => vec!["The user leaves this to you: decide it yourself and state your assumption.".to_string()],
        };
        lines.extend(note.map(|note| format!("They added: {note}")));
        lines.join("\n\n")
    }

    /// The message that starts the next run when the one that asked is over.
    pub fn delivered(&self, told: &str) -> String {
        format!("You asked: {}\n\n{told}", self.question)
    }
}

pub fn question_waiting(id: &str) -> String {
    format!(
        "Nobody has answered yet. Run `{ASK_COMMAND} --wait {id}` to keep waiting. When nothing is left to do without the answer, end your turn instead: the answer starts your next one, in this conversation."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(value: Value) -> Result<AgentQuestion, String> {
        crate::parse::<AgentQuestionInput>(&value).map(|input| input.asked()).map_err(|error| error.message().to_string())
    }

    fn device() -> AgentQuestion {
        asked(json!({ "question": " Test on what? ", "options": [{ "title": "Emulator", "detail": "No camera" }, { "title": "Physical device" }] })).unwrap()
    }

    #[test]
    fn a_question_has_a_choice_or_none() {
        assert_eq!((device().question.as_str(), device().options[1].number), ("Test on what?", 2));
        assert!(asked(json!({ "question": "Which name?" })).unwrap().options.is_empty());
        assert!(asked(json!({ "question": "Go on?", "options": [{ "title": "Yes" }] })).unwrap_err().contains("at least two"));
        assert!(asked(json!({ "question": " " })).unwrap_err().contains("question"));
        assert_eq!(AgentQuestion::of_scope(&device().scope()), device());
    }

    #[test]
    fn an_answer_is_an_option_or_words() {
        let (choice, open) = (device(), asked(json!({ "question": "Which name?" })).unwrap());
        assert_eq!(choice.problem(Some(2), None), None);
        assert_eq!(choice.problem(None, Some("Both")), None);
        assert!(choice.problem(Some(3), None).unwrap().contains("choose 1 to 2"));
        assert!(choice.problem(None, Some(" ")).unwrap().contains("Choose one"));
        assert!(open.problem(Some(1), None).unwrap().contains("no options"));
        assert!(open.problem(None, None).unwrap().contains("Write an answer"));
    }

    #[test]
    fn the_agent_reads_the_option_and_what_was_added() {
        let choice = device();
        assert_eq!(choice.told(true, Some(1), Some("The Pixel one")), "The user chose option 1: Emulator (No camera)\n\nThey added: The Pixel one");
        assert_eq!(choice.told(true, None, Some("Both")), "The user answered: Both");
        assert!(choice.told(false, None, Some("No time")).ends_with("They added: No time"));
        assert_eq!(choice.answer(Some(1), Some("The Pixel one")), "Emulator — The Pixel one");
        assert!(choice.delivered("The user answered: Both").starts_with("You asked: Test on what?\n\n"));
    }
}
