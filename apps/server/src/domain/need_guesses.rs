use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use autopilot_contracts::needs::{Condition, Need, NeedOrigin, NeedRule, NeedStrength, MAX_NEEDS};
use serde::{Deserialize, Serialize};

const OS: &str = "os";
const FOLDER_DEPTH: usize = 3;
const MAX_FOLDERS: usize = 2_000;
const MAX_FOUND_PER_SIGN: usize = 40;
const MAX_TOUCHED: usize = 40;
const RECENT_WORK: usize = 3;
const AGREEING_WORK: usize = 2;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    signs: Vec<Sign>,
    skipped: BTreeSet<String>,
    plain_folders: BTreeSet<String>,
}

#[derive(Deserialize)]
struct Sign {
    needs: Vec<String>,
    #[serde(default)]
    files: Vec<String>,
    #[serde(default)]
    words: Vec<String>,
}

static MANIFEST: LazyLock<Manifest> = LazyLock::new(|| serde_json::from_str(include_str!("need_signs.json")).expect("need_signs.json parses"));

fn name_matches(pattern: &str, name: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == name,
        Some((start, end)) => name.len() > start.len() + end.len() && name.starts_with(start) && name.ends_with(end),
    }
}

/// The folder a matching file speaks for, and the file as a person would name it.
fn matched<'a>(pattern: &str, path: &'a str) -> Option<(&'a str, &'a str)> {
    let wanted: Vec<&str> = pattern.split('/').collect();
    let names: Vec<&str> = path.split('/').collect();
    let front = names.len().checked_sub(wanted.len())?;
    if !wanted.iter().zip(&names[front..]).all(|(pattern, name)| name_matches(pattern, name)) {
        return None;
    }
    let length = |count: usize| names[..count].iter().map(|name| name.len() + 1).sum::<usize>().saturating_sub(1);
    let bundle = wanted.len() > 1 && wanted[0].starts_with('*');
    Some((&path[..length(front)], if bundle { &path[..length(front + 1)] } else { path }))
}

impl Sign {
    fn find<'a>(&self, path: &'a str) -> Option<(&'a str, &'a str)> {
        self.files.iter().find_map(|pattern| matched(pattern, path))
    }
}

/// A file that names a toolchain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    pub path: String,
    /// Its folder holds at least half of the repository, so it speaks for all work there.
    pub whole: bool,
}

/// What is kept of a repository's file list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layout {
    pub folders: Vec<String>,
    pub found: Vec<Found>,
}

fn folder_of(path: &str, depth: usize) -> Option<String> {
    let names: Vec<&str> = path.split('/').collect();
    let folders = &names[..names.len() - 1];
    (!folders.is_empty()).then(|| folders[..folders.len().min(depth)].join("/"))
}

fn inside(path: &str, folder: &str) -> bool {
    folder.is_empty() || path.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

impl Layout {
    pub fn of(paths: &[String]) -> Layout {
        let own: Vec<&str> = paths.iter().map(String::as_str).filter(|path| !path.split('/').any(|name| MANIFEST.skipped.contains(name))).collect();
        let mut folders: BTreeSet<(usize, String)> = BTreeSet::new();
        for path in &own {
            folders.extend((1..=FOLDER_DEPTH).filter_map(|depth| folder_of(path, depth)).map(|folder| (folder.matches('/').count(), folder)));
        }
        let mut found = Vec::new();
        for sign in &MANIFEST.signs {
            let mut hits: Vec<(&str, &str)> = own.iter().filter_map(|path| sign.find(path).map(|(area, _)| (area, *path))).collect();
            hits.sort_by_key(|(_, path)| (path.matches('/').count(), *path));
            hits.truncate(MAX_FOUND_PER_SIGN);
            found.extend(hits.into_iter().map(|(area, path)| Found { path: path.to_owned(), whole: own.iter().filter(|other| inside(other, area)).count() * 2 >= own.len() }));
        }
        Layout { folders: folders.into_iter().take(MAX_FOLDERS).map(|(_, folder)| folder).collect(), found }
    }
}

/// The folders a run changed, as later guesses read them.
pub fn touched(paths: &[String]) -> Vec<String> {
    paths.iter().filter_map(|path| folder_of(path, FOLDER_DEPTH)).collect::<BTreeSet<_>>().into_iter().take(MAX_TOUCHED).collect()
}

/// The innermost folder that holds all of both runs' changes, or else a folder both changed. A folder that only groups
/// others, such as `apps`, is no part of its own.
pub fn shared_part(one: &[String], other: &[String]) -> Option<String> {
    let all: Vec<Vec<&str>> = one.iter().chain(other).map(|folder| folder.split('/').collect()).collect();
    let first = all.first().filter(|_| !one.is_empty() && !other.is_empty())?;
    let common = (0..first.len()).take_while(|at| all.iter().all(|folder| folder.get(*at) == first.get(*at))).count();
    if first[..common].last().is_some_and(|name| !MANIFEST.plain_folders.contains(*name)) {
        return Some(first[..common].join("/"));
    }
    one.iter().find(|folder| other.contains(folder)).cloned()
}

/// A part of the repository the ticket is about.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Part {
    path: String,
    /// The ticket writes the path out; otherwise only a word matches the folder's name.
    written: bool,
}

