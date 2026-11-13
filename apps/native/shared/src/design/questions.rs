//! Questions a design turn stopped on instead of producing its stage, and the
//! reply that answers them. The reviewer picks options, writes in their own
//! words, or both; the reply is an ordinary design message, so the next run
//! receives it as feedback.

use crate::chat::{ChatEntry, ChatEntryKind, ChatRole, ChatWidgetData, WidgetKind};
use crate::de;
use serde::Deserialize;
use serde_json::json;

/// The widget kind of the answer form pinned above the composer.
pub const ANSWER_QUESTIONS: &str = "design.answer";

pub const FORM_LABEL: &str = "questions";
pub const FORM_TITLE: &str = "The design agent needs your input before it continues";
pub const FORM_HINT: &str =
    "Pick an option, write your own answer, or both. Anything left blank keeps the agent's assumption.";
pub const SEND_ANSWERS: &str = "Send answers";
pub const TEXT_PLACEHOLDER: &str = "Your answer";
pub const DETAIL_PLACEHOLDER: &str = "Add detail (optional)";
pub const WAITING: &str = "The design agent is waiting for your answers.";
pub const ANSWERED: &str = "Answered";
pub const OPEN: &str = "Open questions for you";
pub const PICK_MANY: &str = "Pick all that apply.";

/// What the agent will do if the question is left blank, as the form says it.
pub fn assumption_line(question: &DesignQuestion) -> Option<String> {
    let assumption = question.assumption.trim();
    (!assumption.is_empty()).then(|| format!("If unanswered: {assumption}"))
}

const INTRO: &str = "Answers to your questions:";
const UNANSWERED: &str = "No answer — go with your stated assumption.";
/// How much of a question a reply quotes, so a long reply-as-question stays readable.
const QUOTE_LIMIT: usize = 200;

/// `DesignQuestion` from the contract.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesignQuestion {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub prompt: String,
    #[serde(deserialize_with = "de::vec")]
    pub options: Vec<String>,
    #[serde(deserialize_with = "de::flag")]
    pub multiple: bool,
    #[serde(deserialize_with = "de::opt")]
    pub allow_text: Option<bool>,
    #[serde(deserialize_with = "de::string")]
    pub assumption: String,
}

impl DesignQuestion {
    /// Free text is on unless the agent turned it off for a choice question.
    pub fn takes_text(&self) -> bool {
        self.options.is_empty() || self.allow_text != Some(false)
    }

    pub fn placeholder(&self) -> &'static str {
        if self.options.is_empty() {
            TEXT_PLACEHOLDER
        } else {
            DETAIL_PLACEHOLDER
        }
    }
}

/// One question's answer as the reviewer is giving it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Answer {
    /// Option indices, ascending.
    pub picked: Vec<usize>,
    pub text: String,
}

impl Answer {
    /// Pick or unpick option `ix`; a single-choice question keeps at most one.
    pub fn toggle(&mut self, ix: usize, multiple: bool) {
        if let Some(at) = self.picked.iter().position(|picked| *picked == ix) {
            self.picked.remove(at);
        } else if multiple {
            self.picked.push(ix);
            self.picked.sort_unstable();
        } else {
            self.picked = vec![ix];
        }
    }

    pub fn is_picked(&self, ix: usize) -> bool {
        self.picked.contains(&ix)
    }

    pub fn is_empty(&self) -> bool {
        self.picked.is_empty() && self.text.trim().is_empty()
    }

    fn line(&self, question: &DesignQuestion) -> String {
        let picks: Vec<&str> = self
            .picked
            .iter()
            .filter_map(|ix| question.options.get(*ix).map(String::as_str))
            .collect();
        let text = self.text.trim();
        match (picks.is_empty(), text.is_empty()) {
            (true, true) => UNANSWERED.to_owned(),
            (false, true) => picks.join(", "),
            (true, false) => text.to_owned(),
            (false, false) => format!("{}. {text}", picks.join(", ")),
        }
    }
}

fn quote(prompt: &str) -> String {
    let first = prompt
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let cut: String = first.chars().take(QUOTE_LIMIT).collect();
    if cut.len() < first.len() || prompt.trim() != first {
        format!("{}…", cut.trim_end())
    } else {
        cut
    }
}

/// The reply that answers `questions`, or None while nothing is answered.
pub fn answer_message(questions: &[DesignQuestion], answers: &[Answer]) -> Option<String> {
    if answers.iter().all(Answer::is_empty) {
        return None;
    }
    let blank = Answer::default();
    let lines: Vec<String> = questions
        .iter()
        .enumerate()
        .map(|(ix, question)| {
            let answer = answers.get(ix).unwrap_or(&blank);
            format!(
                "{}. {}\n   {}",
                ix + 1,
                quote(&question.prompt),
                answer.line(question)
            )
        })
        .collect();
    Some(format!("{INTRO}\n\n{}", lines.join("\n")))
}

