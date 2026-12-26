use crate::actions::Command;
use crate::api::{ApiClient, Diff};
use crate::chat::choice::DiscoveryChoice;
use crate::chat::config::{save_payload, ConfigurationRequestView, ConfigurationScope};
use crate::chat::{ChatSurface, ChatWidgetData, WidgetKind};
use crate::de::text_at;
use crate::design::{next_step, pick_command, step_command, visual_options, DesignOption, DesignReview, APPROVE};
use crate::harness::RequestFields;
use crate::investigate::{dont_ask_again_label, InvestigationApproval, InvestigationReach, DECLINE_PLACEHOLDER};
use crate::needs_action::Action;
use crate::pending::{Destination, PendingKind, Request};
use crate::planning::{action_title, apply_label, dismiss_label, APPLY, DISMISS};
use crate::present::{DiffLine, DiffLineKind, Forge, ParsedDiff, Tone};
use autopilot_contracts::delegations::PersonDecision;
use serde_json::{json, Value};

pub const PLUGIN: &str = "autopilot.requests";
pub const VIEW: &str = "autopilot.requests/view";

#[derive(Debug, Clone, PartialEq)]
pub enum Write {
    Command(Command),
    Proposal { conversation: String, action: String, decision: &'static str },
}

impl Write {
    pub fn run(self, client: &ApiClient) -> Result<(), String> {
        match self {
            Self::Command(command) => command.run(client).map(|_| ()),
            Self::Proposal { conversation, action, decision } => {
                client.planning_action(&conversation, &action, decision).map(|_| ()).map_err(|error| error.message())
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Form {
    Changes,
    Answer,
    Decline,
}

impl Form {
    pub fn placeholder(self) -> &'static str {
        match self {
            Self::Changes => "What should change?",
            Self::Answer => crate::chat::APPROVAL_ANSWER_PLACEHOLDER,
            Self::Decline => DECLINE_PLACEHOLDER,
        }
    }

    pub fn send_label(self) -> &'static str {
        match self {
            Self::Changes => "Send feedback",
            Self::Answer => "Send answer",
            Self::Decline => "Decline and tell the agent",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Press {
    Write(Write),
    Form(Form),
    Open(Destination),
    Log(String),
    ForgeAccounts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    Primary,
    Plain,
    Danger,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub key: &'static str,
    pub label: String,
    pub press: Press,
    pub weight: Weight,
    /// Why it cannot be pressed.
    pub blocked: Option<String>,
}

impl Offer {
    fn new(key: &'static str, label: impl Into<String>, press: Press) -> Self {
        Self { key, label: label.into(), press, weight: Weight::Plain, blocked: None }
    }

    fn command(key: &'static str, label: impl Into<String>, command: Command) -> Self {
        Self::new(key, label, Press::Write(Write::Command(command)))
    }

    fn primary(mut self) -> Self {
        self.weight = Weight::Primary;
        self
    }

    fn danger(mut self) -> Self {
        self.weight = Weight::Danger;
        self
    }

    fn blocked(mut self, why: Option<String>) -> Self {
        self.blocked = why;
        self
    }
}

/// What the person filled in or was shown on the page.
#[derive(Debug, Clone, Copy, Default)]
pub struct Shown<'a> {
    pub picked: Option<&'a str>,
    pub words: &'a str,
    pub reach: InvestigationReach,
    pub scope: Option<ConfigurationScope>,
    pub reading_change: bool,
    pub design: Option<&'a DesignReview>,
}

pub fn short(commit: &str) -> &str {
    commit.get(..7).unwrap_or(commit)
}

fn forge(request: &Request) -> Forge {
    match &request.links.change_url {
        Some(url) if url.contains("/merge_requests/") => Forge::GitLab,
        Some(url) if url.contains("/pull/") => Forge::GitHub,
        _ => Forge::Other,
    }
}

impl Request {
    pub fn change_ref(&self) -> String {
        self.links.change_number.map_or_else(|| "Change".to_owned(), |number| forge(self).change_ref(number))
    }

    pub fn badge(&self) -> (String, Tone) {
        let from_manager = matches!(self.links.chat.as_ref().map(|chat| chat.surface), Some(ChatSurface::Planning | ChatSurface::Breakout));
        let label = match self.kind {
            Some(PendingKind::Approval) if from_manager => "PM approval",
            Some(PendingKind::Approval) => "Agent approval",
            Some(PendingKind::Question) => "Agent question",
            Some(PendingKind::Proposal | PendingKind::Refinement) => "PM proposal",
            Some(PendingKind::Setting) => "Value needed",
            Some(PendingKind::Design) => "Design review",
            Some(PendingKind::Failure) => "Needs a decision",
            Some(PendingKind::Review) => return (self.change_ref(), Tone::Accent),
            Some(PendingKind::ReadyToMerge) if self.merge_blocked.is_some() => return (format!("{} \u{b7} new commits", self.change_ref()), Tone::Amber),
            Some(PendingKind::ReadyToMerge) => return (format!("{} \u{b7} approved", self.change_ref()), Tone::Green),
            None => "Request",
        };
        let tone = match self.kind {
            Some(PendingKind::Failure) => Tone::Red,
            Some(PendingKind::Proposal | PendingKind::Refinement | PendingKind::Design) => Tone::Accent,
            _ => Tone::Amber,
        };
        (label.to_owned(), tone)
    }

    /// The approval as its card in the chat has it.
    pub fn card(&self) -> ChatWidgetData {
        let asked = self.approval.clone().unwrap_or_default();
        ChatWidgetData {
            kind: WidgetKind::Approval,
            data: json!({ "approvalId": self.links.approval_id, "title": self.title, "detail": self.detail, "action": asked.action, "scope": asked.scope }),
        }
    }

    pub fn investigation(&self) -> Option<InvestigationApproval> {
        self.approval.as_ref().and_then(|_| InvestigationApproval::from_data(&self.card()))
    }

    pub fn choice(&self) -> Option<DiscoveryChoice> {
        self.approval.as_ref().and_then(|_| DiscoveryChoice::from_data(&self.card()))
    }

    /// The proposal as the chat's cards read it.
    pub fn planning_action(&self) -> Value {
        json!({ "action": self.proposal })
    }

    /// What a proposal is about, by name: some name a ticket or a workstream only by its id.
    pub fn proposed(&self) -> String {
        let own = action_title(&self.planning_action());
        let is_id = ["taskId", "workstreamId"].iter().any(|key| text_at(&self.proposal, key) == own);
        self.subject.clone().filter(|_| is_id).unwrap_or(own)
    }

    pub fn setting(&self) -> Option<ConfigurationRequestView> {
        ConfigurationRequestView::from_data(&json!({ "request": self.setting }))
    }

    pub fn is_change(&self) -> bool {
        matches!(self.kind, Some(PendingKind::Review | PendingKind::ReadyToMerge))
    }

    /// Who approved a change that is there to be merged, and at which commit.
    pub fn approved_line(&self) -> Option<String> {
        let review = self.review.as_ref().filter(|_| self.kind == Some(PendingKind::ReadyToMerge))?;
        let by_person = review.person.as_ref().is_some_and(|person| person.decision == PersonDecision::Approve);
        let at = review.reviewed_head.as_deref().map(|head| format!(" at {}", short(head))).unwrap_or_default();
        Some(format!("{} approved this{at}.", if by_person { "You" } else { "The review agent" }))
    }

    /// Why an approved change cannot be merged, with both commits.
    pub fn stale_line(&self) -> Option<String> {
        let why = self.merge_blocked.as_ref()?;
        let reviewed = self.review.as_ref().and_then(|review| review.reviewed_head.as_deref());
        Some(match (reviewed, self.head.as_deref()) {
            (Some(reviewed), Some(head)) if reviewed != head => {
                format!("{why} The approval is for {}; {} is now at {}. Approve it again, or send it back, before it can be merged.", short(reviewed), self.change_ref(), short(head))
            }
            _ => why.clone(),
        })
    }

    pub fn after_note(&self) -> Option<&'static str> {
        match (self.kind, forge(self)) {
            (Some(PendingKind::Review), Forge::GitLab) => Some("Approval leaves the MR open. Merging and deployment are separate actions."),
            (Some(PendingKind::Review), _) => Some("Approval leaves the PR open. Merging and deployment are separate actions."),
            (Some(PendingKind::ReadyToMerge), _) if self.merge_blocked.is_none() => Some("Merging does not deploy."),
            _ => None,
        }
    }

    pub fn offers(&self, shown: &Shown) -> Vec<Offer> {
        match self.kind {
            Some(PendingKind::Approval | PendingKind::Question) if self.links.approval_id.is_some() => self.approval_offers(shown),
            Some(PendingKind::Proposal | PendingKind::Refinement) => self.proposal_offers(),
            Some(PendingKind::Setting) => self.setting_offers(shown),
            Some(PendingKind::Review | PendingKind::ReadyToMerge) => self.change_offers(shown),
            Some(PendingKind::Design) => self.design_offers(shown),
            Some(PendingKind::Failure | PendingKind::Question) => self.attention_offers(),
            _ => vec![self.open_offer().primary()],
        }
    }

    pub fn open_offer(&self) -> Offer {
        let destination = self.destination();
        let label = match destination {
            Destination::Workstream(_) => "Open engineer",
            Destination::Conversation(_) => "Open conversation",
            Destination::Design(_) => "Open design",
            Destination::Ticket(_) => "Open ticket",
            Destination::ProjectManager => "Open PM",
        };
        Offer::new("open", label, Press::Open(destination))
    }

    fn approval_offers(&self, shown: &Shown) -> Vec<Offer> {
        let id = self.links.approval_id.as_deref().unwrap_or_default();
        let resolve = Command::resolve_approval;
        if let Some(card) = self.investigation() {
            let decide = |approved, remember| Command::resolve_investigation(id, approved, remember, shown.reach, None);
            let mut offers = vec![Offer::command("approve", card.approve_label.clone(), decide(true, false)).primary()];
            if let Some(prefix) = card.prefix_label.as_deref().filter(|_| !card.target_kind) {
                offers.push(Offer::command("always", dont_ask_again_label(prefix), decide(true, true)));
            }
            offers.push(if card.target_kind {
                Offer::command("deny", "Decline", decide(false, false)).danger()
            } else {
                Offer::new("deny", "No, tell the agent what to do instead", Press::Form(Form::Decline))
            });
            return offers;
        }
        if let Some(choice) = self.choice() {
            let number = shown.picked.and_then(|picked| picked.parse().ok());
            let why = if choice.options.is_empty() { "Write an answer." } else { "Choose one of the options, or write an answer." };
            let empty = number.is_none() && shown.words.trim().is_empty();
            return vec![Offer::command("answer", Form::Answer.send_label(), Command::answer(id, number, shown.words)).primary().blocked(empty.then(|| why.to_owned()))];
        }
        let card = self.card();
        let labels = card.approval_labels();
        let mut offers = vec![Offer::command("approve", labels.approve, resolve(id, true)).primary()];
        if let Some(label) = card.approval_answer_label() {
            offers.push(Offer::new("answer", label, Press::Form(Form::Answer)));
        }
        if let Some(rule) = card.always_allow_label() {
            offers.push(Offer::command("always", format!("Always allow {rule}"), Command::always_allow(id)));
        }
        if card.offers_auto_approve() {
            offers.push(Offer::command("auto", "Auto-approve all", Command::auto_approve(id)));
        }
        if let Some(label) = labels.decline {
            offers.push(Offer::command("deny", label, resolve(id, false)).danger());
        }
        offers
    }

    fn proposal_offers(&self) -> Vec<Offer> {
        let conversation = self.links.chat.as_ref().map(|chat| chat.id.clone()).unwrap_or_default();
        let action = self.links.action_id.clone().unwrap_or_default();
        let proposed = self.planning_action();
        let decide = |decision| Press::Write(Write::Proposal { conversation: conversation.clone(), action: action.clone(), decision });
        vec![Offer::new("apply", apply_label(&proposed), decide(APPLY)).primary(), Offer::new("dismiss", dismiss_label(&proposed), decide(DISMISS))]
    }

    fn setting_offers(&self, shown: &Shown) -> Vec<Offer> {
        let Some(setting) = self.setting() else { return vec![self.open_offer().primary()] };
        let scope = shown.scope.unwrap_or_else(|| setting.default_scope());
        let save = Command::new("config.value.save", save_payload(&setting.id, shown.words, scope), "Could not save the value.");
        vec![Offer::command("save", "Save value", save).primary().blocked(setting.validate(shown.words))]
    }

    fn change_offers(&self, shown: &Shown) -> Vec<Offer> {
        let Some(workstream) = self.links.workstream_id.as_deref() else { return vec![self.open_offer().primary()] };
        let mut offers = Vec::new();
        let merge = Offer::command("merge", format!("Merge {}", self.change_ref()), Command::integrate(workstream)).blocked(self.stale_line());
        if let Some(head) = self.head.as_deref().filter(|_| self.actions.contains(&Action::Approve)) {
            let label = if self.merge_blocked.is_some() { format!("Approve {}", short(head)) } else { Action::Approve.label().to_owned() };
            let reading = shown.reading_change.then(|| "Reading the change…".to_owned());
            offers.push(Offer::command("approve", label, Command::approve_change(workstream, head)).primary().blocked(reading));
        }
        if self.kind == Some(PendingKind::ReadyToMerge) {
            offers.push(if merge.blocked.is_some() { merge } else { merge.primary() });
        }
        offers.push(Offer::new("changes", Action::RequestChanges.label(), Press::Form(Form::Changes)));
        offers
    }

    fn design_offers(&self, shown: &Shown) -> Vec<Offer> {
        let mut offers = Vec::new();
        if let Some(review) = shown.design.filter(|review| review.awaiting_gate.is_some()) {
            let designs = design_choices(review);
            if !designs.is_empty() {
                let picked = designs.iter().find(|option| Some(option.id.as_str()) == shown.picked);
                let (kind, payload) = pick_command(&review.id, picked.unwrap_or(&designs[0]));
                let command = Command::new(kind, payload, "Could not choose the design.");
                offers.push(Offer::command("choose", "Choose this design", command).primary().blocked(picked.is_none().then(|| "Choose one of the designs.".to_owned())));
            } else if let Some(step) = next_step(review).filter(|step| step.decision == APPROVE) {
                if let Some((kind, payload)) = step_command(review, &step.target, &RequestFields::default()) {
                    offers.push(Offer::command("approve", step.label, Command::new(kind, payload, "Could not record the decision.")).primary());
                }
            }
            if gate_version(review).is_some() {
                offers.push(Offer::new("changes", Action::RequestChanges.label(), Press::Form(Form::Changes)));
            }
        }
        offers
    }

    fn attention_offers(&self) -> Vec<Offer> {
        let links = &self.links;
        let unpushed = self.actions.contains(&Action::ConnectAccess) && self.actions.contains(&Action::Retry);
        let workstream = links.workstream_id.as_deref();
        let offer = |action: Action| {
            let (key, label) = (action.key(), action.label());
            match action {
                Action::Retry if unpushed => Some(Offer::command(key, label, Command::retry_unpushed(workstream?))),
                Action::Retry => Some(match links.run_id.as_deref() {
                    Some(run) => Offer::command(key, label, Command::retry(run)),
                    None => self.open_offer(),
                }),
                Action::Discard => Some(Offer::command(key, label, Command::discard_unpushed(workstream?)).danger()),
                Action::ProceedAnyway => Some(Offer::command(key, label, Command::proceed_anyway(links.ticket_id.as_deref()?))),
                Action::ConnectAccess if unpushed => Some(Offer::new(key, label, Press::ForgeAccounts)),
                Action::ViewLog => Some(Offer::new(key, label, Press::Log(workstream?.to_owned()))),
                Action::Choose | Action::ReviewSplit => Some(Offer::new(key, label, Press::Open(Destination::Ticket(links.ticket_id.clone()?)))),
                _ => Some(Offer::new(key, label, Press::Open(self.destination()))),
            }
        };
        let mut offers: Vec<Offer> = self.actions.iter().filter_map(|action| offer(*action)).collect();
        if offers.is_empty() {
            offers.push(self.open_offer());
        }
        offers[0].weight = Weight::Primary;
        offers
    }

    /// What a form sends, once something is written in it.
    pub fn form_write(&self, form: Form, shown: &Shown) -> Option<Write> {
        let words = shown.words.trim();
        if words.is_empty() {
            return None;
        }
        let command = match form {
            Form::Changes if self.kind == Some(PendingKind::Design) => {
                let review = shown.design?;
                let payload = json!({ "reviewId": review.id, "gate": review.awaiting_gate, "decision": "rejected", "versionId": gate_version(review)?, "note": words });
                Command::new("design.gate.decide", payload, "Could not send the changes.")
            }
            Form::Changes => Command::request_changes(self.links.workstream_id.as_deref()?, words),
            Form::Answer => Command::answer(self.links.approval_id.as_deref()?, None, words),
            Form::Decline => Command::resolve_investigation(self.links.approval_id.as_deref()?, false, false, shown.reach, Some(words)),
        };
        Some(Write::Command(command))
    }

    /// The decision the header of a workstream sends for one of these options.
    pub fn option_command(&self, ix: usize) -> Option<Command> {
        let option = self.choice()?.options.get(ix)?.number;
        Some(Command::answer(self.links.approval_id.as_deref()?, Some(option), ""))
    }
}

fn gate_version(review: &DesignReview) -> Option<String> {
    let stage = match review.awaiting_gate.as_deref()? {
        "g1" => "brief",
        "g2" => "directions",
        "g3" => "spec",
        _ => return None,
    };
    review.latest(stage).map(|version| version.id.clone())
}

/// The designs to choose from, when that is what the design waits for.
pub fn design_choices(review: &DesignReview) -> Vec<DesignOption> {
    if review.awaiting_gate.as_deref() != Some("g2") {
        return Vec::new();
    }
    review.latest("directions").map(visual_options).unwrap_or_default()
}

pub fn design_text(review: &DesignReview) -> Option<String> {
    let version = match review.awaiting_gate.as_deref()? {
        "g1" => review.latest("brief"),
        "g3" => review.latest("spec"),
        _ => None,
    }?;
    Some(version.artifact.body.clone()).filter(|body| !body.trim().is_empty())
}

pub fn remaining(count: usize) -> String {
    format!("{count} remaining")
}

const CONDENSED_LINES: usize = 14;
const CONTEXT_LINES: usize = 1;

/// The changed lines of a patch with little around them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Condensed {
    pub diff: ParsedDiff,
    /// Changed lines that are not in `diff`.
    pub hidden: usize,
}

fn changed(line: &DiffLine) -> bool {
    matches!(line.kind, DiffLineKind::Add | DiffLineKind::Remove)
}

pub fn condensed(parsed: &ParsedDiff) -> Condensed {
    let mut out = Condensed::default();
    let mut left = CONDENSED_LINES;
    for (ix, file) in parsed.files.iter().enumerate() {
        let end = parsed.files.get(ix + 1).map_or(parsed.lines.len(), |next| next.first_line);
        let lines = &parsed.lines[file.first_line..end];
        let total = lines.iter().filter(|line| changed(line)).count();
        if left == 0 || total == 0 {
            out.hidden += total;
            continue;
        }
        let near = |at: usize| lines[at.saturating_sub(CONTEXT_LINES)..(at + CONTEXT_LINES + 1).min(lines.len())].iter().any(changed);
        out.diff.files.push(crate::present::DiffFile { first_line: out.diff.lines.len(), ..file.clone() });
        let mut shown = 0;
        for (at, line) in lines.iter().enumerate() {
            let keep = match line.kind {
                DiffLineKind::FileHeader => true,
                DiffLineKind::Add | DiffLineKind::Remove => true,
                DiffLineKind::Context => near(at),
                DiffLineKind::Hunk | DiffLineKind::Meta => false,
            };
            if !keep {
                continue;
            }
            if changed(line) {
                if left == 0 {
                    break;
                }
                left -= 1;
                shown += 1;
            }
            out.diff.lines.push(line.clone());
        }
        out.hidden += total - shown;
    }
    out
}

pub fn condensed_line(diff: &Diff, hidden: usize) -> String {
    let files = crate::present::count_noun(diff.files.max(0) as usize, "file");
    let more = if hidden > 0 { format!(" \u{b7} {} not shown", crate::present::count_noun(hidden, "changed line")) } else { String::new() };
    format!("Condensed preview \u{b7} {files} changed \u{b7} +{} \u{2212}{}{more}", diff.additions, diff.deletions)
}

/// What to know about the preview before it is relied on. Its `head` is the name of a branch, so its commits say what it has.
pub fn preview_warning(request: &Request, diff: &Diff) -> Option<String> {
    let head = request.head.as_deref()?;
    let missing = !diff.commits.is_empty() && diff.commits.iter().all(|commit| commit.sha != head);
    missing.then(|| format!("This preview does not have {}, the newest commit of {}. Read it on the forge before you decide.", short(head), request.change_ref()))
}

/// The answers of the question behind an approval, for a control that has no room for the page.
pub fn question<'a>(feed: Option<&'a [Request]>, approval_id: &str) -> Option<&'a Request> {
    feed?.iter().find(|request| request.links.approval_id.as_deref() == Some(approval_id) && request.choice().is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::present::parse_patch;

    fn request(value: Value) -> Request {
        serde_json::from_value(value).unwrap()
    }

    fn keys(offers: &[Offer]) -> Vec<&'static str> {
        offers.iter().map(|offer| offer.key).collect()
    }