struct Words(String);

impl Words {
    fn of(text: &str) -> Words {
        let spaced: String = text.chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
        Words(format!(" {} ", spaced.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()))
    }

    fn say(&self, phrase: &str) -> bool {
        self.0.contains(&Words::of(phrase).0)
    }
}

fn parts(text: &str, words: &Words, layout: &Layout) -> Vec<Part> {
    let known: BTreeSet<&str> = layout.folders.iter().map(String::as_str).collect();
    let mut parts: Vec<Part> = Vec::new();
    let edges = |c: char| !(c.is_alphanumeric() || matches!(c, '_' | '@'));
    for token in text.split(|c: char| c.is_whitespace() || matches!(c, '`' | '"' | '\'' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | ';')) {
        let path = token.trim_end_matches(edges).trim_start_matches("./");
        if !token.contains('/') || token.contains("://") {
            continue;
        }
        let top = path.split('/').take(FOLDER_DEPTH + 1).collect::<Vec<_>>();
        if (1..=top.len()).any(|count| known.contains(top[..count].join("/").as_str())) {
            parts.push(Part { path: path.to_owned(), written: true });
        }
    }
    for folder in &layout.folders {
        let name = folder.rsplit('/').next().unwrap_or(folder);
        if name.len() > 2 && !MANIFEST.plain_folders.contains(&name.to_lowercase()) && words.say(name) {
            parts.push(Part { path: folder.clone(), written: false });
        }
    }
    parts
}

/// Finished work in the same repository.
#[derive(Debug, Clone, Default)]
pub struct PastWork {
    pub touched: Vec<String>,
    /// The system it ended on.
    pub os: Option<String>,
    pub needs: Vec<Need>,
}

/// Everything needs are worked out from.
#[derive(Default)]
pub struct Evidence<'a> {
    /// The ticket's title and text.
    pub text: &'a str,
    pub stated: Vec<Need>,
    pub rules: &'a [NeedRule],
    /// `None` when the repository's files could not be read.
    pub layout: Option<&'a Layout>,
    /// Newest first.
    pub past: &'a [PastWork],
    /// A person wrote the whole list, so nothing is guessed beside it.
    pub edited: bool,
}

fn need(condition: &Condition, strength: NeedStrength, origin: NeedOrigin, because: String) -> Need {
    Need { need: condition.to_string(), strength, origin, because: Some(because) }
}

fn key_of(need: &Need) -> Option<String> {
    need.condition().map(|condition| condition.key)
}

fn from_rules(rules: &[NeedRule], parts: &[Part]) -> Vec<Need> {
    let mut needs = Vec::new();
    for rule in rules {
        let (strength, because) = match &rule.path {
            None => (NeedStrength::Must, "playbook rule for all work".to_owned()),
            Some(path) => {
                let here: Vec<&Part> = parts.iter().filter(|part| inside(&part.path, path)).collect();
                if here.is_empty() {
                    continue;
                }
                let strength = if here.iter().any(|part| part.written) { NeedStrength::Must } else { NeedStrength::Guess };
                (strength, format!("playbook rule for {path}"))
            }
        };
        needs.extend(rule.needs.iter().map(|condition| need(condition, strength, NeedOrigin::Playbook, because.clone())));
    }
    needs
}

