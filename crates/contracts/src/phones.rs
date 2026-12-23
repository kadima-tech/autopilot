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
}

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
}

/// Every phone connected to a worker's computer; one that is not listed is not connected.
#[view(derive(Eq))]
pub struct PhonesReport {
    pub phones: Vec<PhoneReport>,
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
}

impl AttachedDeviceView {
    /// `Pixel 9a (Android 17)`.
    pub fn title(&self) -> String {
        match self.fact("os.version") {
            Some(version) => format!("{} ({} {version})", self.name, self.platform.label()),
            None => format!("{} ({})", self.name, self.platform.label()),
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
        phone.facts = phone.facts.iter().filter(|given| given.key != PHYSICAL).filter_map(|given| fact(&given.key, &given.value)).collect();
        if phone.physical {
            phone.facts.push(DeviceFact { key: PHYSICAL.into(), value: PRESENT.into() });
        }
        phones.push(phone);
    }
    phones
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phone(hardware_id: &str) -> PhoneReport {
        PhoneReport { hardware_id: hardware_id.into(), platform: PhonePlatform::Android, physical: true, name: Some(" Pixel 9a\n".into()), attention: None, facts: Vec::new() }
    }

    #[test]
    fn a_report_keeps_each_phone_once_and_only_real_facts() {
        let given = |key: &str, value: &str| DeviceFact { key: key.into(), value: value.into() };
        let first = PhoneReport { facts: vec![given("model", "Pixel 9a"), given("Not A Key", "x"), given("abi", " "), given("physical", "maybe")], ..phone("A1") };
        let unnamed = PhoneReport { name: Some("\n".into()), physical: false, ..phone("B2") };
        let kept = accepted(PhonesReport { phones: vec![first, phone("A1"), phone(" "), phone(&"x".repeat(129)), unnamed] });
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