    fn sent(press: &Press) -> (&'static str, Value) {
        match press {
            Press::Write(Write::Command(command)) => (command.kind, command.payload.clone()),
            other => panic!("not a command: {other:?}"),
        }
    }

    fn change(kind: &str, head: &str, blocked: Option<&str>, actions: Value) -> Request {
        request(json!({
            "id": "review:1", "kind": kind, "head": head, "mergeBlocked": blocked, "actions": actions,
            "links": { "workstreamId": "ws", "changeUrl": "https://github.com/a/b/pull/12", "changeNumber": 12 },
            "review": { "stage": if kind == "review" { "needs_person" } else { "approved" }, "round": 1, "maxRounds": 3, "reviewedHead": "aaaaaaa1111", "summary": "Fine", "person": null, "earlierRounds": [] }
        }))
    }

    #[test]
    fn a_reviewed_change_is_approved_at_the_commit_the_page_shows_and_not_merged() {
        let review = change("review", "bbbbbbb2222", None, json!(["approve", "request_changes"]));
        let offers = review.offers(&Shown::default());
        assert_eq!(keys(&offers), ["approve", "changes"], "merging is not offered before the approval");
        assert_eq!(sent(&offers[0].press), ("workstream.review", json!({ "workstreamId": "ws", "decision": "approve", "head": "bbbbbbb2222" })));
        assert!(review.after_note().unwrap().starts_with("Approval leaves the PR open."));
        assert!(review.offers(&Shown { reading_change: true, ..Default::default() })[0].blocked.is_some(), "not before the change is read");
        let sent = review.form_write(Form::Changes, &Shown { words: " Rename it ", ..Default::default() }).unwrap();
        assert_eq!(sent, Write::Command(Command::request_changes("ws", "Rename it")));
        assert_eq!(review.form_write(Form::Changes, &Shown { words: "  ", ..Default::default() }), None);
    }

