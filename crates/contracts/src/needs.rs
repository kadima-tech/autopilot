use std::cmp::Ordering;
use std::fmt;
use std::sync::LazyLock;

use regex::Regex;

use crate::devices::{device_probes, fact_os, DeviceFactView, DeviceView, PRESENT};
use crate::view;

/// Whether a job waits for a need or only prefers it.
#[crate::contract(derive(Default))]
pub enum NeedStrength {
    /// Never dropped: the job waits until a device has it.
    #[default]
    Must,
    /// The platform inferred it: it counts as a must while a device with a free slot has it, and is a preference otherwise.
    Guess,
}

/// Who says a job needs something.
#[crate::contract(derive(Default))]
pub enum NeedOrigin {
    #[default]
    User,
    Ticket,
    Playbook,
    Agent,
    /// Autopilot itself: the harness, the project's services, the computer a workstream is tied to.
    Platform,
    Detected,
    History,
}

/// One thing a job needs from the device it runs on.
#[view(derive(Eq))]
pub struct Need {
    /// A fact, with an optional comparison: `os=macos`, `toolchain.xcode>=16`, `docker.ready`, `device=rt_studio`.
    pub need: String,
    pub strength: NeedStrength,
    pub origin: NeedOrigin,
    /// What it was worked out from, such as `found ios/App.xcodeproj`; null when it was stated.
    pub because: Option<String>,
}

impl Need {
    pub fn must(condition: &Condition, origin: NeedOrigin) -> Need {
        Need { need: condition.to_string(), strength: NeedStrength::Must, origin, because: None }
    }

    pub fn condition(&self) -> Option<Condition> {
        Condition::parse(&self.need).ok()
    }

    /// The need in words and where it comes from: `Xcode (guessed: found ios/App.xcodeproj)`.
    pub fn line(&self) -> String {
        let words = self.condition().map_or_else(|| self.need.clone(), |condition| condition.words());
        let said = match self.origin {
            NeedOrigin::User | NeedOrigin::Platform => None,
            NeedOrigin::Ticket => Some("on the ticket"),
            NeedOrigin::Playbook => Some("in the playbook"),
            NeedOrigin::Agent => Some("asked for by an agent"),
            NeedOrigin::Detected | NeedOrigin::History => Some("worked out"),
        };
        let source = match (self.strength, self.because.as_deref()) {
            (NeedStrength::Guess, Some(because)) => Some(format!("guessed: {because}")),
            (NeedStrength::Guess, None) => Some("guessed".to_owned()),
            (NeedStrength::Must, because) => because.or(said).map(str::to_owned),
        };
        source.map_or_else(|| words.clone(), |source| format!("{words} ({source})"))
    }
}

/// What a ticket's next run needs from its computer.
#[view(derive(Eq))]
pub struct TicketNeeds {
    /// A person wrote the list on the ticket, so nothing is guessed beside it.
    pub edited: bool,
    pub needs: Vec<Need>,
}

/// What placement made of one device for one job.
#[crate::contract]
pub enum DeviceVerdict {
    /// The job runs here.
    Chosen,
    /// It could have run here.
    Fits,
    /// It has no free slot; what only a claim can check is not checked.
    Busy,
    Offline,
    /// Something the job needs is missing.
    Unfit,
}

impl DeviceVerdict {
    pub fn label(self) -> &'static str {
        match self {
            DeviceVerdict::Chosen => "Chosen",
            DeviceVerdict::Fits => "Fits too",
            DeviceVerdict::Busy => "No free slot",
            DeviceVerdict::Offline => "Offline",
            DeviceVerdict::Unfit => "Does not fit",
        }
    }
}

/// One device placement looked at for a job.
#[view(derive(Eq))]
pub struct ConsideredDevice {
    pub device_id: String,
    pub name: String,
    pub verdict: DeviceVerdict,
    /// Why it does not fit; null when it does.
    pub reason: Option<String>,
}

/// How one device compares with the needs a caller asked about.
#[view(derive(Eq))]
pub struct DeviceMatch {
    pub device_id: String,
    /// What it lacks, in words; empty when it fits.
    pub missing: Vec<String>,
}

