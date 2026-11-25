//! The commands the app answers itself, with no model and no request: an
//! acknowledgement, what is waiting on the user, a view, tab, board, project
//! or setting opened by name, and a ticket named by its tracker identifier.
//!
//! Deliberately few and exact. [`answer`] is `None` unless what was said names
//! exactly one thing; only then is the control plane asked, which answers a
//! confirmation itself and puts the rest to Jev or the agent.

use crate::layout::WorkspaceConfig;
use autopilot_contracts::voice::{
    voice_screens, voice_sentence, VoiceScreen, VoiceScreenTab, VoiceTarget, VoiceTargetKind,
    VoiceView, VOICE_FILLER, VOICE_PENDING_SPOKEN, VOICE_VIEW_SYNONYMS,
};
use autopilot_contracts::workspace::{InstalledPlugin, Layout, ViewPlacement};
use regex::Regex;
use std::sync::LazyLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneProject {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneTicket {
    pub id: String,
    pub project_id: String,
    /// The tracker's identifier ("COR-4262"), which is what a ticket is named by.
    pub identifier: String,
    pub title: String,
    pub status: String,
}

/// A workstream's attention item: blocked, failed or undecided work, or an approval it waits for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneWaiting {
    pub workstream_title: String,
    pub project_name: String,
    pub kind: String,
    /// What it needs, in its own words.
    pub detail: String,
    pub created_at: String,
}

/// What a command is answered from: what the app already holds.
#[derive(Debug, Clone, Default)]
pub struct Scene {
    pub view: Option<VoiceView>,
    pub projects: Vec<SceneProject>,
    pub screens: Vec<VoiceScreen>,
    pub tickets: Vec<SceneTicket>,
    /// What is waiting on the user; `None` until the first snapshot has arrived.
    pub waiting: Option<Vec<SceneWaiting>>,
    /// The last reply asked something, so "yeah" is an answer and not an acknowledgement.
    pub last_reply_asked: bool,
}

/// The views and tabs a command can name: those of the layout in effect.
pub fn screens(config: &WorkspaceConfig) -> Vec<VoiceScreen> {
    // The app reads a layout leniently and the contract strictly. One the contract cannot read names no view
    // here, so a command for one is put to the control plane.
    let read = || {
        let plugins: Vec<InstalledPlugin> =
            serde_json::from_value(serde_json::to_value(&config.plugins).ok()?).ok()?;
        let layout: Layout =
            serde_json::from_value(serde_json::to_value(&config.resolved).ok()?).ok()?;
        Some(voice_screens(&plugins, &layout))
    };
    read().unwrap_or_default()
}

/// A command answered here: where the app goes and what it says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Local {
    /// Recorded as the turn's `intent`.
    pub intent: &'static str,
    pub target: Option<VoiceTarget>,
    /// Empty for an acknowledgement, which ends the exchange quietly.
    pub say: String,
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace(['\'', '’'], "")
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

fn compact(text: &str) -> String {
    words(text).concat()
}

/// What was said, lower-cased, without punctuation or filler ("Okay, open the board please" is "open the board").
pub fn utterance(text: &str) -> String {
    static THANKS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("(?i)thank you").expect("a valid pattern"));
    words(&THANKS.replace_all(text, " "))
        .into_iter()
        .filter(|word| !VOICE_FILLER.contains(&word.as_str()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Words that only acknowledge what was said. Alone or strung together they are not a command.
pub const ACKNOWLEDGEMENTS: &[&str] = &[
    "yeah",
    "yep",
    "yup",
    "yes",
    "gotcha",
    "got it",
    "cool",
    "right",
    "alright",
    "all right",
    "sure",
    "fine",
    "good",
    "great",
    "nice",
    "perfect",
    "understood",
    "i see",
    "makes sense",
    "sounds good",
    "no problem",
    "mhm",
    "mm",
    "hmm",
    "never mind",
    "nevermind",
];

/// Whether the whole utterance is acknowledgement or filler ("Yeah, gotcha.", "Okay, thanks"), with nothing asked.
pub fn is_acknowledgement(text: &str) -> bool {
    static LONGEST_FIRST: LazyLock<Vec<&str>> = LazyLock::new(|| {
        let mut phrases = ACKNOWLEDGEMENTS.to_vec();
        phrases.sort_by_key(|phrase| std::cmp::Reverse(phrase.len()));
        phrases
    });
    let said = utterance(text);
    let mut rest = said.as_str();
    while !rest.is_empty() {
        let Some(phrase) = LONGEST_FIRST.iter().find(|phrase| {
            rest == **phrase
                || rest
                    .strip_prefix(**phrase)
                    .is_some_and(|after| after.starts_with(' '))
        }) else {
            return false;
        };
        rest = rest[phrase.len()..].trim_start();
    }
    true
}

/// The project a bare "the board" means: the one on screen, else the only one.
fn current_project(scene: &Scene) -> Option<&SceneProject> {
    let shown = scene
        .view
        .as_ref()
        .and_then(|view| view.project_id.as_deref());
    scene
        .projects
        .iter()
        .find(|project| Some(project.id.as_str()) == shown)
        .or(match scene.projects.as_slice() {
            [only] => Some(only),
            _ => None,
        })
}

fn only<T>(mut found: Vec<T>) -> Option<T> {
    (found.len() == 1).then(|| found.remove(0))
}

fn project_named<'a>(scene: &'a Scene, name: &str) -> Option<&'a SceneProject> {
    let wanted = compact(name);
    if wanted.is_empty() {
        return None;
    }
    only(
        scene
            .projects
            .iter()
            .filter(|project| compact(&project.name) == wanted)
            .collect(),
    )
}