    #[test]
    fn an_approved_change_is_merged_as_the_second_step() {
        let ready = change("ready_to_merge", "aaaaaaa1111", None, json!(["merge", "request_changes"]));
        let offers = ready.offers(&Shown::default());
        assert_eq!((keys(&offers), offers[0].label.as_str(), offers[0].weight), (vec!["merge", "changes"], "Merge PR #12", Weight::Primary));
        assert_eq!(sent(&offers[0].press), ("workstream.integrate", json!({ "workstreamId": "ws" })));
        assert_eq!(ready.approved_line().as_deref(), Some("The review agent approved this at aaaaaaa."));
        assert_eq!(ready.badge(), ("PR #12 \u{b7} approved".into(), Tone::Green));
    }

    #[test]
    fn a_change_that_moved_on_says_both_commits_and_cannot_be_merged() {
        let stale = change("ready_to_merge", "bbbbbbb2222", Some("The change has commits that the review did not read."), json!(["approve", "request_changes"]));
        let offers = stale.offers(&Shown::default());
        assert_eq!(keys(&offers), ["approve", "merge", "changes"]);
        let why = offers[1].blocked.as_deref().unwrap();
        assert!(why.contains("aaaaaaa") && why.contains("bbbbbbb") && why.contains("did not read"), "{why}");
        assert_eq!((offers[0].label.as_str(), offers[0].blocked.as_ref()), ("Approve bbbbbbb", None));
        assert_eq!(stale.badge().1, Tone::Amber);
    }

