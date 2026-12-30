//! Devices a host makes when work needs one that no computer is: containers and virtual machines. The host keeps what the
//! server lists and destroys the rest; the worker inside is a device like any other.

use crate::devices::{fact, DeviceFact, DeviceFactView, DeviceKind, FactSource, PRESENT};
use crate::phones::{DeviceTemplate, PhonePlatform, MAX_MADE};
use crate::view;
use crate::virtual_desktop::MACOS_GUEST_LIMIT;

/// The image of the built-in template: the host builds it with its own worker inside.
pub const BUILT_IN_IMAGE: &str = "autopilot-device";
/// The fact of a device that shares nothing with the user's own computer.
pub const ISOLATED: &str = "isolated";

/// What a host makes a device with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Driver {
    Docker,
    AppleContainer,
    Tart,
    Firecracker,
}

impl Driver {
    pub const ALL: [Driver; 4] = [Driver::Docker, Driver::AppleContainer, Driver::Tart, Driver::Firecracker];

    pub fn as_str(self) -> &'static str {
        match self {
            Driver::Docker => "docker",
            Driver::AppleContainer => "apple-container",
            Driver::Tart => "tart",
            Driver::Firecracker => "firecracker",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|driver| driver.as_str() == name)
    }

    pub fn label(self) -> &'static str {
        match self {
            Driver::Docker => "Docker",
            Driver::AppleContainer => "Apple's container",
            Driver::Tart => "Tart",
            Driver::Firecracker => "Firecracker",
        }
    }

    pub fn os(self) -> &'static str {
        if self == Driver::Tart { "macos" } else { "linux" }
    }

    pub fn kind(self) -> DeviceKind {
        match self {
            Driver::Docker => DeviceKind::Container,
            Driver::AppleContainer | Driver::Firecracker => DeviceKind::Microvm,
            Driver::Tart => DeviceKind::Vm,
        }
    }

    pub fn noun(self) -> &'static str {
        if self == Driver::Docker { "container" } else { "virtual machine" }
    }

    /// How many devices made with it one host may have, of the [`MAX_MADE`] it may have in all.
    pub fn limit(self) -> usize {
        if self == Driver::Tart { MACOS_GUEST_LIMIT } else { MAX_MADE }
    }

    /// Whether an image is tens of gigabytes, too much to download in place of one that failed.
    pub fn has_large_images(self) -> bool {
        self == Driver::Tart
    }
}

/// Where a device that Autopilot made is in its life.
#[crate::contract]
pub enum MadeState {
    /// It is written down and its host was told, but its worker has not connected yet.
    Creating,
    Ready,
    /// Nothing uses it any more; its work is saved before it goes.
    Draining,
    Gone,
}

/// What a host can make a device from.
#[view]
pub struct MadeTemplateView {
    pub id: String,
    /// Null for a template every project can use.
    pub project_id: Option<String>,
    pub name: String,
    /// `docker`, `apple-container`, `tart` or `firecracker`.
    pub driver: String,
    /// For Linux `autopilot-device`, or an image that starts from it; for macOS a Tart image with its guest agent.
    pub image: String,
    pub cpus: i64,
    pub memory_mb: i64,
    /// What a device made from it has.
    pub facts: Vec<DeviceFact>,
    /// Why nothing is made from it any more; null while it works.
    pub problem: Option<String>,
}

/// A template as a person writes it down.
#[crate::contract]
pub struct MadeTemplateSave {
    #[contract(optional)]
    pub project_id: Option<String>,
    pub name: String,
    /// `docker` (when left out), `apple-container` or `firecracker` for a Linux virtual machine, or `tart` for a macOS one.
    #[contract(optional)]
    pub driver: Option<String>,
    pub image: String,
    #[contract(optional)]
    pub cpus: Option<i64>,
    #[contract(optional)]
    pub memory_mb: Option<i64>,
    /// What a device made from it has, as `key` or `key=value`.
    #[contract(optional)]
    pub facts: Option<Vec<String>>,
}

/// That Autopilot made a device, and from what.
#[view(derive(Eq))]
pub struct MadeDeviceView {
    /// The id of the device whose worker made it.
    pub made_by: String,
    /// The template's name.
    pub template: String,
    pub state: MadeState,
    /// False while it is suspended because nothing runs on it.
    pub awake: bool,
    /// The title of the workstream it was made for.
    pub workstream: Option<String>,
    /// What is happening to it, or what went wrong.
    pub detail: Option<String>,
}

/// Work a device was made for.
#[view(derive(Eq))]
pub struct ServedWork {
    pub workstream_id: String,
    pub project_id: String,
}