/// The identifier said as whole words: "cor 4262" names COR-4262 and never COR-42.
fn names_identifier(said: &[String], identifier: &str) -> bool {
    let wanted = compact(identifier);
    if wanted.is_empty() {
        return false;
    }
    (0..said.len()).any(|from| {
        let mut joined = String::new();
        for word in &said[from..] {
            if joined.len() >= wanted.len() {
                break;
            }
            joined.push_str(word);
            if joined == wanted {
                return true;
            }
        }
        false
    })
}

/// A title as it may be said: "Agents & tools" is "agents and tools", or without the "and".
fn phrases(label: &str) -> [String; 2] {
    [
        words(&label.replace('&', " and ")).join(" "),
        words(label).join(" "),
    ]
}

fn screen_names(screen: &VoiceScreen) -> Vec<String> {
    let synonyms = VOICE_VIEW_SYNONYMS
        .iter()
        .find(|(id, _)| *id == screen.id)
        .map_or(&[][..], |(_, names)| names);
    phrases(&screen.title)
        .into_iter()
        .chain(phrases(&screen.id))
        .chain(synonyms.iter().map(|name| (*name).to_owned()))
        .collect()
}

const VIEW_NOUN: &str = "(?: (?:page|panel|view|tab|screen|section|window))?";

type ScreenRef<'a> = (&'a VoiceScreen, Option<&'a VoiceScreenTab>);

fn views_named<'a>(screens: &'a [VoiceScreen], name: &str) -> Vec<&'a VoiceScreen> {
    screens
        .iter()
        .filter(|screen| screen_names(screen).iter().any(|known| known == name))
        .collect()
}

fn tabs_named<'a>(within: &[&'a VoiceScreen], name: &str) -> Vec<ScreenRef<'a>> {
    within
        .iter()
        .flat_map(|screen| {
            screen
                .tabs
                .iter()
                .filter(|tab| {
                    phrases(&tab.title)
                        .into_iter()
                        .chain(phrases(&tab.id))
                        .any(|known| known == name)
                })
                .map(|tab| (*screen, Some(tab)))
        })
        .collect()
}

/// The view or tab `said` names: a view by its title or synonym, a tab by its
/// title ("the breakouts"), or both ("planning board", "the board in
/// planning"). A tab title several views share means the one on screen
/// (`current`). `None` unless exactly one fits.
fn screen_named<'a>(
    screens: &'a [VoiceScreen],
    said: &str,
    current: Option<&str>,
) -> Option<ScreenRef<'a>> {
    static WITHIN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new("^(.+?)(?: tab)? (?:in|on|of|for|under) (?:the )?(.+)$")
            .expect("a valid pattern")
    });
    static NOUN_END: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!("{VIEW_NOUN}$")).expect("a valid pattern"));

    let views = views_named(screens, said);
    if !views.is_empty() {
        return only(views).map(|screen| (screen, None));
    }
    let all: Vec<&VoiceScreen> = screens.iter().collect();
    let tabs = tabs_named(&all, said);
    if !tabs.is_empty() {
        let shown = tabs
            .iter()
            .find(|(screen, _)| Some(screen.id.as_str()) == current)
            .copied();
        return shown.or_else(|| only(tabs));
    }

    let mut scoped: Vec<ScreenRef<'a>> = Vec::new();
    if let Some(within) = WITHIN.captures(said) {
        for screen in views_named(screens, &NOUN_END.replace(&within[2], "")) {
            scoped.extend(tabs_named(&[screen], &within[1]));
        }
    }
    for screen in screens {
        for name in screen_names(screen) {
            if let Some(rest) = said.strip_prefix(&format!("{name} ")) {
                scoped.extend(tabs_named(&[screen], rest));
            }
        }
    }
    // Two names of one view ("plan board", "planning board") reach the same tab.
    let mut distinct: Vec<ScreenRef<'a>> = Vec::new();
    for found in scoped {
        if !distinct.iter().any(|known| {
            std::ptr::eq(known.0, found.0)
                && known.1.map(|tab| &tab.id) == found.1.map(|tab| &tab.id)
        }) {
            distinct.push(found);
        }
    }
    only(distinct)
}