    fn question(options: Value) -> Request {
        request(json!({ "id": "approval:q", "kind": "question", "title": "Test on what?", "links": { "approvalId": "q" },
            "approval": { "action": "agent_question", "scope": { "question": "Test on what?", "options": options, "answerLabel": "Answer" } } }))
    }

    #[test]
    fn a_question_is_sent_once_an_option_is_picked_or_an_answer_is_written() {
        let asked = question(json!([{ "number": 1, "title": "Emulator" }, { "number": 2, "title": "Physical device" }]));
        let offer = |picked, words| asked.offers(&Shown { picked, words, ..Default::default() }).remove(0);
        assert_eq!(offer(None, " ").blocked.as_deref(), Some("Choose one of the options, or write an answer."));
        let chosen = offer(Some("2"), "The Pixel.");
        assert_eq!((chosen.blocked, sent(&chosen.press).1), (None, json!({ "approvalId": "q", "decision": "approved", "option": 2, "note": "The Pixel." })));
        assert_eq!(sent(&offer(Some("2"), "").press).1, json!({ "approvalId": "q", "decision": "approved", "option": 2 }));
        assert_eq!(sent(&offer(None, "Neither").press).1, json!({ "approvalId": "q", "decision": "approved", "note": "Neither" }));
        assert_eq!(question(json!([])).offers(&Shown::default())[0].blocked.as_deref(), Some("Write an answer."));
        assert_eq!(asked.option_command(1), Some(Command::answer("q", Some(2), "")));
        assert_eq!(asked.option_command(2), None);
    }