/// Why a job runs where it runs, or why it still waits.
#[view(derive(Eq))]
pub struct PlacementView {
    /// The run or turn.
    pub job_id: String,
    /// `workstream`, `node`, `planning`, `design` or `supervisor`.
    pub job_kind: String,
    /// The device that got the job; null while it waits.
    pub device_id: Option<String>,
    pub device_name: Option<String>,
    /// The lease or turn epoch this placement led to; null while it waits.
    pub epoch: Option<i64>,
    pub reason: String,
    /// The device that ranking prefers, when it is not the one that got the job.
    pub preferred: Option<PreferredDevice>,
    pub needs: Vec<Need>,
    /// Guessed needs no device with a free slot has, so the job did not wait for them.
    pub dropped: Vec<String>,
    pub considered: Vec<ConsideredDevice>,
    pub created_at: String,
}

impl PlacementView {
    /// Where the job is and why, in one line.
    pub fn line(&self) -> String {
        match self.device_name.as_ref().or(self.device_id.as_ref()) {
            Some(device) => format!("Runs on {device}: {}", self.reason),
            None => self.reason.clone(),
        }
    }

    /// The needs that count, and the guesses that were given up.
    pub fn need_groups(&self) -> (Vec<&Need>, Vec<&Need>) {
        self.needs.iter().partition(|need| need.strength == NeedStrength::Must || !self.dropped.contains(&need.need))
    }

    /// The needs with their sources, one line a group.
    pub fn need_lines(&self) -> Vec<String> {
        let (held, dropped) = self.need_groups();
        let line = |label: &str, needs: &[&Need]| (!needs.is_empty()).then(|| format!("{label}: {}", needs.iter().map(|need| need.line()).collect::<Vec<_>>().join(" · ")));
        [line("Needs", &held), line("Did not wait for", &dropped)].into_iter().flatten().collect()
    }
}

/// The device ranking would have picked, and why.
#[view(derive(Eq))]
pub struct PreferredDevice {
    pub device_id: String,
    pub device_name: String,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comparison {
    Is,
    AtLeast,
    AtMost,
    Above,
    Below,
}

const COMPARISONS: [(&str, Comparison); 5] =
    [(">=", Comparison::AtLeast), ("<=", Comparison::AtMost), (">", Comparison::Above), ("<", Comparison::Below), ("=", Comparison::Is)];

/// A parsed need: a fact's key, and how its value must compare.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition {
    pub key: String,
    pub wanted: Option<(Comparison, String)>,
}

const DEVICE_KEY: &str = "device";
const MAX_NEED: usize = 200;
/// The most needs one job may state.
pub const MAX_NEEDS: usize = 20;

static NEED_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9]+(?:[._-][a-z0-9]+)*$").expect("static pattern"));

/// A short name, the fact it stands for, and the value it implies.
const SHORT_NAMES: [(&str, &str, Option<&str>); 5] =
    [("macos", "os", Some("macos")), ("windows", "os", Some("windows")), ("linux", "os", Some("linux")), ("docker", "docker.ready", None), ("gpu", "gpu.cuda", None)];

fn full_key(short: &str) -> (String, Option<&'static str>) {
    if let Some((_, key, implied)) = SHORT_NAMES.iter().find(|(name, ..)| *name == short) {
        return ((*key).into(), *implied);
    }
    let toolchain = format!("toolchain.{short}");
    let known = device_probes().iter().any(|probe| probe.key == toolchain);
    (if known { toolchain } else { short.into() }, None)
}

fn version(text: &str) -> Option<Vec<u64>> {
    text.trim().split(['.', '_', '-']).map(|part| part.parse().ok()).collect()
}

fn compare(have: &[u64], want: &[u64]) -> Ordering {
    let at = |parts: &[u64], ix: usize| parts.get(ix).copied().unwrap_or(0);
    (0..have.len().max(want.len())).map(|ix| at(have, ix).cmp(&at(want, ix))).find(|order| order.is_ne()).unwrap_or(Ordering::Equal)
}

impl Comparison {
    fn sign(self) -> &'static str {
        COMPARISONS.iter().find(|(_, known)| *known == self).map_or("=", |(sign, _)| sign)
    }

    fn holds(self, have: &str, want: &str) -> bool {
        let versions = version(have).zip(version(want));
        if self == Comparison::Is {
            return have.eq_ignore_ascii_case(want) || versions.is_some_and(|(have, want)| have.starts_with(&want));
        }
        let Some((have, want)) = versions else { return false };
        let order = compare(&have, &want);
        match self {
            Comparison::AtLeast => order.is_ge(),
            Comparison::AtMost => order.is_le() || have.starts_with(&want),
            Comparison::Above => order.is_gt() && !have.starts_with(&want),
            Comparison::Below => order.is_lt(),
            Comparison::Is => false,
        }
    }
}