/// Text on one line, cut to what is comfortable to hear.
fn clip(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > max {
        format!("{}…", flat.chars().take(max - 1).collect::<String>())
    } else {
        flat
    }
}

/// "Showing …" from the sentence that names a target.
fn showing(sentence: &str) -> String {
    let mut letters = sentence.chars();
    match letters.next() {
        Some(first) => format!("Showing {}{}", first.to_lowercase(), letters.as_str()),
        None => String::new(),
    }
}

fn shown(intent: &'static str, target: VoiceTarget, sentence: String) -> Option<Local> {
    Some(Local {
        intent,
        target: Some(target),
        say: showing(&sentence),
    })
}

fn in_project(
    intent: &'static str,
    kind: VoiceTargetKind,
    project: Option<&SceneProject>,
) -> Option<Local> {
    let project = project?;
    let target = VoiceTarget {
        project_id: Some(project.id.clone()),
        ..VoiceTarget::of(kind)
    };
    shown(
        intent,
        target,
        voice_sentence(kind.as_str(), &[("project", &project.name)]),
    )
}

fn open_screen(scene: &Scene, said: &str) -> Option<Local> {
    let current = scene.view.as_ref().map(|view| view.screen.as_str());
    let (screen, tab) = screen_named(&scene.screens, said, current)?;
    let intent = "show:view";
    // Settings lives in its own window, which the older target kinds already open.
    if screen.placement == ViewPlacement::Preferences {
        return match tab {
            Some(tab) => shown(
                intent,
                VoiceTarget {
                    section: Some(tab.id.clone()),
                    ..VoiceTarget::of(VoiceTargetKind::SettingsSection)
                },
                voice_sentence("settings-section", &[("section", &clip(&tab.id, 40))]),
            ),
            None => shown(
                intent,
                VoiceTarget::of(VoiceTargetKind::Settings),
                voice_sentence("settings", &[]),
            ),
        };
    }
    let target = VoiceTarget {
        screen: Some(screen.id.clone()),
        tab: tab.map(|tab| tab.id.clone()),
        ..VoiceTarget::of(VoiceTargetKind::View)
    };
    let say = match tab {
        Some(tab) => voice_sentence("tab", &[("tab", &tab.title), ("screen", &screen.title)]),
        None => voice_sentence("view", &[("screen", &screen.title)]),
    };
    Some(Local {
        intent,
        target: Some(target),
        say,
    })
}

fn ticket_status(scene: &Scene, said: &str) -> Option<Local> {
    let named = words(said);
    let ticket = only(
        scene
            .tickets
            .iter()
            .filter(|ticket| names_identifier(&named, &ticket.identifier))
            .collect(),
    )?;
    let project = scene
        .projects
        .iter()
        .find(|project| project.id == ticket.project_id)?;
    let spoken = format!(
        "{}, \"{}\"",
        ticket.identifier.trim(),
        clip(&ticket.title, 100)
    );
    Some(Local {
        intent: "answer:status",
        target: Some(VoiceTarget {
            project_id: Some(ticket.project_id.clone()),
            task_id: Some(ticket.id.clone()),
            ..VoiceTarget::of(VoiceTargetKind::Task)
        }),
        say: voice_sentence(
            "task",
            &[
                ("ticket", &spoken),
                ("project", &project.name),
                ("status", &ticket.status.replace('_', " ")),
            ],
        ),
    })
}