    #[test]
    fn a_question_is_found_by_its_approval_and_a_plain_approval_is_not_one() {
        let tool = request(json!({ "id": "approval:t", "kind": "approval", "links": { "approvalId": "t" }, "approval": { "action": "tool", "scope": { "rule": "bash:git push" } } }));
        let feed = [tool.clone(), question(json!([]))];
        assert_eq!(super::question(Some(&feed), "q").map(|request| request.id.as_str()), Some("approval:q"));
        assert_eq!(super::question(Some(&feed), "t"), None);
        assert_eq!(super::question(None, "q"), None);
        assert_eq!(keys(&tool.offers(&Shown::default())), ["approve", "always", "auto", "deny"]);
    }

    #[test]
    fn an_investigation_is_answered_with_the_reach_that_was_picked() {
        let asked = request(json!({ "id": "approval:i", "kind": "approval", "links": { "approvalId": "i" },
            "approval": { "action": "investigate_command", "scope": { "command": "psql -c 'select 1'", "prefixLabel": "psql" } } }));
        let shown = Shown { reach: InvestigationReach::Project, words: "Use the replica", ..Default::default() };
        let offers = asked.offers(&shown);
        assert_eq!(keys(&offers), ["approve", "always", "deny"]);
        assert_eq!(sent(&offers[1].press).1, json!({ "approvalId": "i", "decision": "approved", "reach": "project", "remember": true }));
        let Some(Write::Command(declined)) = asked.form_write(Form::Decline, &shown) else { panic!("nothing is sent") };
        assert_eq!((&declined.payload["decision"], &declined.payload["note"]), (&json!("denied"), &json!("Use the replica")));
    }