/// One device the server wants on a host.
#[view(derive(Eq))]
pub struct WantedDevice {
    pub device_id: String,
    pub name: String,
    pub driver: String,
    pub image: String,
    pub cpus: i64,
    pub memory_mb: i64,
    /// False when it must be suspended.
    pub awake: bool,
    /// Lets the worker inside enrol once; null when it has.
    pub ticket: Option<String>,
    /// The work whose project services the host runs for it.
    #[contract(optional)]
    pub serves: Option<Vec<ServedWork>>,
}

/// Every device the server wants on a host. The host makes one that is missing and destroys one it made that is not listed.
#[view(derive(Eq))]
pub struct DevicesMade {
    pub devices: Vec<WantedDevice>,
}

/// How a host finds a device it made.
#[crate::contract]
pub enum FoundState {
    Making,
    Running,
    Asleep,
    /// It could not be made, or does not start any more.
    Failed,
}

#[view(derive(Eq))]
pub struct FoundDevice {
    pub device_id: String,
    pub state: FoundState,
    /// What the host is doing for it, or why it failed.
    pub detail: Option<String>,
}

/// Every device a host made that is still there, and those it is making.
#[view(derive(Eq, Default))]
pub struct DevicesReport {
    pub devices: Vec<FoundDevice>,
    /// The drivers that do not answer now, so that nothing is known about the devices made with them.
    #[contract(default)]
    pub silent: Vec<String>,
}

/// Asks a made device to send the work that was never pushed before it is destroyed. It answers with
/// `workspace.exec.result` when the control plane has the package, or when there is nothing to save.
#[view]
pub struct DeviceRescue {
    pub request_id: String,
    pub workstream_id: String,
    /// Names the package, as a switch does.
    pub switch_id: String,
    pub package_url: String,
    /// The bearer token for this one package.
    pub token: String,
    pub recipients: Vec<crate::handoff::HandoffRecipient>,
}

/// The `detail` of a rescue that found nothing to save.
pub const NOTHING_TO_SAVE: &str = "nothing to save";

const MAX_NAME: usize = 60;
const MAX_IMAGE: usize = 300;
const CPUS: std::ops::RangeInclusive<i64> = 1..=64;
const MEMORY_MB: std::ops::RangeInclusive<i64> = 512..=262_144;

/// A template that can be kept, or what is wrong with it.
pub fn checked_template(save: &MadeTemplateSave) -> Result<MadeTemplateView, String> {
    let name = save.name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME || name.contains(char::is_control) {
        return Err(format!("Give the template a name of up to {MAX_NAME} characters."));
    }
    let image = save.image.trim();
    let letters = |letter: char| letter.is_ascii_alphanumeric() || "._-/:@".contains(letter);
    if !image.starts_with(|letter: char| letter.is_ascii_alphanumeric()) || image.len() > MAX_IMAGE || !image.chars().all(letters) {
        return Err("Name an image as Docker does, such as registry.example.com/team/android:3.".into());
    }
    let driver = save.driver.as_deref().map_or(Some(Driver::Docker), Driver::parse);
    let driver = driver.ok_or_else(|| format!("Make it with one of {}.", Driver::ALL.map(Driver::as_str).join(", ")))?;
    if driver == Driver::Tart && image == BUILT_IN_IMAGE {
        return Err(format!("{BUILT_IN_IMAGE} is a Linux image. Name a macOS image, such as ghcr.io/cirruslabs/macos-tahoe-base:latest."));
    }
    let (cpus, memory_mb) = if driver == Driver::Tart { (4, 8192) } else { (2, 4096) };
    let (cpus, memory_mb) = (save.cpus.unwrap_or(cpus), save.memory_mb.unwrap_or(memory_mb));
    if !CPUS.contains(&cpus) || !MEMORY_MB.contains(&memory_mb) {
        return Err("A device can have 1 to 64 processors and 512 MB to 256 GB of memory.".into());
    }
    let mut facts: Vec<DeviceFact> = Vec::new();
    for given in save.facts.iter().flatten() {
        let (key, value) = given.split_once('=').map_or((given.as_str(), None), |(key, value)| (key, Some(value)));
        let fact = crate::devices::declared_fact(key, value)?;
        if facts.iter().all(|known| known.key != fact.key) {
            facts.push(fact);
        }
    }
    Ok(MadeTemplateView {
        id: String::new(),
        project_id: save.project_id.clone().filter(|id| !id.trim().is_empty()),
        name: name.to_owned(),
        driver: driver.as_str().to_owned(),
        image: image.to_owned(),
        cpus,
        memory_mb,
        facts,
        problem: None,
    })
}

impl MadeTemplateView {
    /// Null for a driver of a later version.
    pub fn driver(&self) -> Option<Driver> {
        Driver::parse(&self.driver)
    }

    /// `Linux container`, `macOS virtual machine`.
    pub fn words(&self) -> String {
        format!("{} {}", self.name, self.driver().map_or("device", Driver::noun))
    }

