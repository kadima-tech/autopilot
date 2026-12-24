use crate::devices::{fact, DeviceFact, DeviceFactView, FactSource, PRESENT};
use crate::view;

/// The system on a phone or tablet.
#[crate::contract]
pub enum PhonePlatform {
    Android,
    /// iPhone and iPad; the `form` fact tells them apart.
    Ios,
}

impl PhonePlatform {
    pub fn label(self) -> &'static str {
        match self {
            PhonePlatform::Android => "Android",
            PhonePlatform::Ios => "iOS",
        }
    }
}

/// Whether agents may use a phone. A person answers once per phone, and the answer stays with it on every computer.
#[crate::contract(derive(Default))]
pub enum PhonePermission {
    /// Nobody has answered yet; agents leave it alone.
    #[default]
    Ask,
    Yes,
    No,
}

#[crate::contract]
pub enum PhoneState {
    Ready,
    /// A person has to do something on the phone first; `attention` says what.
    Attention,
    /// It is not connected, or its computer is offline.
    Absent,
    /// An emulator or simulator that its computer is making.
    Making,
    /// An emulator or simulator that its computer is deleting.
    Removing,
}

/// An emulator or simulator a computer can make.
#[view(derive(Eq))]
pub struct DeviceTemplate {
    pub platform: PhonePlatform,
    /// What it will be called, such as `iPhone 17`.
    pub name: String,
    /// What it will have: `os.version`, `model`, `form`, `abi`, `link`.
    pub facts: Vec<DeviceFact>,
}

/// An emulator or simulator the server wants to exist on a computer.
#[view(derive(Eq))]
pub struct MadeDevice {
    /// The name its own tools know it by, which is also its `hardwareId`: `ap-1f2e3d4c5b`.
    pub name: String,
    pub template: DeviceTemplate,
}

/// How many emulators and simulators Autopilot keeps on one computer.
pub const MAX_MADE: usize = 3;

/// One phone a worker sees on its computer.
#[view(derive(Eq))]
pub struct PhoneReport {
    /// The phone's own serial number or UDID, the same on every computer and connection.
    pub hardware_id: String,
    pub platform: PhonePlatform,
    pub physical: bool,
    /// Null while the phone does not tell yet, because it has not accepted this computer.
    pub name: Option<String>,
    /// What a person has to do on the phone before it can be used, as a sentence; null when it is ready.
    pub attention: Option<String>,
    /// What it has: `os.version`, `model`, `form`, `abi`, `link`.
    pub facts: Vec<DeviceFact>,
    /// The access a run has, or had, to this phone through this worker; null when there is none.
    #[contract(default)]
    pub access: Option<PhoneAccess>,
    /// The serial number or UDID that `adb` and `simctl` know a running emulator or simulator by.
    #[contract(default)]
    pub address: Option<String>,
}

/// How far a worker is with the access of one hold on a phone.
#[crate::contract]
pub enum AccessState {
    /// The run can use the phone.
    Open,
    /// Nothing of the run reaches the phone any more; what it installed is still there.
    Closed,
    /// It is closed, and what the run installed is gone.
    Cleaned,
}

/// What a worker knows about one hold on a phone.
#[view(derive(Eq))]
pub struct PhoneAccess {
    pub hold_id: String,
    pub state: AccessState,
    /// The apps the run installed, by package name or bundle id.
    pub installed: Vec<String>,
    /// Apps that were there already and that the run replaced; they are left alone.
    pub updated: Vec<String>,
    /// How long ago the run last used the phone.
    pub idle_seconds: i64,
    /// The run asked the phone to restart, so it is expected to go away for a while.
    pub rebooting: bool,
    /// Failed attempts at removing what the run installed.
    pub failures: i64,
    /// Why the last attempt failed.
    pub problem: Option<String>,
}

/// What the server wants for the holds on the phones of one computer. The worker closes any access that is not listed.
#[view(derive(Eq))]
pub struct PhonesHolds {
    pub holds: Vec<PhoneOrder>,
    /// The emulators and simulators to keep on this computer. The worker makes one that is missing and deletes one that it
    /// made and that is not listed. Null from a server that makes none.
    #[contract(default)]
    pub made: Option<Vec<MadeDevice>>,
    /// The Android phones that runs on this computer hold on other computers.
    #[contract(default)]
    pub far: Vec<crate::reach::FarPhone>,
}

#[view(derive(Eq))]
pub struct PhoneOrder {
    pub hold_id: String,
    pub platform: PhonePlatform,
    pub hardware_id: String,
    /// The lease whose run holds the phone.
    pub lease_id: String,
    /// True while the run may use the phone; false when its access must be closed and its apps removed.
    pub open: bool,
    /// What the server knows the run installed, also through another computer.
    pub installed: Vec<String>,
}