    #[test]
    fn a_proposal_and_a_setting_are_answered_where_they_were_asked() {
        let proposal = request(json!({ "id": "action:a", "kind": "proposal", "proposal": { "kind": "delegate" }, "links": { "actionId": "a", "chat": { "surface": "planning", "id": "pm" } } }));
        let about = |proposal: Value| request(json!({ "id": "action:a", "kind": "proposal", "subject": "Fix the login", "proposal": proposal })).proposed();
        assert_eq!(about(json!({ "kind": "delegate", "taskId": "ptask_b" })), "Fix the login");
        assert_eq!(about(json!({ "kind": "archive_workstream", "workstreamId": "ws_b" })), "Fix the login");
        assert_eq!(about(json!({ "kind": "update_task", "taskId": "ptask_b", "title": "Fix the sign-in" })), "Fix the sign-in");
        let offers = proposal.offers(&Shown::default());
        assert_eq!(offers.iter().map(|offer| offer.label.as_str()).collect::<Vec<_>>(), ["Start agent", "Keep planned"]);
        assert_eq!(offers[1].press, Press::Write(Write::Proposal { conversation: "pm".into(), action: "a".into(), decision: "dismiss" }));

        let setting = request(json!({ "id": "setting:s", "kind": "setting", "setting": { "id": "s", "name": "MAPS_KEY", "secret": true, "requestedScope": "account" } }));
        assert!(setting.offers(&Shown::default())[0].blocked.is_some());
        let save = setting.offers(&Shown { words: "abc", ..Default::default() }).remove(0);
        assert_eq!(sent(&save.press), ("config.value.save", json!({ "requestId": "s", "value": "abc", "scope": "account" })));
    }