impl fmt::Display for Condition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.wanted {
            Some((comparison, value)) => write!(f, "{}{}{value}", self.key, comparison.sign()),
            None => f.write_str(&self.key),
        }
    }
}

impl Condition {
    pub fn has(key: impl Into<String>) -> Condition {
        Condition { key: key.into(), wanted: None }
    }

    /// The job is tied to this device.
    pub fn device(id: &str) -> Condition {
        Condition { key: DEVICE_KEY.into(), wanted: Some((Comparison::Is, id.into())) }
    }

    /// `macos`, `xcode>=16`, `docker`, `access:gcloud/my-project`, `device:mac-studio`, or any fact by its own name.
    pub fn parse(text: &str) -> Result<Condition, String> {
        let text = text.trim();
        let refused = || format!("\"{text}\" is not a need. Name what the computer must have, such as macos, xcode>=16, docker or access:gcloud/my-project.");
        if text.is_empty() || text.len() > MAX_NEED || text.contains(char::is_control) {
            return Err(refused());
        }
        let split = COMPARISONS.iter().filter_map(|(sign, comparison)| text.find(sign).map(|at| (at, sign.len(), *comparison)));
        let (key, wanted) = match split.min_by_key(|(at, length, _)| (*at, std::cmp::Reverse(*length))) {
            Some((at, length, comparison)) => (&text[..at], Some((comparison, text[at + length..].trim().to_owned()))),
            None => match text.split_once(':') {
                Some(("access", target)) => {
                    let (name, value) = target.split_once('/').map_or((target, None), |(name, value)| (name, Some(value)));
                    return Condition::of(&format!("access.{name}"), value.map(|value| (Comparison::Is, value.to_owned())), refused);
                }
                Some((DEVICE_KEY, device)) => return Condition::of(DEVICE_KEY, Some((Comparison::Is, device.to_owned())), refused),
                _ => (text, None),
            },
        };
        Condition::of(key, wanted, refused)
    }

    fn of(key: &str, wanted: Option<(Comparison, String)>, refused: impl Fn() -> String) -> Result<Condition, String> {
        let short = key.trim().to_lowercase();
        let (key, implied) = full_key(&short);
        let wanted = match (implied, wanted) {
            (Some(_), Some(_)) => return Err(refused()),
            (Some(value), None) => Some((Comparison::Is, value.to_owned())),
            (None, wanted) => wanted.map(|(comparison, value)| (comparison, if key == "os" { fact_os(&value.to_lowercase()) } else { value })),
        };
        let compares = |(comparison, value): &(Comparison, String)| !value.is_empty() && (*comparison == Comparison::Is || version(value).is_some());
        if !NEED_KEY.is_match(&key) || !wanted.as_ref().is_none_or(compares) || (key == DEVICE_KEY && wanted.is_none()) {
            return Err(refused());
        }
        Ok(Condition { key, wanted })
    }

    /// The need as a person types it: `macos`, `xcode>=16`.
    pub fn short(&self) -> String {
        let is = |wanted: &str| matches!(&self.wanted, Some((Comparison::Is, value)) if value == wanted);
        if let Some((name, ..)) = SHORT_NAMES.iter().find(|(_, key, implied)| *key == self.key && implied.is_some_and(is)) {
            return (*name).to_owned();
        }
        let named = SHORT_NAMES.iter().find(|(_, key, implied)| *key == self.key && implied.is_none()).map(|(name, ..)| *name);
        let toolchain = self.key.strip_prefix("toolchain.").filter(|name| full_key(name).0 == self.key);
        let key = named.or(toolchain).unwrap_or(&self.key).to_owned();
        Condition { key, wanted: self.wanted.clone() }.to_string()
    }