/// The answer form's pinned entry, for the turn that asked.
pub fn answer_entry(turn_id: &str) -> ChatEntry {
    ChatEntry {
        key: format!("design-answer:{turn_id}"),
        role: ChatRole::System,
        kind: ChatEntryKind::Widget,
        widget: Some(ChatWidgetData {
            kind: WidgetKind::Other(ANSWER_QUESTIONS.to_owned()),
            data: json!({ "turnId": turn_id }),
        }),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(prompt: &str, options: &[&str]) -> DesignQuestion {
        DesignQuestion {
            id: prompt.to_owned(),
            prompt: prompt.to_owned(),
            options: options.iter().map(|o| (*o).to_owned()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn questions_parse_leniently_and_take_text_unless_turned_off() {
        let parsed: DesignQuestion = serde_json::from_value(json!({
            "id": "tier", "prompt": "Which tier?", "options": ["Free", "Pro"],
            "multiple": true, "allowText": false, "assumption": "Pro",
        }))
        .unwrap();
        assert_eq!(parsed.options, vec!["Free", "Pro"]);
        assert!(parsed.multiple);
        assert!(!parsed.takes_text());
        assert_eq!(parsed.placeholder(), DETAIL_PLACEHOLDER);
        assert_eq!(
            assumption_line(&parsed).as_deref(),
            Some("If unanswered: Pro")
        );

        let bare: DesignQuestion = serde_json::from_value(json!({ "prompt": "Why?" })).unwrap();
        assert!(bare.takes_text());
        assert!(!bare.multiple);
        assert_eq!(bare.placeholder(), TEXT_PLACEHOLDER);
        assert_eq!(assumption_line(&bare), None);

        // Text cannot be turned off when there is nothing to pick.
        let mut empty = bare.clone();
        empty.allow_text = Some(false);
        assert!(empty.takes_text());
    }

    #[test]
    fn single_choice_keeps_one_pick_and_multiple_keeps_them_sorted() {
        let mut one = Answer::default();
        one.toggle(2, false);
        one.toggle(0, false);
        assert_eq!(one.picked, vec![0]);
        one.toggle(0, false);
        assert!(one.is_empty());

        let mut many = Answer::default();
        many.toggle(2, true);
        many.toggle(0, true);
        assert_eq!(many.picked, vec![0, 2]);
        assert!(many.is_picked(2));
        many.toggle(2, true);
        assert_eq!(many.picked, vec![0]);
    }

    #[test]
    fn nothing_answered_sends_nothing() {
        let questions = vec![question("Which tier?", &["Free", "Pro"])];
        assert_eq!(answer_message(&questions, &[Answer::default()]), None);
        let blank = Answer {
            picked: vec![],
            text: "   ".to_owned(),
        };
        assert_eq!(answer_message(&questions, &[blank]), None);
    }

    #[test]
    fn the_reply_quotes_each_question_with_its_answer() {
        let questions = vec![
            question("Which tier?", &["Free", "Pro", "Team"]),
            question("Who approves a release?", &[]),
            question("Dark mode too?", &["Yes", "No"]),
        ];
        let answers = vec![
            Answer {
                picked: vec![1, 2],
                text: "Team mostly".to_owned(),
            },
            Answer {
                picked: vec![],
                text: "The project owner".to_owned(),
            },
            Answer::default(),
        ];
        assert_eq!(
            answer_message(&questions, &answers).unwrap(),
            "Answers to your questions:\n\n\
             1. Which tier?\n   Pro, Team. Team mostly\n\
             2. Who approves a release?\n   The project owner\n\
             3. Dark mode too?\n   No answer — go with your stated assumption."
        );
    }

    #[test]
    fn a_long_reply_as_question_is_quoted_by_its_first_line() {
        let long = format!("{}\n\nMore context here.", "x".repeat(300));
        let questions = vec![question(&long, &[])];
        let answers = vec![Answer {
            picked: vec![],
            text: "Go ahead".to_owned(),
        }];
        let message = answer_message(&questions, &answers).unwrap();
        assert!(message.contains(&format!("1. {}…\n   Go ahead", "x".repeat(200))));

        let short = vec![question("Two lines?\nSecond line.", &[])];
        let message = answer_message(&short, &answers).unwrap();
        assert!(message.contains("1. Two lines?…\n"));
    }

    #[test]
    fn the_answer_entry_is_keyed_by_its_turn() {
        let entry = answer_entry("designrun_1");
        assert_eq!(entry.key, "design-answer:designrun_1");
        let widget = entry.widget.unwrap();
        assert_eq!(widget.kind, WidgetKind::Other(ANSWER_QUESTIONS.to_owned()));
        assert_eq!(widget.data["turnId"], "designrun_1");
    }
}
