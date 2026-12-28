use std::cmp::Ordering;
use std::fmt;
use std::sync::LazyLock;

use regex::Regex;

use crate::devices::{device_probes, fact_os, DeviceFactView, DeviceView, PRESENT};
use crate::phones::{AttachedDeviceView, DeviceTemplate, MAX_MADE, PhonePermission, PhonePlatform, PhoneState, PHYSICAL};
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
    /// What ranking saw of it when the job was placed; null while the job waits, for a device that is offline, and in
    /// placements from before this was recorded, whose empty `preferred` does not show that ranking agreed.
    pub standing: Option<DeviceStanding>,
}

/// What ranking looks at on one connected device for one job, as it was just before the job got its slot.
#[view(derive(Eq, Copy))]
pub struct DeviceStanding {
    /// Slots with work in them.
    pub in_use: i64,
    /// Slots without work.
    pub free: i64,
    /// Free slots ranking would rather keep: one for each other waiting job whose checkout is there or that no other device
    /// with a free slot can take, and the last one of a device that is at work and has something no other device has. Null
    /// when the device was not compared with another.
    pub kept: Option<i64>,
    /// It last worked on the same workstream or chat.
    pub has_checkout: bool,
    /// Autopilot made it.
    pub made: bool,
    /// How many of the guessed needs it meets.
    pub guesses: i64,
    /// How many things it has that no other connected device has.
    pub special: i64,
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

/// A parsed need: a fact's key, and how its value must compare. The key `android` or `ios` asks for a phone, of which
/// `wanted` is the system's version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition {
    pub key: String,
    pub wanted: Option<(Comparison, String)>,
    /// What else that same phone must have.
    pub phone: Vec<Condition>,
}

/// What is offered to a job: a device, and the phones it can drive from there.
#[derive(Clone, Copy)]
pub struct Offer<'a> {
    pub device_id: &'a str,
    pub name: &'a str,
    pub facts: &'a [DeviceFactView],
    pub phones: &'a [AttachedDeviceView],
    /// The emulators and simulators that can be made there.
    pub makes: &'a [DeviceTemplate],
}

impl Offer<'_> {
    /// The phones that can be used now, and what can be made as often as a computer may have them.
    fn usable(&self) -> Vec<AttachedDeviceView> {
        let made = self.makes.iter().flat_map(|template| std::iter::repeat_n(template.made(), MAX_MADE));
        self.phones.iter().filter(|phone| phone.problem().is_none()).cloned().chain(made).collect()
    }
}

impl<'a> From<&'a DeviceView> for Offer<'a> {
    fn from(device: &'a DeviceView) -> Self {
        Offer { device_id: &device.id, name: &device.name, facts: &device.facts, phones: &device.attached, makes: &device.makes }
    }
}

const ANY_ANDROID: &str = "android-device";
const PHONE_KEYS: [&str; 5] = [PHYSICAL, "form", "model", "abi", "link"];

const DEVICE_KEY: &str = "device";
const SECRET_KEY: &str = "secret";
const MAX_NEED: usize = 200;
/// The most needs one job may state.
pub const MAX_NEEDS: usize = 20;

static NEED_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9]+(?:[._-][a-z0-9]+)*$").expect("static pattern"));

/// A short name, the fact it stands for, and the value it implies.
const SHORT_NAMES: [(&str, &str, Option<&str>); 5] =
    [("macos", "os", Some("macos")), ("windows", "os", Some("windows")), ("linux", "os", Some("linux")), ("docker", "docker.ready", None), ("gpu", "gpu.cuda", None)];

fn full_key(short: &str) -> (String, Option<&'static str>) {
    if short == ANY_ANDROID {
        return (PhonePlatform::Android.as_str().into(), None);
    }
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
            Some((comparison, value)) => write!(f, "{}{}{value}", self.key, comparison.sign())?,
            None => f.write_str(&self.key)?,
        }
        self.phone.iter().try_for_each(|more| write!(f, "+{more}"))
    }
}