    /// Why this device does not meet it; `None` when it does.
    pub fn shortfall(&self, device_id: &str, device_name: &str, facts: &[DeviceFactView]) -> Option<String> {
        if self.key == DEVICE_KEY {
            let slug = |text: &str| text.trim().to_lowercase().replace(char::is_whitespace, "-");
            let wanted = self.wanted.as_ref().map(|(_, value)| value.as_str()).unwrap_or_default();
            let named = wanted == device_id || slug(wanted) == slug(device_name);
            return (!named).then(|| "it is another computer".to_owned());
        }
        let Some(fact) = facts.iter().find(|fact| fact.key == self.key) else { return Some(format!("it has no {}", self.subject())) };
        let (comparison, wanted) = self.wanted.as_ref()?;
        if comparison.holds(&fact.value, wanted) {
            return None;
        }
        Some(match (self.key.as_str(), fact.value.as_str()) {
            ("os", value) => format!("it runs {}", system(value)),
            (_, PRESENT) => format!("its {} has no known version", self.subject()),
            (_, value) => format!("it has {} {value}", self.subject()),
        })
    }

    fn subject(&self) -> String {
        match self.key.as_str() {
            "os" => "known system".into(),
            "docker.ready" => "working Docker".into(),
            "gpu.cuda" => "CUDA GPU".into(),
            "gui" => "screen session".into(),
            "kvm" => "KVM".into(),
            "toolchain.xcode" => "Xcode".into(),
            "toolchain.android-sdk" => "Android SDK".into(),
            key => {
                let name = key.strip_prefix("toolchain.").or_else(|| key.strip_prefix("harness.")).unwrap_or(key);
                if name == key { key.to_owned() } else { name[..1].to_uppercase() + &name[1..] }
            }
        }
    }

    /// The need in words: `macOS`, `Xcode 16 or later`.
    pub fn words(&self) -> String {
        match &self.wanted {
            None => self.subject(),
            Some((_, value)) if self.key == "os" => system(value).to_owned(),
            Some((_, value)) if self.key == DEVICE_KEY => value.clone(),
            Some((Comparison::Is, value)) => format!("{} {value}", self.subject()),
            Some((Comparison::AtLeast, value)) => format!("{} {value} or later", self.subject()),
            Some((Comparison::AtMost, value)) => format!("{} {value} or earlier", self.subject()),
            Some((Comparison::Above, value)) => format!("{} later than {value}", self.subject()),
            Some((Comparison::Below, value)) => format!("{} earlier than {value}", self.subject()),
        }
    }
}

fn system(os: &str) -> &str {
    match os {
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        other => other,
    }
}

/// `macos, Xcode 16 or later and working Docker`.
pub fn listed(words: &[String]) -> String {
    match words {
        [] => String::new(),
        [only] => only.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// The needs in a list such as `macos,xcode>=16`; repeats are dropped.
pub fn parse_needs<'a>(texts: impl IntoIterator<Item = &'a str>) -> Result<Vec<Condition>, String> {
    let mut needs: Vec<Condition> = Vec::new();
    for text in texts.into_iter().flat_map(|text| text.split(',')).filter(|text| !text.trim().is_empty()) {
        let need = Condition::parse(text)?;
        if !needs.contains(&need) {
            needs.push(need);
        }
    }
    if needs.len() > MAX_NEEDS {
        return Err(format!("A job can state at most {MAX_NEEDS} needs."));
    }
    Ok(needs)
}

/// What work in one part of the repository needs, from one line of the playbook's `needs` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeedRule {
    /// The folder or file it is about; `None` for all the project's work.
    pub path: Option<String>,
    pub needs: Vec<Condition>,
}

const RULE_ARROWS: [&str; 3] = ["\u{2192}", "=>", "->"];
const MAX_RULES: usize = 40;

fn rule_path(text: &str) -> Result<String, String> {
    let path = text.trim().trim_matches('`').trim_start_matches("./");
    let path = path.trim_end_matches("**").trim_end_matches('*').trim_end_matches('/');
    if path.is_empty() || path.starts_with('/') || path.contains(['*', '?', '[', '{']) || path.contains(char::is_whitespace) {
        return Err(format!("\"{}\" is not a folder. Start the line with one, such as apps/ios/** -> macos, xcode.", text.trim()));
    }
    Ok(path.to_owned())
}