    #[test]
    fn a_failure_is_retried_as_a_run_or_as_a_push() {
        let failed = |actions: Value| request(json!({ "id": "f", "kind": "failure", "actions": actions, "links": { "workstreamId": "ws", "runId": "run", "ticketId": "t" } })).offers(&Shown::default());
        let run = failed(json!(["retry", "view_log"]));
        assert_eq!((sent(&run[0].press).0, run[0].weight), ("task.retry", Weight::Primary));
        assert_eq!(run[1].press, Press::Log("ws".into()));
        let push = failed(json!(["connect_access", "retry", "discard"]));
        assert_eq!((&push[0].press, sent(&push[1].press).0, sent(&push[2].press).0), (&Press::ForgeAccounts, "workstream.unpushed.retry", "workstream.unpushed.discard"));
        assert_eq!(failed(json!(["review_split"]))[0].press, Press::Open(Destination::Ticket("t".into())));
        assert_eq!(keys(&failed(json!([]))), ["open"], "a page always leads somewhere");
    }

    #[test]
    fn a_design_is_approved_picked_or_sent_back_at_the_version_that_is_shown() {
        let asked = request(json!({ "id": "design:r:g1", "kind": "design", "links": { "ticketId": "t", "designReviewId": "r" } }));
        let design = |gate: &str, stage: &str, artifact: Value| -> DesignReview {
            serde_json::from_value(json!({ "id": "r", "awaitingGate": gate, "versions": [{ "id": "v1", "stage": stage, "version": 1, "artifact": artifact }] })).unwrap()
        };
        assert!(asked.offers(&Shown::default()).is_empty(), "until the design is read");
        let brief = design("g1", "brief", json!({ "body": "A menu" }));
        let shown = Shown { design: Some(&brief), words: "Fewer items", ..Default::default() };
        let offers = asked.offers(&shown);
        assert_eq!(keys(&offers), ["approve", "changes"]);
        assert_eq!((&sent(&offers[0].press).1["versionId"], design_text(&brief).as_deref()), (&json!("v1"), Some("A menu")));
        let Some(Write::Command(back)) = asked.form_write(Form::Changes, &shown) else { panic!("nothing is sent") };
        assert_eq!((back.kind, &back.payload["decision"], &back.payload["gate"], &back.payload["note"]), ("design.gate.decide", &json!("rejected"), &json!("g1"), &json!("Fewer items")));

        let drawn = design("g2", "directions", json!({ "options": [{ "id": "one", "name": "Tabs" }, { "id": "two", "name": "Tree" }] }));
        assert!(asked.offers(&Shown { design: Some(&drawn), ..Default::default() })[0].blocked.is_some());
        let picked = asked.offers(&Shown { design: Some(&drawn), picked: Some("two"), ..Default::default() }).remove(0);
        assert_eq!((picked.blocked.as_ref(), &sent(&picked.press).1["optionId"]), (None, &json!("two")));
    }