impl Condition {
    pub fn has(key: impl Into<String>) -> Condition {
        Condition { key: key.into(), wanted: None, phone: Vec::new() }
    }

    /// The job is tied to this device.
    pub fn device(id: &str) -> Condition {
        Condition { key: DEVICE_KEY.into(), wanted: Some((Comparison::Is, id.into())), phone: Vec::new() }
    }

    /// The stored project secret it asks for. No device has one; the control plane knows which can open it.
    pub fn secret(&self) -> Option<&str> {
        let (_, name) = self.wanted.as_ref().filter(|_| self.key == SECRET_KEY)?;
        Some(name)
    }

    /// The device it names, by id or name.
    pub fn named_device(&self) -> Option<&str> {
        let (_, name) = self.wanted.as_ref().filter(|_| self.key == DEVICE_KEY)?;
        Some(name)
    }

    /// Whether it names this device.
    pub fn names(&self, device_id: &str, device_name: &str) -> bool {
        let slug = |text: &str| text.trim().to_lowercase().replace(char::is_whitespace, "-");
        self.named_device().is_some_and(|wanted| wanted == device_id || slug(wanted) == slug(device_name))
    }

    /// `macos`, `xcode>=16`, `docker`, `access:gcloud/my-project`, `secret:ANDROID_KEYSTORE`, `device:mac-studio`, or any fact by its own name; or
    /// one phone with all it must have, such as `ios>=18+physical`.
    pub fn parse(text: &str) -> Result<Condition, String> {
        let mut parts = text.split('+');
        let first = Condition::parse_one(parts.next().unwrap_or_default())?;
        if first.platform().is_none() {
            let need = if text.contains('+') { Condition::parse_one(text)? } else { first };
            return if need.describes_a_phone() { Err(format!("\"{}\" says something about a phone. Name the phone first, such as android,{}.", text.trim(), text.trim())) } else { Ok(need) };
        }
        parts.try_fold(first, |phone, part| {
            let more = Condition::parse_one(part)?;
            if more.describes_a_phone() { Ok(phone.with(more)) } else { Err(format!("\"{}\" is not something a phone has. Use {}.", part.trim(), listed(&PHONE_KEYS.map(str::to_owned)))) }
        })
    }

    fn parse_one(text: &str) -> Result<Condition, String> {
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
                Some((key @ (DEVICE_KEY | SECRET_KEY), name)) => return Condition::of(key, Some((Comparison::Is, name.to_owned())), refused),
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
        if !NEED_KEY.is_match(&key) || !wanted.as_ref().is_none_or(compares) || (matches!(key.as_str(), DEVICE_KEY | SECRET_KEY) && !matches!(wanted, Some((Comparison::Is, _)))) {
            return Err(refused());
        }
        Ok(Condition { key, wanted, phone: Vec::new() })
    }

    /// The phone it asks for; `None` when it is about the computer.
    pub fn platform(&self) -> Option<PhonePlatform> {
        PhonePlatform::from_wire(&self.key)
    }

    fn describes_a_phone(&self) -> bool {
        PHONE_KEYS.contains(&self.key.as_str())
    }

    fn with(mut self, more: Condition) -> Condition {
        if !self.phone.contains(&more) {
            self.phone.push(more);
        }
        self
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
        Condition { key, ..self.clone() }.to_string()
    }

    /// Why this device does not meet it; `None` when it does.
    pub fn shortfall(&self, offer: Offer<'_>) -> Option<String> {
        if self.platform().is_some() {
            return self.no_phone(offer);
        }
        let (device_id, device_name, facts) = (offer.device_id, offer.name, offer.facts);
        if self.secret().is_some() {
            return None;
        }
        if self.named_device().is_some() {
            return (!self.names(device_id, device_name)).then(|| "it is another computer".to_owned());
        }
        let Some(fact) = facts.iter().find(|fact| fact.key == self.key) else { return Some(format!("it has no {}", self.subject())) };
        if self.holds(&fact.value) {
            return None;
        }
        Some(match (self.key.as_str(), fact.value.as_str()) {
            ("os", value) => format!("it runs {}", system(value)),
            (_, PRESENT) => format!("its {} has no known version", self.subject()),
            (_, value) => format!("it has {} {value}", self.subject()),
        })
    }