fn from_signs(evidence: &Evidence<'_>, words: &Words, parts: &[Part]) -> Vec<Need> {
    let mut guesses: Vec<(Need, bool)> = Vec::new();
    for sign in &MANIFEST.signs {
        let word = sign.words.iter().find(|word| words.say(word));
        let file = evidence.layout.and_then(|layout| {
            let mut hits = layout.found.iter().filter_map(|found| sign.find(&found.path).map(|(area, shown)| (found.whole, area, shown)));
            hits.find(|(whole, area, _)| *whole || word.is_some() || parts.iter().any(|part| inside(&part.path, area)))
        });
        let alone = sign.files.is_empty() || evidence.layout.is_none();
        let (origin, because) = match (file, word) {
            (Some((_, _, shown)), _) => (NeedOrigin::Detected, format!("found {shown}")),
            (None, Some(word)) if alone => (NeedOrigin::Ticket, format!("the ticket mentions {word}")),
            _ => continue,
        };
        let conditions = sign.needs.iter().filter_map(|text| Condition::parse(text).ok());
        guesses.extend(conditions.map(|condition| (need(&condition, NeedStrength::Guess, origin, because.clone()), file.is_none())));
    }
    let systems: BTreeSet<&str> = guesses.iter().filter(|(guess, _)| key_of(guess).as_deref() == Some(OS)).map(|(guess, _)| guess.need.as_str()).collect();
    let torn = systems.len() > 1;
    guesses.into_iter().filter(|(guess, from_word)| !(torn && *from_word && key_of(guess).as_deref() == Some(OS))).map(|(guess, _)| guess).collect()
}

fn from_past(past: &[PastWork], parts: &[Part]) -> Vec<Need> {
    let about = |work: &&PastWork| work.touched.iter().any(|folder| parts.iter().any(|part| inside(folder, &part.path) || inside(&part.path, folder)));
    let recent: Vec<&PastWork> = past.iter().filter(about).take(RECENT_WORK).collect();
    let mut stated: BTreeMap<&str, (usize, &Need)> = BTreeMap::new();
    for work in &recent {
        let musts = work.needs.iter().filter(|need| need.strength == NeedStrength::Must && need.origin != NeedOrigin::Playbook);
        for need in musts {
            stated.entry(need.need.as_str()).or_insert((0, need)).0 += 1;
        }
    }
    let mut guesses: Vec<Need> = stated
        .into_values()
        .filter(|(times, _)| *times >= AGREEING_WORK)
        .filter_map(|(times, stated)| Some(need(&stated.condition()?, NeedStrength::Guess, NeedOrigin::History, format!("{times} of the last {} workstreams there needed it", recent.len()))))
        .collect();

    // Work that was steered to a system says nothing about which system it needs.
    let free = |work: &&PastWork| work.os.is_some() && !work.needs.iter().any(|need| key_of(need).as_deref() == Some(OS));
    let ended: Vec<&str> = past.iter().filter(about).filter(free).take(RECENT_WORK).filter_map(|work| work.os.as_deref()).collect();
    if let [os, rest @ ..] = ended.as_slice() {
        let elsewhere = past.iter().any(|work| work.os.as_deref().is_some_and(|other| other != *os));
        if ended.len() == RECENT_WORK && rest.iter().all(|other| other == os) && elsewhere {
            guesses.extend(Condition::parse(&format!("{OS}={os}")).ok().map(|condition| {
                need(&condition, NeedStrength::Guess, NeedOrigin::History, format!("the last {RECENT_WORK} workstreams there ended on {}", condition.words()))
            }));
        }
    }
    guesses
}