    #[test]
    fn a_kind_of_a_newer_server_still_leads_somewhere() {
        let newer = request(json!({ "id": "x", "kind": "document_review", "links": { "workstreamId": "ws" } }));
        assert_eq!(newer.offers(&Shown::default())[0].press, Press::Open(Destination::Workstream("ws".into())));
    }

    fn patch(files: usize, lines: usize) -> ParsedDiff {
        let file = |ix: usize| {
            let added: String = (0..lines).map(|line| format!("+line {line}\n")).collect();
            format!("diff --git a/f{ix}.rs b/f{ix}.rs\n--- a/f{ix}.rs\n+++ b/f{ix}.rs\n@@ -1,3 +1,9 @@\n far\n near\n-gone\n{added} near\n far\n")
        };
        parse_patch(&(0..files).map(file).collect::<String>())
    }

    #[test]
    fn a_preview_keeps_the_changed_lines_and_says_how_many_it_leaves_out() {
        let small = condensed(&patch(1, 2));
        assert_eq!(small.hidden, 0);
        let texts: Vec<&str> = small.diff.lines[1..].iter().map(|line| line.text.trim()).collect();
        assert_eq!(texts, ["near", "gone", "line 0", "line 1", "near"]);
        let large = condensed(&patch(3, 9));
        assert_eq!((large.diff.lines.iter().filter(|line| changed(line)).count(), large.hidden), (CONDENSED_LINES, 30 - CONDENSED_LINES));
        assert_eq!(large.diff.files.len(), 2);
        assert_eq!(large.diff.lines[large.diff.files[1].first_line].kind, DiffLineKind::FileHeader);
        let diff = Diff { files: 3, additions: 27, deletions: 3, ..Default::default() };
        assert_eq!(condensed_line(&diff, large.hidden), "Condensed preview \u{b7} 3 files changed \u{b7} +27 \u{2212}3 \u{b7} 16 changed lines not shown");
    }

    #[test]
    fn a_preview_of_another_commit_says_so() {
        let review = change("review", "bbbbbbb2222", None, json!(["approve"]));
        let of = |commits: Value| preview_warning(&review, &serde_json::from_value(json!({ "head": "agent/cart", "commits": commits })).unwrap());
        assert_eq!(of(json!([{ "sha": "aaaaaaa1111" }, { "sha": "bbbbbbb2222" }])), None);
        assert_eq!(of(json!([])), None, "a preview that lists no commits is not said to be old");
        assert!(of(json!([{ "sha": "aaaaaaa1111" }])).unwrap().contains("does not have bbbbbbb, the newest commit of PR #12"));
    }
}