    fn holds(&self, value: &str) -> bool {
        self.wanted.as_ref().is_none_or(|(comparison, wanted)| comparison.holds(value, wanted))
    }

    /// Whether this is the phone it asks for, usable now or not.
    pub fn describes(&self, phone: &AttachedDeviceView) -> bool {
        let has = |need: &Condition, key: &str| phone.fact(key).is_some_and(|value| need.holds(value));
        self.platform() == Some(phone.platform) && (self.wanted.is_none() || has(self, "os.version")) && self.phone.iter().all(|more| has(more, &more.key))
    }

    /// Why none of these phones will do; `None` when one is ready.
    fn no_phone(&self, offer: Offer<'_>) -> Option<String> {
        if offer.makes.iter().any(|template| self.describes(&template.made())) {
            return None;
        }
        let phones = offer.phones;
        let mut near: Vec<(&AttachedDeviceView, String)> = Vec::new();
        for phone in phones.iter().filter(|phone| self.describes(phone)) {
            near.push((phone, phone.problem()?));
        }
        let rank = |phone: &AttachedDeviceView| (phone.state == PhoneState::Absent, phone.allowed == PhonePermission::No);
        if let Some((phone, problem)) = near.into_iter().min_by_key(|(phone, _)| rank(phone)) {
            return Some(format!("its {} will not do: {problem}", phone.name));
        }
        let others: Vec<String> =
            phones.iter().filter(|phone| self.platform() == Some(phone.platform) && phone.state != PhoneState::Absent).map(AttachedDeviceView::title).collect();
        let what = self.phone_words();
        Some(if others.is_empty() { format!("{what} is not connected to it") } else { format!("{what} is not connected to it, only {}", listed(&others)) })
    }