/// How many are waiting, then the newest few.
fn what_is_waiting(scene: &Scene, _: &str) -> Option<Local> {
    let mut waiting: Vec<&SceneWaiting> = scene.waiting.as_ref()?.iter().collect();
    waiting.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    let mut said = vec![match waiting.len() {
        0 => voice_sentence("pending-none", &[]),
        1 => voice_sentence("pending-one", &[]),
        count => voice_sentence("pending-many", &[("count", &count.to_string())]),
    }];
    said.extend(waiting.iter().take(VOICE_PENDING_SPOKEN).map(|item| {
        voice_sentence(
            "attention",
            &[
                ("workstream", &clip(&item.workstream_title, 100)),
                ("project", &item.project_name),
                ("kind", &item.kind),
                ("detail", &clip(&item.detail, 160)),
            ],
        )
    }));
    if let Some(rest) = waiting
        .len()
        .checked_sub(VOICE_PENDING_SPOKEN)
        .filter(|rest| *rest > 0)
    {
        said.push(voice_sentence(
            "pending-more",
            &[("count", &rest.to_string())],
        ));
    }
    Some(Local {
        intent: "answer:pending",
        target: Some(VoiceTarget::of(VoiceTargetKind::NeedsYou)),
        say: said.join(" "),
    })
}

/// How a request to be shown something starts. Longer verbs first, so "open up planning" is never open "up planning".
const GO_VERBS: &[&str] = &[
    "open up",
    "open",
    "show me",
    "show",
    "go to",
    "navigate to",
    "take me to",
    "jump to",
    "bring up",
    "pull up",
    "switch to",
    "display",
];

struct Command {
    /// Tried against [`utterance`]; the first that matches and resolves wins.
    patterns: Vec<Regex>,
    /// `None` when what was said does not name exactly one thing: the next command, then the server, decides.
    resolve: fn(&Scene, &str) -> Option<Local>,
}

static COMMANDS: LazyLock<Vec<Command>> = LazyLock::new(|| {
    let go = format!("(?:(?:can|could) you )?(?:{})", GO_VERBS.join("|"));
    let command = |patterns: &[String], resolve: fn(&Scene, &str) -> Option<Local>| Command {
        patterns: patterns
            .iter()
            .map(|pattern| Regex::new(pattern).expect("a valid pattern"))
            .collect(),
        resolve,
    };
    vec![
        command(
            &[format!(
                "^(?:{go} )?(?:what needs (?:me|my attention)|what(?:s| is) waiting(?: (?:for|on) me)?|what do i need to do)$"
            )],
            what_is_waiting,
        ),
        command(&[format!("^{go} (?:the |my )?board$")], |scene, _| {
            in_project("show:board", VoiceTargetKind::Board, current_project(scene))
        }),
        command(
            &[
                format!("^{go} (?:the )?board (?:of|for|in) (?:the )?(.+?)(?: project)?$"),
                format!("^{go} (?:the )?(.+) board$"),
            ],
            |scene, said| in_project("show:board", VoiceTargetKind::Board, project_named(scene, said)),
        ),
        command(&[format!("^{go} (?:the )?voice settings$")], |_, _| {
            shown(
                "show:settings-section",
                VoiceTarget { section: Some("voice".into()), ..VoiceTarget::of(VoiceTargetKind::SettingsSection) },
                voice_sentence("settings-section", &[("section", "voice")]),
            )
        }),
        command(&[format!("^{go} (?:the )?(?:settings|preferences)$")], |_, _| {
            shown("show:settings", VoiceTarget::of(VoiceTargetKind::Settings), voice_sentence("settings", &[]))
        }),
        command(&[format!("^{go} (?:the )?head of product$")], |_, _| {
            shown(
                "show:head-of-product",
                VoiceTarget::of(VoiceTargetKind::HeadOfProduct),
                voice_sentence("head-of-product", &[]),
            )
        }),
        command(&[format!("^{go} (?:the |my )?notes$")], |scene, _| {
            in_project("show:notes", VoiceTargetKind::Notes, current_project(scene))
        }),
        command(
            &[format!("^{go} (?:the )?project (.+)$"), format!("^{go} (?:the )?(.+) project$")],
            |scene, said| in_project("show:project", VoiceTargetKind::Project, project_named(scene, said)),
        ),
        command(&[format!("^{go} (?:the |my )?(.+?){VIEW_NOUN}$")], open_screen),
        command(
            &[format!(
                "^(?:{go}|(?:what(?:s| is) )?(?:the )?status of|how is) (?:the )?(?:ticket |task |issue |workstream )?(.+)$"
            )],
            ticket_status,
        ),
    ]
});