/// One `ap device` command for a phone a run holds, carried out by the worker the phone is connected to.
#[view(derive(Eq))]
pub struct PhoneExec {
    pub request_id: String,
    pub hold_id: String,
    pub op: PhoneOp,
    /// The app `install` puts on the phone: a file on this computer, or where to download it.
    pub source: Option<PhoneFile>,
    /// Where `screenshot` and `record` leave their file.
    pub target: Option<PhoneFile>,
    /// The package or bundle id for `launch` and `logs`.
    pub app: Option<String>,
    /// How long `record` runs.
    pub seconds: Option<i64>,
    /// `logs`: only what was written after this moment, as an earlier answer gave it.
    pub since: Option<String>,
    /// `tap`: where, in pixels of a screenshot.
    #[contract(default)]
    pub x: Option<i64>,
    #[contract(default)]
    pub y: Option<i64>,
    /// `type`: the text for the field that has the focus.
    #[contract(default)]
    pub text: Option<String>,
}

/// The exit code of a `phone.exec` whose app is not on the worker's computer under the path the run gave, as in a sandbox.
pub const PHONE_FILE_MISSING: i64 = 66;

/// A file of an `ap device` command: an app on the worker's computer, or a path on the control plane with the token for it.
#[view(derive(Eq))]
pub struct PhoneFile {
    pub path: Option<String>,
    pub url: Option<String>,
    pub token: Option<String>,
    /// Its name, which tells what kind of app it is.
    pub name: String,
}

#[crate::contract]
pub enum PhoneOp {
    Install,
    Launch,
    Screenshot,
    Record,
    Logs,
    Tap,
    Type,
    /// Lists what is on the screen, with the place to tap each element.
    Ui,
    /// Makes an emulator or simulator as new; a real phone is never erased.
    Erase,
}

/// Every phone connected to a worker's computer; one that is not listed is not connected.
#[view(derive(Eq))]
pub struct PhonesReport {
    pub phones: Vec<PhoneReport>,
    /// The emulators and simulators this computer can make, the best of each kind first.
    #[contract(default)]
    pub makes: Vec<DeviceTemplate>,
}

/// A phone or tablet connected to a device. No harness runs on it; an agent drives it from the device it is connected to.
#[view(derive(Eq))]
pub struct AttachedDeviceView {
    pub id: String,
    pub name: String,
    pub platform: PhonePlatform,
    /// False for an emulator or simulator.
    pub physical: bool,
    pub allowed: PhonePermission,
    pub state: PhoneState,
    /// What a person has to do on the phone; null unless `state` is `attention`.
    pub attention: Option<String>,
    pub seen_at: String,
    pub facts: Vec<DeviceFactView>,
    /// The run that has it now; null when it is free.
    #[contract(default)]
    pub holder: Option<PhoneHolder>,
}

/// Who has a phone now.
#[view(derive(Eq))]
pub struct PhoneHolder {
    pub run_id: String,
    pub workstream_id: String,
    /// The workstream's title.
    pub title: String,
}

impl AttachedDeviceView {
    /// `Pixel 9a (Android 17)`.
    pub fn title(&self) -> String {
        match self.fact("os.version") {
            Some(version) => format!("{} ({} {version})", self.name, self.platform.label()),
            None => format!("{} ({})", self.name, self.platform.label()),
        }
    }

    /// What it is, for a sentence: `phone`, `emulator` or `simulator`.
    pub fn kind(&self) -> &'static str {
        match (self.physical, self.platform) {
            (true, _) => "phone",
            (false, PhonePlatform::Android) => "emulator",
            (false, PhonePlatform::Ios) => "simulator",
        }
    }

    pub fn fact(&self, key: &str) -> Option<&str> {
        self.facts.iter().find(|fact| fact.key == key).map(|fact| fact.value.as_str())
    }

    /// Why no agent can use it now, about the phone: `it is not connected`; `None` when one can.
    pub fn problem(&self) -> Option<String> {
        match (self.state, self.allowed) {
            (_, PhonePermission::No) => Some("you do not let agents use it".into()),
            (PhoneState::Absent, _) => Some("it is not connected".into()),
            (PhoneState::Making, _) => Some("it is still being made".into()),
            (PhoneState::Removing, _) => Some("it is being deleted".into()),
            (_, PhonePermission::Ask) => Some("allow agents to use it first, in Settings under Computers".into()),
            (PhoneState::Attention, _) => Some(format!("it needs you. {}", self.attention.as_deref().unwrap_or_default()).trim_end().to_owned()),
            (PhoneState::Ready, PhonePermission::Yes) => None,
        }
    }
}

const MAX_HARDWARE_ID: usize = 128;
const MAX_NAME: usize = 80;
const MAX_PHONES: usize = 32;

/// The phones of a report that can be kept, with everything a need can ask about among their facts.
pub fn accepted(report: PhonesReport) -> Vec<PhoneReport> {
    let mut phones: Vec<PhoneReport> = Vec::new();
    for mut phone in report.phones {
        let known = phones.iter().any(|other| (other.platform, &other.hardware_id) == (phone.platform, &phone.hardware_id));
        let id = &phone.hardware_id;
        if known || id.trim().is_empty() || id.len() > MAX_HARDWARE_ID || id.contains(char::is_control) || phones.len() == MAX_PHONES {
            continue;
        }
        let name: Option<String> = phone.name.map(|name| name.chars().filter(|letter| !letter.is_control()).take(MAX_NAME).collect());
        phone.name = name.map(|name| name.trim().to_owned()).filter(|name| !name.is_empty());
        phone.facts = real_facts(&phone.facts);
        if phone.physical {
            phone.facts.push(DeviceFact { key: PHYSICAL.into(), value: PRESENT.into() });
        }
        phones.push(phone);
    }
    phones
}