    /// `a physical Android tablet with Android 14 or later`.
    fn phone_words(&self) -> String {
        let is = |key: &str| self.phone.iter().find(|more| more.key == key).and_then(|more| more.wanted.as_ref()).map(|(_, value)| value.as_str());
        let form = is("form");
        let (label, kind) = match (self.platform(), form) {
            (Some(PhonePlatform::Ios), Some("phone")) => ("iOS", "iPhone".to_owned()),
            (Some(PhonePlatform::Ios), Some("tablet")) => ("iOS", "iPad".to_owned()),
            (Some(PhonePlatform::Ios), _) => ("iOS", "iPhone or iPad".to_owned()),
            (_, form) => ("Android", format!("Android {}", form.unwrap_or("device"))),
        };
        let physical = self.phone.iter().any(|more| more.key == PHYSICAL);
        let article = if physical { "a physical" } else { "an" };
        let version = self.wanted.as_ref().map(|wanted| Condition { wanted: Some(wanted.clone()), ..Condition::has(label) }.words());
        let rest = self.phone.iter().filter(|more| more.key != PHYSICAL && more.key != "form").map(Condition::words);
        let with: Vec<String> = version.into_iter().chain(rest).collect();
        if with.is_empty() { format!("{article} {kind}") } else { format!("{article} {kind} with {}", listed(&with)) }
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
        if self.platform().is_some() {
            return self.phone_words();
        }
        match &self.wanted {
            None => self.subject(),
            Some((_, value)) if self.key == "os" => system(value).to_owned(),
            Some((_, value)) if self.key == DEVICE_KEY => value.clone(),
            Some((_, value)) if self.key == SECRET_KEY => format!("the stored secret {value}"),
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

/// The needs in a list such as `macos,xcode>=16`; repeats are dropped. What describes a phone belongs to the phone named
/// right before it, so `ios>=18,physical` is one need.
pub fn parse_needs<'a>(texts: impl IntoIterator<Item = &'a str>) -> Result<Vec<Condition>, String> {
    let mut needs: Vec<Condition> = Vec::new();
    for text in texts.into_iter().flat_map(|text| text.split(',')).filter(|text| !text.trim().is_empty()) {
        if let Some(phone) = needs.last_mut().filter(|need| need.platform().is_some()) {
            if let Some(more) = Condition::parse_one(text).ok().filter(Condition::describes_a_phone) {
                *phone = phone.clone().with(more);
                continue;
            }
        }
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
    shortfalls(needs, device.into())
}

/// Why the device does not meet these needs together, in words. Each phone need takes a phone of its own.
pub fn shortfalls<'a>(needs: impl IntoIterator<Item = &'a Condition>, offer: Offer<'_>) -> Vec<String> {
    let needs: Vec<&Condition> = needs.into_iter().collect();
    let lacks: Vec<String> = needs.iter().filter_map(|need| need.shortfall(offer)).collect();
    let wanted: Vec<&Condition> = needs.into_iter().filter(|need| need.platform().is_some()).collect();
    let usable = offer.usable();
    if lacks.is_empty() && choose_phones(&wanted, &usable.iter().collect::<Vec<_>>()).is_none() {
        return vec![format!("it has fewer than {} such phones", wanted.len())];
    }
    lacks
}

/// A different phone for each need, by position; `None` when there are not enough.
pub fn choose_phones(needs: &[&Condition], phones: &[&AttachedDeviceView]) -> Option<Vec<usize>> {
    fn assign(needs: &[&Condition], phones: &[&AttachedDeviceView], taken: &mut Vec<usize>) -> bool {
        let Some(need) = needs.get(taken.len()) else { return true };
        (0..phones.len()).any(|ix| {
            if taken.contains(&ix) || !need.describes(phones[ix]) {
                return false;
            }
            taken.push(ix);
            assign(needs, phones, taken) || {
                taken.pop();
                false
            }
        })
    }
    let mut taken = Vec::new();
    assign(needs, phones, &mut taken).then_some(taken)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::FactSource;
    use crate::phones::example_phone;

    fn facts(pairs: &[(&str, &str)]) -> Vec<DeviceFactView> {
        let fact = |(key, value): &(&str, &str)| DeviceFactView { key: (*key).into(), value: (*value).into(), source: FactSource::Probed, checked_at: String::new() };
        pairs.iter().map(fact).collect()
    }

    fn why(need: &str, pairs: &[(&str, &str)]) -> Option<String> {
        Condition::parse(need).unwrap().shortfall(Offer { device_id: "rt_studio", name: "Mac Studio", facts: &facts(pairs), phones: &[], makes: &[] })
    }

    #[test]
    fn a_secret_is_named_and_left_to_the_control_plane() {
        let need = Condition::parse("secret:ANDROID_KEYSTORE").unwrap();
        assert_eq!((need.secret(), need.words().as_str()), (Some("ANDROID_KEYSTORE"), "the stored secret ANDROID_KEYSTORE"));
        assert_eq!(Condition::parse(&need.to_string()), Ok(need.clone()));
        assert!(need.shortfall(Offer { device_id: "rt", name: "Mac", facts: &[], phones: &[], makes: &[] }).is_none());
        assert!(Condition::parse("secret").is_err() && Condition::parse("secret>=2").is_err());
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

    fn stored(needs: &str) -> Vec<String> {
        parse_needs([needs]).unwrap().iter().map(Condition::to_string).collect()
    }

    #[test]
    fn what_describes_a_phone_belongs_to_the_phone_before_it() {
        assert_eq!(stored("macos,ios>=18,physical,xcode"), ["os=macos", "ios>=18+physical", "toolchain.xcode"]);
        assert_eq!(stored("android,form=tablet,model=Pixel Tablet"), ["android+form=tablet+model=Pixel Tablet"]);
        assert_eq!(stored("android-device"), ["android"]);
        assert_eq!(stored("android,ios"), ["android", "ios"], "two phones are two needs");
        for need in ["ios>=18+physical", "android+form=tablet+abi=arm64-v8a"] {
            assert_eq!(stored(need), [need], "the stored form reads back the same");
        }
        assert!(Condition::parse("physical").unwrap_err().contains("Name the phone first"));
        assert!(parse_needs(["macos,form=tablet"]).is_err());
        assert!(Condition::parse("android+xcode").unwrap_err().contains("not something a phone has"));
        assert_eq!(Condition::parse("access.team=a+b").unwrap().to_string(), "access.team=a+b");
    }

    #[test]
    fn a_phone_need_reads_as_words() {
        let words = |needs: &str| parse_needs([needs]).unwrap()[0].words();
        assert_eq!(words("android-device"), "an Android device");
        assert_eq!(words("android>=14,form=tablet,physical"), "a physical Android tablet with Android 14 or later");
        assert_eq!(words("ios>=18"), "an iPhone or iPad with iOS 18 or later");
        assert_eq!(words("ios,form=phone,model=iPhone 17"), "an iPhone with model iPhone 17");
    }

    #[test]
    fn a_computer_meets_a_phone_need_with_a_phone_that_is_ready() {
        let pixel = example_phone(PhonePlatform::Android, "Pixel 9a", &[("os.version", "17"), ("form", "phone")]);
        let why = |needs: &str, phones: &[AttachedDeviceView]| {
            shortfalls(&parse_needs([needs]).unwrap(), Offer { device_id: "rt_studio", name: "Mac Studio", facts: &facts(&[("os", "macos")]), phones, makes: &[] })
        };
        let none: [String; 0] = [];
        assert_eq!(why("macos,android>=14,physical", std::slice::from_ref(&pixel)), none);
        assert_eq!(why("android", &[]), ["an Android device is not connected to it"]);
        assert_eq!(why("android>=18", std::slice::from_ref(&pixel)), ["an Android device with Android 18 or later is not connected to it, only Pixel 9a (Android 17)"]);
        assert_eq!(why("ios", std::slice::from_ref(&pixel)), ["an iPhone or iPad is not connected to it"]);
        let away = AttachedDeviceView { state: PhoneState::Absent, ..pixel.clone() };
        assert_eq!(why("android", std::slice::from_ref(&away)), ["its Pixel 9a will not do: it is not connected"]);
        assert_eq!(why("android", &[away, pixel.clone()]), none);
        assert_eq!(why("android,android>=14", std::slice::from_ref(&pixel)), ["it has fewer than 2 such phones"]);
        let tablet = example_phone(PhonePlatform::Android, "Tablet", &[("os.version", "15"), ("form", "tablet")]);
        assert_eq!(why("android,android,form=phone", &[pixel, tablet]), none, "the phone is left for the need only it meets");
    }

    #[test]
    fn a_computer_that_can_make_a_simulator_meets_a_need_for_any_iphone_but_not_for_a_real_one() {
        let simulator = DeviceTemplate { platform: PhonePlatform::Ios, name: "iPhone 17".into(), facts: vec![crate::devices::DeviceFact { key: "os.version".into(), value: "27.0".into() }] };
        let why = |needs: &str| shortfalls(&parse_needs([needs]).unwrap(), Offer { device_id: "rt_studio", name: "Mac Studio", facts: &[], phones: &[], makes: std::slice::from_ref(&simulator) });
        let none: [String; 0] = [];
        assert_eq!(why("ios>=18"), none);
        assert_eq!(why("ios,ios>=17,ios>=18"), none, "one kind can be made more than once");
        assert_eq!(why("ios,ios>=16,ios>=17,ios>=18"), ["it has fewer than 4 such phones"]);
        assert_eq!(why("ios,physical"), ["a physical iPhone or iPad is not connected to it"]);
        assert_eq!(why("ios<27"), ["an iPhone or iPad with iOS earlier than 27 is not connected to it"]);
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