/// The playbook's `needs` entry: one rule a line, `macos, xcode>=16` for all work or `apps/ios/** -> macos, xcode>=16`.
pub fn parse_rules(text: &str) -> Result<Vec<NeedRule>, String> {
    let rules = text
        .lines()
        .map(|line| line.trim().trim_start_matches("- "))
        .filter(|line| !line.is_empty())
        .map(|line| {
            let split = RULE_ARROWS.iter().find_map(|arrow| line.split_once(arrow));
            let (path, needs) = match split {
                Some((path, needs)) => (Some(rule_path(path)?), needs),
                None => (None, line),
            };
            let needs = parse_needs([needs])?;
            if needs.is_empty() {
                return Err(format!("\"{line}\" names no need. Say what the computer must have, such as macos, xcode>=16."));
            }
            Ok(NeedRule { path, needs })
        })
        .collect::<Result<Vec<_>, String>>()?;
    if rules.len() > MAX_RULES {
        return Err(format!("The playbook can hold at most {MAX_RULES} need rules."));
    }
    Ok(rules)
}

/// What the device lacks of these needs, in words; empty when it meets them all.
pub fn missing(needs: &[Condition], device: &DeviceView) -> Vec<String> {
    needs.iter().filter_map(|need| need.shortfall(&device.id, &device.name, &device.facts)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::FactSource;

    fn facts(pairs: &[(&str, &str)]) -> Vec<DeviceFactView> {
        let fact = |(key, value): &(&str, &str)| DeviceFactView { key: (*key).into(), value: (*value).into(), source: FactSource::Probed, checked_at: String::new() };
        pairs.iter().map(fact).collect()
    }

    fn why(need: &str, pairs: &[(&str, &str)]) -> Option<String> {
        Condition::parse(need).unwrap().shortfall("rt_studio", "Mac Studio", &facts(pairs))
    }

    #[test]
    fn short_names_stand_for_the_facts_computers_report() {
        for (short, full) in [
            ("macos", "os=macos"),
            (" Linux ", "os=linux"),
            ("os=darwin", "os=macos"),
            ("xcode>=16", "toolchain.xcode>=16"),
            ("rust", "toolchain.rust"),
            ("android-sdk", "toolchain.android-sdk"),
            ("docker", "docker.ready"),
            ("gpu", "gpu.cuda"),
            ("gui", "gui"),
            ("access:gcloud/proj-x", "access.gcloud=proj-x"),
            ("access:github", "access.github"),
            ("device:mac-studio", "device=mac-studio"),
            ("harness.claude", "harness.claude"),
            ("net.vpn = corp", "net.vpn=corp"),
        ] {
            let parsed = Condition::parse(short).unwrap();
            assert_eq!(parsed.to_string(), full);
            assert_eq!(Condition::parse(full).unwrap(), parsed, "the stored form reads back the same");
        }
        for nonsense in ["", "Not A Key", "xcode>=", "xcode>=new", "macos=14", "device", "=16", "a\nb"] {
            assert!(Condition::parse(nonsense).is_err(), "{nonsense:?}");
        }
    }

    #[test]
    fn versions_compare_by_number_and_a_shorter_one_covers_its_releases() {
        let xcode = |need: &str| why(need, &[("toolchain.xcode", "16.2")]).is_none();
        for met in ["xcode", "xcode=16", "xcode=16.2", "xcode>=16", "xcode>=9", "xcode<=16", "xcode>15", "xcode<17"] {
            assert!(xcode(met), "{met}");
        }
        for unmet in ["xcode=1", "xcode=16.20", "xcode>=16.10", "xcode>16", "xcode<16.2", "xcode<=15"] {
            assert!(!xcode(unmet), "{unmet}");
        }
        assert_eq!(why("harness.codex>=1", &[("harness.codex", "true")]).unwrap(), "its Codex has no known version");
    }

    #[test]
    fn a_shortfall_says_what_the_computer_has_instead() {
        assert_eq!(why("macos", &[("os", "linux")]).unwrap(), "it runs Linux");
        assert_eq!(why("xcode>=16", &[("os", "macos")]).unwrap(), "it has no Xcode");
        assert_eq!(why("xcode>=16", &[("toolchain.xcode", "15.4")]).unwrap(), "it has Xcode 15.4");
        assert_eq!(why("access:gcloud/proj-x", &[("access.gcloud", "proj-y")]).unwrap(), "it has access.gcloud proj-y");
        assert_eq!(why("device:mac-studio", &[]), None);
        assert_eq!(why("device:rt_studio", &[]), None);
        assert!(why("device:laptop", &[]).is_some());
    }

    #[test]
    fn a_need_says_where_it_comes_from() {
        let need = |strength, origin, because: Option<&str>| Need { need: "toolchain.xcode>=16".into(), strength, origin, because: because.map(str::to_owned) };
        assert_eq!(need(NeedStrength::Must, NeedOrigin::User, None).line(), "Xcode 16 or later");
        assert_eq!(need(NeedStrength::Must, NeedOrigin::Ticket, None).line(), "Xcode 16 or later (on the ticket)");
        assert_eq!(need(NeedStrength::Must, NeedOrigin::Playbook, Some("playbook rule for apps/ios")).line(), "Xcode 16 or later (playbook rule for apps/ios)");
        assert_eq!(need(NeedStrength::Guess, NeedOrigin::Detected, Some("found ios/App.xcodeproj")).line(), "Xcode 16 or later (guessed: found ios/App.xcodeproj)");
        let stored: Need = serde_json::from_str(r#"{ "need": "gui", "strength": "guess", "origin": "detected" }"#).unwrap();
        assert_eq!(stored.line(), "screen session (guessed)", "a need stored before sources were kept still reads");
        let placed: PlacementView = serde_json::from_value(serde_json::json!({
            "jobId": "run_1", "jobKind": "workstream", "deviceId": "rt_box", "deviceName": "Box", "epoch": 1, "reason": "it was free", "preferred": null,
            "needs": [stored, need(NeedStrength::Must, NeedOrigin::User, None)], "dropped": ["gui"], "considered": [], "createdAt": "2026-12-23T00:00:00Z"
        }))
        .unwrap();
        assert_eq!(placed.need_lines(), ["Needs: Xcode 16 or later", "Did not wait for: screen session (guessed)"]);
    }

    #[test]
    fn a_need_reads_back_from_its_short_form() {
        let short = |need: &str| Condition::parse(need).unwrap().short();
        assert_eq!(short("os=macos"), "macos");
        assert_eq!(short("toolchain.xcode>=16"), "xcode>=16");
        assert_eq!(short("docker.ready"), "docker");
        for need in ["linux", "windows", "gpu", "gpu>=12", "node=24", "gui", "arch=arm64", "access:gcloud/my-project", "device:mac-studio", "toolchain.unheard-of"] {
            assert_eq!(Condition::parse(&short(need)), Condition::parse(need), "{need}");
        }
    }

    #[test]
    fn playbook_rules_name_a_folder_or_all_work() {
        let rules = parse_rules("docker\n\n- `apps/ios/**` \u{2192} macos, xcode>=16\napps/model/* -> gpu\n./tools/run.sh => linux").unwrap();
        let read: Vec<(Option<&str>, String)> = rules.iter().map(|rule| (rule.path.as_deref(), rule.needs.iter().map(Condition::to_string).collect::<Vec<_>>().join(","))).collect();
        assert_eq!(
            read,
            [
                (None, "docker.ready".to_owned()),
                (Some("apps/ios"), "os=macos,toolchain.xcode>=16".to_owned()),
                (Some("apps/model"), "gpu.cuda".to_owned()),
                (Some("tools/run.sh"), "os=linux".to_owned()),
            ]
        );
        assert_eq!(parse_rules(" \n").unwrap(), []);
        for wrong in ["Use a Mac for iOS", "** -> macos", "apps/*/ios -> macos", "/abs -> macos", "apps/ios ->", "apps/ios -> Not A Need"] {
            assert!(parse_rules(wrong).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn needs_read_as_words() {
        let words = |needs: &str| listed(&parse_needs([needs]).unwrap().iter().map(Condition::words).collect::<Vec<_>>());
        assert_eq!(words("macos,xcode>=16,docker,macos"), "macOS, Xcode 16 or later and working Docker");
        assert_eq!(words("rust"), "Rust");
        let many = vec!["a1"; 1].into_iter().chain((0..MAX_NEEDS).map(|ix| ["b", "c", "d", "e"][ix % 4])).collect::<Vec<_>>();
        assert_eq!(parse_needs(many).unwrap().len(), 5, "repeats count once");
        let texts: Vec<String> = (0..=MAX_NEEDS).map(|ix| format!("access.n{ix}")).collect();
        assert!(parse_needs(texts.iter().map(String::as_str)).is_err());
    }
}