/// What the work needs from its computer: what was stated and what the playbook asks for, then what can be guessed.
pub fn work_out(evidence: &Evidence<'_>) -> Vec<Need> {
    let words = Words::of(evidence.text);
    let parts = evidence.layout.map(|layout| parts(evidence.text, &words, layout)).unwrap_or_default();
    let (ruled, mut guesses): (Vec<Need>, Vec<Need>) = from_rules(evidence.rules, &parts).into_iter().partition(|need| need.strength == NeedStrength::Must);
    let mut needs = evidence.stated.clone();
    for rule in ruled {
        if !needs.iter().any(|known| known.need == rule.need) {
            needs.push(rule);
        }
    }
    if evidence.edited {
        return needs;
    }
    guesses.extend(from_signs(evidence, &words, &parts));
    guesses.extend(from_past(evidence.past, &parts));
    for guess in guesses {
        let key = key_of(&guess);
        if needs.len() < MAX_NEEDS && !needs.iter().any(|known| key_of(known) == key) {
            needs.push(guess);
        }
    }
    needs
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_contracts::needs::parse_rules;

    fn paths(list: &[&str]) -> Vec<String> {
        list.iter().map(|path| (*path).to_owned()).collect()
    }

    #[test]
    fn two_runs_share_the_innermost_folder_around_their_changes() {
        let shared = |one: &[&str], other: &[&str]| shared_part(&paths(one), &paths(other));
        assert_eq!(shared(&["apps/ios/Shop", "apps/ios/Tests"], &["apps/ios/Shop"]).as_deref(), Some("apps/ios"));
        assert_eq!(shared(&["apps/ios/Shop", "docs"], &["apps/ios/Shop"]).as_deref(), Some("apps/ios/Shop"));
        assert_eq!(shared(&["apps/ios"], &["services/api"]), None);
        assert_eq!(shared(&["apps/ios"], &["apps/web"]), None);
        assert_eq!(shared(&[], &["apps/ios"]), None);
    }

    fn monorepo() -> Layout {
        Layout::of(&paths(&[
            "package.json",
            "apps/ios/Shop.xcodeproj/project.pbxproj",
            "apps/ios/Shop/Cart.swift",
            "apps/android/app/src/main/AndroidManifest.xml",
            "apps/android/build.gradle.kts",
            "apps/web/src/pages/cart.tsx",
            "apps/web/src/pages/home.tsx",
            "apps/web/src/index.tsx",
            "services/billing/Dockerfile",
            "services/billing/src/main.rs",
            "apps/web/node_modules/native/ios/Native.xcodeproj/project.pbxproj",
        ]))
    }

    fn lines(evidence: &Evidence<'_>) -> Vec<String> {
        work_out(evidence).iter().map(Need::line).collect()
    }

    fn about(text: &str) -> Vec<String> {
        lines(&Evidence { text, layout: Some(&monorepo()), ..Evidence::default() })
    }

    #[test]
    fn every_sign_names_facts_a_computer_can_have() {
        for sign in &MANIFEST.signs {
            assert!(!sign.files.is_empty() || !sign.words.is_empty(), "{:?} can never match", sign.needs);
            for need in &sign.needs {
                let condition = Condition::parse(need).unwrap();
                let measured = matches!(condition.key.as_str(), "os" | "docker.ready") || autopilot_contracts::devices::device_probes().iter().any(|probe| probe.key == condition.key);
                assert!(measured, "no computer reports {need}");
            }
        }
    }

    #[test]
    fn only_the_part_a_ticket_is_about_counts_in_a_monorepo() {
        let node = "Node (guessed: found package.json)";
        assert_eq!(about("Rename the cart button"), [node], "the root speaks for all work, one app does not");
        assert_eq!(about("Fix the crash in apps/ios/Shop/Cart.swift."), ["macOS (guessed: found apps/ios/Shop.xcodeproj)", "Xcode (guessed: found apps/ios/Shop.xcodeproj)", node]);
        assert_eq!(about("The iPhone app shows an empty cart")[..2], about("Fix the crash in apps/ios/Shop/Cart.swift.")[..2]);
        assert_eq!(about("Billing sends two receipts"), ["working Docker (guessed: found services/billing/Dockerfile)", node]);
        let android = about("Android: the back button closes the app");
        assert_eq!(android[0], "Android SDK (guessed: found apps/android/app/src/main/AndroidManifest.xml)");
        assert!(android[1].starts_with("Java (guessed: found apps/android/build.gradle.kts"), "{android:?}");
        assert!(about("See https://example.com/apps/ios/Shop").len() < 4);
    }

    #[test]
    fn an_app_that_is_the_repository_needs_no_mention() {
        let layout = Layout::of(&paths(&["README.md", "Shop/Shop.xcodeproj/project.pbxproj", "Shop/App.swift", "Shop/Cart.swift"]));
        let guessed = lines(&Evidence { text: "Rename the button", layout: Some(&layout), ..Evidence::default() });
        assert_eq!(guessed, ["macOS (guessed: found Shop/Shop.xcodeproj)", "Xcode (guessed: found Shop/Shop.xcodeproj)"]);
    }

    #[test]
    fn words_stand_alone_only_without_files_that_could_say_otherwise() {
        let web = Layout::of(&paths(&["package.json", "src/index.ts"]));
        let said = |text: &str, layout: Option<&Layout>| lines(&Evidence { text, layout, ..Evidence::default() });
        assert_eq!(said("The menu is cut off on iOS Safari", Some(&web)), ["Node (guessed: found package.json)"], "a website needs no Xcode");
        assert_eq!(said("The iOS build fails", None), ["macOS (guessed: the ticket mentions iOS)", "Xcode (guessed: the ticket mentions iOS)"]);
        assert_eq!(said("Train it with CUDA", Some(&web))[0], "CUDA GPU (guessed: the ticket mentions CUDA)");
        assert_eq!(said("It works on macOS but not on Linux", None), Vec::<String>::new(), "two systems say nothing about which one");
        assert_eq!(said("The Linux build of the iOS tools", None), ["Xcode (guessed: the ticket mentions iOS)"]);
        assert_eq!(said("Make it more dockerish, biosphere", None), Vec::<String>::new(), "whole words only");
    }

    #[test]
    fn a_playbook_rule_is_required_where_the_ticket_names_the_folder() {
        let rules = parse_rules("linux\napps/web -> node>=22\napps/android -> kvm").unwrap();
        let layout = monorepo();
        let ruled = |text: &str| lines(&Evidence { text, rules: &rules, layout: Some(&layout), ..Evidence::default() });
        let written = ruled("Change `apps/web/src/index.tsx`");
        assert_eq!(written, ["Linux (playbook rule for all work)", "Node 22 or later (playbook rule for apps/web)"]);
        let named = ruled("The android build is slow");
        assert_eq!(named[..2], ["Linux (playbook rule for all work)", "KVM (guessed: playbook rule for apps/android)"], "a word is not enough to make it wait");
    }

    #[test]
    fn what_was_stated_wins_and_a_list_a_person_wrote_is_complete() {
        let layout = monorepo();
        let stated = vec![Need::must(&Condition::parse("linux").unwrap(), NeedOrigin::Agent)];
        let mut evidence = Evidence { text: "Fix apps/ios/Shop", stated, layout: Some(&layout), ..Evidence::default() };
        assert_eq!(lines(&evidence)[..2], ["Linux (asked for by an agent)", "Xcode (guessed: found apps/ios/Shop.xcodeproj)"]);
        evidence.edited = true;
        assert_eq!(lines(&evidence), ["Linux (asked for by an agent)"]);
        evidence.stated = Vec::new();
        assert!(lines(&evidence).is_empty(), "a person removed every guess");
    }

    #[test]
    fn earlier_work_in_the_same_part_hints_at_what_it_needs() {
        let layout = Layout::of(&paths(&["ui/mac/App.txt", "ui/web/index.html", "server/main.txt"]));
        let work = |folder: &str, os: &str, needs: &[Need]| PastWork { touched: paths(&[folder]), os: Some(os.into()), needs: needs.to_vec() };
        let guessed = |past: &[PastWork]| lines(&Evidence { text: "Polish the mac window", layout: Some(&layout), past, ..Evidence::default() });
        let gui = Need::must(&Condition::parse("gui").unwrap(), NeedOrigin::Agent);
        let steered = Need { strength: NeedStrength::Guess, ..Need::must(&Condition::parse("macos").unwrap(), NeedOrigin::History) };

        let mut past = vec![work("ui/mac", "macos", &[]), work("ui/mac", "macos", &[]), work("ui/mac", "macos", &[])];
        assert!(guessed(&past).is_empty(), "everything ran there, so it says nothing");
        past.push(work("server", "linux", &[]));
        assert_eq!(guessed(&past), ["macOS (guessed: the last 3 workstreams there ended on macOS)"]);
        past[0].needs = vec![steered];
        assert!(guessed(&past).is_empty(), "a guess is no evidence for itself");

        let asked = [work("ui/mac", "linux", std::slice::from_ref(&gui)), work("ui/web", "linux", &[]), work("ui/mac", "macos", &[gui])];
        assert_eq!(guessed(&asked), ["screen session (guessed: 2 of the last 2 workstreams there needed it)"]);
    }

    #[test]
    fn a_run_remembers_folders_not_files() {
        assert_eq!(touched(&paths(&["README.md", "apps/ios/Shop/Views/Cart.swift", "apps/ios/Shop/App.swift", "docs/a.md"])), ["apps/ios/Shop", "docs"]);
    }
}