const MAX_TEMPLATES: usize = 24;

/// The facts of a report that a need can ask about.
fn real_facts(facts: &[DeviceFact]) -> Vec<DeviceFact> {
    facts.iter().filter(|given| given.key != PHYSICAL).filter_map(|given| fact(&given.key, &given.value)).collect()
}

/// The templates of a report that can be kept.
pub fn accepted_templates(makes: Vec<DeviceTemplate>) -> Vec<DeviceTemplate> {
    let named = makes.into_iter().filter(|template| !template.name.trim().is_empty() && template.name.len() <= MAX_NAME);
    named.map(|template| DeviceTemplate { facts: real_facts(&template.facts), ..template }).take(MAX_TEMPLATES).collect()
}

impl DeviceTemplate {
    /// The device as it will be once it is made.
    pub fn made(&self) -> AttachedDeviceView {
        let view = |fact: &DeviceFact| DeviceFactView { key: fact.key.clone(), value: fact.value.clone(), source: FactSource::Template, checked_at: String::new() };
        AttachedDeviceView {
            id: String::new(),
            name: self.name.clone(),
            platform: self.platform,
            physical: false,
            allowed: PhonePermission::Yes,
            state: PhoneState::Ready,
            attention: None,
            seen_at: String::new(),
            facts: self.facts.iter().map(view).collect(),
            holder: None,
        }
    }
}

/// The fact that tells a real phone from an emulator or simulator.
pub const PHYSICAL: &str = "physical";

/// Test and preview data: a connected phone agents may use.
#[doc(hidden)]
pub fn example_phone(platform: PhonePlatform, name: &str, facts: &[(&str, &str)]) -> AttachedDeviceView {
    let fact = |(key, value): &(&str, &str)| DeviceFactView { key: (*key).into(), value: (*value).into(), source: FactSource::Probed, checked_at: String::new() };
    AttachedDeviceView {
        id: format!("phone_{}", name.to_lowercase().replace(' ', "_")),
        name: name.into(),
        platform,
        physical: true,
        allowed: PhonePermission::Yes,
        state: PhoneState::Ready,
        attention: None,
        seen_at: String::new(),
        facts: facts.iter().chain(&[(PHYSICAL, PRESENT)]).map(fact).collect(),
        holder: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phone(hardware_id: &str) -> PhoneReport {
        PhoneReport { hardware_id: hardware_id.into(), platform: PhonePlatform::Android, physical: true, name: Some(" Pixel 9a\n".into()), attention: None, facts: Vec::new(), access: None, address: None }
    }

    #[test]
    fn a_report_keeps_each_phone_once_and_only_real_facts() {
        let given = |key: &str, value: &str| DeviceFact { key: key.into(), value: value.into() };
        let first = PhoneReport { facts: vec![given("model", "Pixel 9a"), given("Not A Key", "x"), given("abi", " "), given("physical", "maybe")], ..phone("A1") };
        let unnamed = PhoneReport { name: Some("\n".into()), physical: false, ..phone("B2") };
        let kept = accepted(PhonesReport { phones: vec![first, phone("A1"), phone(" "), phone(&"x".repeat(129)), unnamed], makes: Vec::new() });
        assert_eq!(kept.iter().map(|phone| (phone.hardware_id.as_str(), phone.name.as_deref())).collect::<Vec<_>>(), [("A1", Some("Pixel 9a")), ("B2", None)]);
        assert_eq!(kept[0].facts, [given("model", "Pixel 9a"), given("physical", "true")]);
        assert_eq!(kept[1].facts, []);
    }

    #[test]
    fn a_phone_is_usable_once_it_is_allowed_connected_and_ready() {
        let ready = example_phone(PhonePlatform::Android, "Pixel 9a", &[("os.version", "17")]);
        assert_eq!((ready.problem(), ready.title()), (None, "Pixel 9a (Android 17)".into()));
        let locked = AttachedDeviceView { state: PhoneState::Attention, attention: Some("Unlock the phone.".into()), ..ready.clone() };
        assert_eq!(locked.problem().unwrap(), "it needs you. Unlock the phone.");
        let asked = AttachedDeviceView { allowed: PhonePermission::Ask, ..locked.clone() };
        assert!(asked.problem().unwrap().contains("allow agents"));
        let refused = AttachedDeviceView { allowed: PhonePermission::No, state: PhoneState::Absent, ..ready.clone() };
        assert!(refused.problem().unwrap().contains("do not let"));
        assert_eq!(AttachedDeviceView { state: PhoneState::Absent, ..ready }.problem().unwrap(), "it is not connected");
    }
}