    /// The simulators a device made from it can make, before it said which. Their iOS version is not known until then.
    pub fn makes(&self) -> Vec<DeviceTemplate> {
        if self.driver() != Some(Driver::Tart) || !self.facts.iter().any(|fact| fact.key == "toolchain.xcode") {
            return Vec::new();
        }
        let simulator = |(name, form)| DeviceTemplate { platform: PhonePlatform::Ios, name: format!("{name} simulator"), facts: fact("form", form).into_iter().chain(fact("link", "local")).collect() };
        [("iPhone", "phone"), ("iPad", "tablet")].map(simulator).to_vec()
    }

    /// What a device made from it on a host with this processor has, before anything was measured.
    pub fn promised(&self, arch: &str) -> Vec<DeviceFactView> {
        let own = [("os", self.driver().map_or("linux", Driver::os)), ("arch", arch), (ISOLATED, PRESENT)].into_iter().filter_map(|(key, value)| fact(key, value));
        let own: Vec<DeviceFact> = own.filter(|own| self.facts.iter().all(|given| given.key != own.key)).collect();
        let view = |fact: DeviceFact| DeviceFactView { key: fact.key, value: fact.value, source: FactSource::Template, checked_at: String::new() };
        own.into_iter().chain(self.facts.iter().cloned()).map(view).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save(name: &str, image: &str, facts: &[&str]) -> MadeTemplateSave {
        MadeTemplateSave { project_id: None, name: name.into(), driver: None, image: image.into(), cpus: None, memory_mb: None, facts: Some(facts.iter().map(|fact| (*fact).to_owned()).collect()) }
    }

    #[test]
    fn a_template_names_an_image_and_what_its_devices_have() {
        let template = checked_template(&save(" Android ", "ghcr.io/team/android:3", &["toolchain.java=21", "toolchain.java=17", "net.vpn"])).unwrap();
        assert_eq!((template.name.as_str(), template.cpus, template.memory_mb), ("Android", 2, 4096));
        let promised: Vec<(String, String)> = template.promised("arm64").into_iter().map(|fact| (fact.key, fact.value)).collect();
        let has = |key: &str, value: &str| promised.contains(&(key.to_owned(), value.to_owned()));
        assert!(has("os", "linux") && has("arch", "arm64") && has(ISOLATED, PRESENT) && has("toolchain.java", "21") && has("net.vpn", PRESENT));
        assert_eq!(promised.len(), 5);
    }

    #[test]
    fn a_template_says_what_makes_its_devices() {
        let with = |driver: &str, image: &str| checked_template(&MadeTemplateSave { driver: Some(driver.into()), ..save("macOS", image, &[]) });
        let mac = with("tart", "ghcr.io/cirruslabs/macos-tahoe-base:latest").unwrap();
        assert_eq!((mac.words().as_str(), mac.cpus, mac.memory_mb), ("macOS virtual machine", 4, 8192));
        assert!(mac.promised("arm64").iter().any(|fact| fact.key == "os" && fact.value == "macos"));
        assert!(mac.makes().is_empty(), "simulators come with Xcode");
        let xcode = checked_template(&MadeTemplateSave { driver: Some("tart".into()), ..save("Xcode", "xcode:27", &["toolchain.xcode=27.2"]) }).unwrap();
        assert_eq!(xcode.makes().iter().map(|simulator| simulator.name.as_str()).collect::<Vec<_>>(), ["iPhone simulator", "iPad simulator"]);
        let micro = with("apple-container", BUILT_IN_IMAGE).unwrap();
        assert_eq!((micro.driver(), micro.cpus), (Some(Driver::AppleContainer), 2));
        assert!(micro.promised("arm64").iter().any(|fact| fact.key == "os" && fact.value == "linux"));
        assert!(with("tart", BUILT_IN_IMAGE).unwrap_err().contains("Linux image"));
        let on_linux = with("firecracker", BUILT_IN_IMAGE).unwrap();
        assert_eq!((on_linux.words().as_str(), on_linux.driver().map(Driver::kind)), ("macOS virtual machine", Some(DeviceKind::Microvm)));
        assert!(on_linux.promised("x64").iter().any(|fact| fact.key == "os" && fact.value == "linux"));
        assert!(with("qemu", "x").unwrap_err().contains("docker, apple-container, tart, firecracker"));
    }

    #[test]
    fn a_template_never_holds_a_secret_or_a_docker_flag() {
        assert!(checked_template(&save("x", "--privileged", &[])).is_err());
        assert!(checked_template(&save("x", "image name", &[])).is_err());
        assert!(checked_template(&save("", "image", &[])).is_err());
        assert!(checked_template(&save("x", "image", &["api.token=abc"])).unwrap_err().contains("secret"));
        assert!(checked_template(&MadeTemplateSave { cpus: Some(0), ..save("x", "image", &[]) }).is_err());
    }
}