/// What the app does about `text` on its own, or `None` when the control plane has to answer.
pub fn answer(scene: &Scene, text: &str) -> Option<Local> {
    if !scene.last_reply_asked && is_acknowledgement(text) {
        return Some(Local {
            intent: "acknowledge",
            target: None,
            say: String::new(),
        });
    }
    let said = utterance(text);
    COMMANDS.iter().find_map(|command| {
        command.patterns.iter().find_map(|pattern| {
            let found = pattern.captures(&said)?;
            (command.resolve)(scene, found.get(1).map_or("", |named| named.as_str()))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket(id: &str, project: &str, identifier: &str, title: &str) -> SceneTicket {
        SceneTicket {
            id: id.into(),
            project_id: project.into(),
            identifier: identifier.into(),
            title: title.into(),
            status: "planned".into(),
        }
    }

    fn scene(view: Option<(&str, Option<&str>)>) -> Scene {
        Scene {
            view: view.map(|(screen, project)| VoiceView {
                screen: screen.into(),
                project_id: project.map(str::to_owned),
                ..VoiceView::default()
            }),
            projects: [("atlas", "Atlas"), ("beacon", "Beacon")]
                .map(|(id, name)| SceneProject {
                    id: id.into(),
                    name: name.into(),
                })
                .to_vec(),
            screens: screens(&WorkspaceConfig::default()),
            tickets: vec![
                ticket(
                    "ptask_login",
                    "atlas",
                    "COR-4262",
                    "Fix login redirect loop",
                ),
                ticket("ptask_seven", "beacon", "BEA-7", "Rotate the signing key"),
            ],
            waiting: Some(Vec::new()),
            last_reply_asked: false,
        }
    }

    const ATLAS: Option<(&str, Option<&str>)> = Some(("planning", Some("atlas")));

    fn target(kind: VoiceTargetKind, fields: &[(&str, &str)]) -> VoiceTarget {
        let mut json = serde_json::json!({ "kind": kind.as_str() });
        for (name, value) in fields {
            json[*name] = (*value).into();
        }
        serde_json::from_value(json).unwrap()
    }

    fn view(screen: &str, tab: Option<&str>) -> VoiceTarget {
        VoiceTarget {
            screen: Some(screen.into()),
            tab: tab.map(str::to_owned),
            ..VoiceTarget::of(VoiceTargetKind::View)
        }
    }

    /// The intent and where it goes.
    fn shown(scene: &Scene, text: &str) -> Option<(&'static str, VoiceTarget)> {
        answer(scene, text).map(|local| (local.intent, local.target.expect("a target")))
    }

    fn goes(scene: &Scene, text: &str) -> Option<VoiceTarget> {
        shown(scene, text).map(|(_, target)| target)
    }

    #[test]
    fn filler_and_punctuation_are_not_part_of_what_was_said() {
        assert_eq!(
            utterance("  Okay — open the BOARD, please!  "),
            "open the board"
        );
        assert_eq!(utterance("Hey Autopilot, thank you"), "");
        assert_eq!(
            utterance("What's the status of COR-4262?"),
            "whats the status of cor 4262"
        );
    }

    #[test]
    fn the_exact_commands_are_answered_and_anything_ambiguous_is_left_alone() {
        let nowhere = scene(None);
        let atlas = scene(ATLAS);
        let board = |project: &str| {
            (
                "show:board",
                target(VoiceTargetKind::Board, &[("projectId", project)]),
            )
        };

        for text in [
            "Open the board",
            "show me the board",
            "Go to my board",
            "take me to the board please",
            "Can you bring up the board?",
        ] {
            assert_eq!(shown(&atlas, text), Some(board("atlas")), "{text}");
        }
        let board_tab = Some(("show:view", view("planning", Some("board"))));
        assert_eq!(
            shown(&nowhere, "open the board"),
            board_tab,
            "two projects and nothing on screen: the Board tab, of no project in particular"
        );
        assert_eq!(
            shown(&scene(Some(("planning", Some("gone")))), "open the board"),
            board_tab
        );
        assert_eq!(
            shown(&nowhere, "open the board for Beacon"),
            Some(board("beacon"))
        );
        assert_eq!(
            shown(&atlas, "show the beacon board"),
            Some(board("beacon"))
        );
        assert_eq!(answer(&nowhere, "open the board for Zebra"), None);
        assert_eq!(
            shown(&nowhere, "Open settings"),
            Some(("show:settings", VoiceTarget::of(VoiceTargetKind::Settings)))
        );
        assert_eq!(
            shown(&nowhere, "go to the preferences"),
            Some(("show:settings", VoiceTarget::of(VoiceTargetKind::Settings)))
        );
        assert_eq!(
            shown(&nowhere, "open voice settings"),
            Some((
                "show:settings-section",
                target(VoiceTargetKind::SettingsSection, &[("section", "voice")])
            ))
        );
        assert_eq!(
            shown(&nowhere, "show me the head of product"),
            Some((
                "show:head-of-product",
                VoiceTarget::of(VoiceTargetKind::HeadOfProduct)
            ))
        );
        assert_eq!(
            shown(&atlas, "open my notes"),
            Some((
                "show:notes",
                target(VoiceTargetKind::Notes, &[("projectId", "atlas")])
            ))
        );
        assert_eq!(
            shown(&nowhere, "open my notes"),
            Some(("show:view", view("planning", Some("notes"))))
        );
        let project = |id: &str| {
            Some((
                "show:project",
                target(VoiceTargetKind::Project, &[("projectId", id)]),
            ))
        };
        assert_eq!(shown(&nowhere, "open project Atlas"), project("atlas"));
        assert_eq!(
            shown(&nowhere, "switch to the beacon project"),
            project("beacon")
        );
        assert_eq!(
            answer(&nowhere, "open project At"),
            None,
            "a project is named whole"
        );

        for text in [
            "Show me COR 4262",
            "open COR-4262",
            "what's the status of cor4262",
            "status of ticket COR 4262",
            "how is BEA-7",
        ] {
            let found = answer(&nowhere, text).unwrap_or_else(|| panic!("{text}"));
            let id = if text.contains("4262") {
                "ptask_login"
            } else {
                "ptask_seven"
            };
            assert_eq!(
                (found.intent, found.target.unwrap().task_id.as_deref()),
                ("answer:status", Some(id)),
                "{text}"
            );
        }
        for text in [
            "show me the login ticket",
            "open invoices",
            "show me COR 42",
            "show me cor 42620",
            "open the stuck one",
            "tell atlas to open the board",
            "board",
            "what needs me and why",
            "stop the settings work",
            "why is the migration stuck",
        ] {
            assert_eq!(answer(&nowhere, text), None, "{text}");
        }
        assert!(COMMANDS.len() <= 12, "the table stays small");

        // An identifier that is the start of another is never taken for it, and two exact matches are a question for the server.
        let mut more = scene(None);
        more.tickets
            .push(ticket("ptask_short", "beacon", "COR-42", "Short one"));
        assert_eq!(
            goes(&more, "show me COR 42")
                .and_then(|target| target.task_id)
                .as_deref(),
            Some("ptask_short")
        );
        more.tickets
            .push(ticket("ptask_twin", "beacon", "COR-4262", "Twin"));
        assert_eq!(answer(&more, "show me COR 4262"), None);
    }

    #[test]
    fn what_needs_me_is_answered_from_the_attention_the_app_holds() {
        let waiting = |n: usize| SceneWaiting {
            workstream_title: format!("Work {n}"),
            project_name: "Atlas".into(),
            kind: "blocked".into(),
            detail: format!("Needs   credentials {n}"),
            created_at: format!("2026-11-0{n}T10:00:00.000Z"),
        };
        let with = |count: usize| Scene {
            waiting: Some((1..=count).map(waiting).collect()),
            ..scene(None)
        };

        for text in [
            "What needs me?",
            "what needs my attention",
            "What's waiting?",
            "what is waiting for me",
            "Show me what needs me",
            "what do I need to do",
        ] {
            let found = answer(&with(0), text).unwrap_or_else(|| panic!("{text}"));
            assert_eq!(
                (found.intent, found.target, found.say.as_str()),
                (
                    "answer:pending",
                    Some(VoiceTarget::of(VoiceTargetKind::NeedsYou)),
                    "Nothing is waiting on you."
                ),
                "{text}"
            );
        }
        assert_eq!(
            answer(&with(1), "what needs me").unwrap().say,
            "One thing is waiting on you. Workstream \"Work 1\" in Atlas needs you (blocked): Needs credentials 1"
        );
        let five = answer(&with(5), "what needs me").unwrap().say;
        assert!(
            five.starts_with("5 things are waiting on you. Workstream \"Work 5\" in Atlas"),
            "newest first: {five}"
        );
        assert!(
            five.contains("Work 4") && five.contains("Work 3") && !five.contains("Work 2"),
            "{five}"
        );
        assert!(five.ends_with("Needs credentials 3 And 2 more."), "{five}");
        assert!(!answer(&with(3), "what needs me")
            .unwrap()
            .say
            .contains("more"));

        let unread = Scene {
            waiting: None,
            ..scene(None)
        };
        assert_eq!(
            answer(&unread, "what needs me"),
            None,
            "before the first snapshot the app does not know"
        );
    }

    #[test]
    fn what_is_said_is_the_sentence_the_server_says_for_the_same_target() {
        let beacon = scene(Some(("projects", Some("beacon"))));
        for (text, say) in [
            ("Open the board", "Showing the board of Beacon."),
            ("Open voice settings", "Showing the voice settings."),
            ("Open settings", "Showing the settings."),
            (
                "Open the accounts section",
                "Showing the accounts settings.",
            ),
            ("Open the head of product", "Showing the Head of Product."),
            ("Open my notes", "Showing the notes of Beacon."),
            ("Open project Beacon", "Showing the project Beacon."),
            ("Show me the engineering panel.", "Opening Engineering."),
            ("open the planning board", "Opening Board in Planning."),
            (
                "Show me COR 4262",
                "The ticket COR-4262, \"Fix login redirect loop\" in Atlas, status planned.",
            ),
        ] {
            assert_eq!(
                answer(&beacon, text).map(|local| local.say).as_deref(),
                Some(say),
                "{text}"
            );
        }
        let mut long = scene(None);
        long.tickets[0].title = format!("Fix   the\n{}", "z".repeat(200));
        long.tickets[0].status = "in_progress".into();
        let said = answer(&long, "how is COR-4262").unwrap().say;
        assert!(
            said.starts_with("The ticket COR-4262, \"Fix the z"),
            "{said}"
        );
        assert!(
            said.ends_with("z…\" in Atlas, status in progress."),
            "{said}"
        );
        assert_eq!(
            said.chars().filter(|letter| *letter == 'z').count(),
            99 - "Fix the ".len(),
            "a title is cut to 100 characters"
        );
    }

    #[test]
    fn every_view_and_tab_opens_by_name_and_an_ambiguous_name_is_not_guessed() {
        let nowhere = scene(None);
        let on = |screen: &str| scene(Some((screen, None)));
        assert_eq!(
            goes(&nowhere, "Show me the engineering panel."),
            Some(view("engineering", None))
        );
        assert_eq!(
            goes(&nowhere, "Navigate to the planning page."),
            Some(view("planning", None))
        );

        let main: Vec<&VoiceScreen> = nowhere
            .screens
            .iter()
            .filter(|screen| screen.placement == ViewPlacement::Main)
            .collect();
        assert_eq!(
            main.iter()
                .map(|screen| screen.id.as_str())
                .collect::<Vec<_>>(),
            ["engineering", "design", "planning", "projects"]
        );
        for screen in &main {
            let synonyms = VOICE_VIEW_SYNONYMS
                .iter()
                .find(|(id, _)| *id == screen.id)
                .expect("every built-in view has synonyms")
                .1;
            for name in std::iter::once(screen.title.as_str()).chain(synonyms.iter().copied()) {
                for noun in [
                    "", " page", " panel", " view", " tab", " screen", " section",
                ] {
                    for go in [
                        "open",
                        "show me the",
                        "go to the",
                        "navigate to",
                        "can you open up the",
                        "switch to",
                        "jump to the",
                    ] {
                        let text = format!("{go} {name}{noun}");
                        assert_eq!(
                            goes(&nowhere, &text),
                            Some(view(&screen.id, None)),
                            "{text}"
                        );
                    }
                }
            }
        }
        assert_eq!(goes(&nowhere, "open the PM"), Some(view("planning", None)));
        assert_eq!(
            goes(&nowhere, "Take me to the workstreams, please"),
            Some(view("engineering", None))
        );
        assert_eq!(
            goes(&nowhere, "open the settings page"),
            Some(VoiceTarget::of(VoiceTargetKind::Settings)),
            "Settings has its own window and its own target"
        );
        assert_eq!(
            goes(&nowhere, "open the accounts section"),
            Some(target(
                VoiceTargetKind::SettingsSection,
                &[("section", "accounts")]
            ))
        );
        assert_eq!(
            goes(&nowhere, "show me the harness defaults"),
            Some(target(
                VoiceTargetKind::SettingsSection,
                &[("section", "harness-defaults")]
            ))
        );

        // A tab's title, when only one view has it or the view on screen does.
        let views_with = |title: &str| {
            nowhere
                .screens
                .iter()
                .filter(|screen| screen.tabs.iter().any(|tab| tab.title == title))
                .count()
        };
        for screen in &main {
            for tab in &screen.tabs {
                if main.iter().any(|other| other.title == tab.title) {
                    continue;
                }
                let expected = Some(view(&screen.id, Some(&tab.id)));
                let (tab_title, title) = (&tab.title, &screen.title);
                assert_eq!(
                    goes(&on(&screen.id), &format!("open the {tab_title} tab")),
                    expected,
                    "{tab_title} on {title}"
                );
                assert_eq!(
                    goes(&nowhere, &format!("open {title} {tab_title}")),
                    expected,
                    "{title} {tab_title}"
                );
                assert_eq!(
                    goes(
                        &nowhere,
                        &format!("show me the {tab_title} tab in the {title} view")
                    ),
                    expected
                );
                if views_with(tab_title) == 1 {
                    assert_eq!(
                        goes(&nowhere, &format!("show me the {tab_title}")),
                        expected,
                        "{tab_title}"
                    );
                } else {
                    assert_eq!(
                        answer(&nowhere, &format!("show me the {tab_title}")),
                        None,
                        "{tab_title} is in several views"
                    );
                }
            }
        }
        assert_eq!(
            goes(&nowhere, "show me the breakouts"),
            Some(view("planning", Some("breakouts")))
        );
        assert_eq!(
            goes(&nowhere, "open agents and tools"),
            Some(view("projects", Some("agents"))),
            "an ampersand in a title is said as and"
        );
        assert_eq!(
            answer(&nowhere, "open memory"),
            None,
            "Engineering and Planning both have one"
        );
        assert_eq!(
            goes(&on("planning"), "open memory"),
            Some(view("planning", Some("memory")))
        );
        assert_eq!(
            goes(&on("engineering"), "open memory"),
            Some(view("engineering", Some("memory")))
        );
        assert_eq!(answer(&on("design"), "open memory"), None);
        assert_eq!(
            goes(&nowhere, "open the design"),
            Some(view("design", None)),
            "a view outranks the Projects tab of the same name"
        );
        assert_eq!(
            goes(&nowhere, "open the work memory"),
            Some(view("engineering", Some("memory")))
        );
        assert_eq!(
            goes(&nowhere, "open the board in planning"),
            Some(view("planning", Some("board")))
        );

        for text in [
            "show me the sign",
            "engineering",
            "the planning page",
            "open the engineering page and the board",
            "open planning for atlas",
            "open the calendar",
            "open the work on login",
            "open the plan b tab",
        ] {
            assert_eq!(answer(&nowhere, text), None, "{text}");
        }

        // The names come from the layout in effect, not from a list here.
        let mut config = WorkspaceConfig::default();
        config.resolved.views.retain(|entry| entry.id != "design");
        for entry in &mut config.resolved.views {
            if entry.id == "engineering" {
                entry.title = Some("Cockpit".into());
            }
        }
        let renamed = Scene {
            screens: screens(&config),
            ..scene(None)
        };
        assert_eq!(
            goes(&renamed, "open the cockpit"),
            Some(view("engineering", None))
        );
        assert_eq!(
            answer(&renamed, "Show me the engineering panel.")
                .map(|local| local.say)
                .as_deref(),
            Some("Opening Cockpit.")
        );
        assert_eq!(
            answer(&renamed, "open the designs"),
            None,
            "a view the layout dropped is not offered"
        );
    }

    #[test]
    fn an_acknowledgement_ends_the_exchange_quietly_unless_it_answers_a_question() {
        let said_alone = [
            "Yeah, gotcha.",
            "Okay.",
            "Thanks!",
            "Cool, thanks",
            "Right, got it",
            "Okay, thank you",
            "Mhm",
            "All right, sounds good",
            "Yeah yeah",
        ];
        for ack in ACKNOWLEDGEMENTS.iter().copied().chain(said_alone) {
            assert!(is_acknowledgement(ack), "{ack}");
        }
        for more in [
            "yeah open the board",
            "gotcha, and the login fix?",
            "okay so what next",
            "thanks, now stop it",
            "no",
            "nope",
            "right click",
            "cool down the build",
            "yes please open the board",
            "stop",
        ] {
            assert!(!is_acknowledgement(more), "{more}");
        }

        let quiet = Local {
            intent: "acknowledge",
            target: None,
            say: String::new(),
        };
        assert_eq!(answer(&scene(None), "Yeah, gotcha."), Some(quiet));
        // After a question the same words are an answer, which only the server can read.
        let asked = Scene {
            last_reply_asked: true,
            ..scene(None)
        };
        assert_eq!(answer(&asked, "Yeah"), None);
        assert_eq!(answer(&asked, "Sure"), None);
        assert!(
            answer(&asked, "open the board for Atlas").is_some(),
            "a command is still a command"
        );
    }
}
