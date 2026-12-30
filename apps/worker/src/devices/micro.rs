//! Linux devices on a Linux computer with KVM: a micro-VM with Firecracker, laid out as the containers are.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use autopilot_contracts::made_devices::{Driver, WantedDevice};

use super::containers::{DATA, HOME};
use super::{Boot, DeviceDriver, Found, TICKET_ENV};
use crate::engines::firecracker::guest::{Service, SERVICE, WORKER};
use crate::engines::firecracker::image::{baked, bakes, make};
use crate::engines::firecracker::machine::{Machine, Size};
use crate::engines::firecracker::Store;
use crate::engines::prepare;

const JOB: &str = "device:firecracker:";
const NAME: &str = "device-";
const USER: &str = "node";
const COPY: Duration = Duration::from_secs(300);
const KEEP_SERVICE: &str = "umask 077 && cat > \"$0.new\" && mv \"$0.new\" \"$0\"";

pub struct Micro {
    store: Store,
}

impl Micro {
    pub fn of(data_dir: &Path) -> Self {
        Micro { store: Store::of(data_dir) }
    }

    fn machine(&self, device_id: &str) -> Machine {
        self.store.machine(&format!("{NAME}{device_id}"))
    }

    async fn furnish(&self, machine: &Machine, device: &WantedDevice, boot: &Boot) -> Result<()> {
        let size = Size { cpus: device.cpus, memory_mb: device.memory_mb };
        machine.make(size, Some(&self.store.image(&baked(&device.image)))).await?;
        machine.start().await?;
        machine.must("copy your configuration", &["tar", "-xf", "-", "-C", HOME], &boot.home, COPY).await?;
        let service = serde_json::to_vec(&service(device, boot))?;
        machine.must("start the worker", &["sh", "-c", KEEP_SERVICE, SERVICE], &service, COPY).await
    }
}

fn service(device: &WantedDevice, boot: &Boot) -> Service {
    let ticket = (TICKET_ENV.to_owned(), device.ticket.clone().unwrap_or_default());
    Service {
        user: USER.into(),
        home: HOME.into(),
        words: vec![WORKER.into(), "device".into()],
        env: boot.settings(device, DATA).into_iter().chain([ticket]).collect(),
        alias: boot.alias.clone(),
    }
}

#[async_trait]
impl DeviceDriver for Micro {
    fn driver(&self) -> Driver {
        Driver::Firecracker
    }

    async fn prepare(&self, image: &str) -> Option<Result<String, String>> {
        let baked = baked(image);
        let (there, key) = (self.store.image(&baked).exists(), format!("{JOB}{}", baked.name()));
        let (store, image) = (self.store.clone(), image.to_owned());
        prepare::ensure(&key, there, move |progress| make(store, image, baked, progress))
            .map(|made| made.map(|doing| format!("preparing its image, which takes a few minutes the first time ({doing})")))
    }

    async fn only_prepare(&self, images: &[String]) {
        let wanted: Vec<String> = images.iter().map(|image| format!("{JOB}{}", baked(image).name())).collect();
        prepare::stop_others(JOB, &wanted);
        for machine in self.store.all().unwrap_or_default() {
            if bakes(&machine).is_some_and(|name| !matches!(prepare::status(&format!("{JOB}{name}")), Some(Ok(_)))) {
                let _ = machine.destroy().await;
            }
        }
    }

    async fn create(&self, device: &WantedDevice, boot: &Boot) -> Result<()> {
        let machine = self.machine(&device.device_id);
        let made = self.furnish(&machine, device, boot).await;
        if made.is_err() {
            let _ = machine.destroy().await;
        }
        made
    }

    async fn list(&self) -> Option<Vec<Found>> {
        let read = |machine: Machine| Some(Found { device_id: machine.name.strip_prefix(NAME)?.to_owned(), power: machine.power() });
        Some(self.store.all().ok()?.into_iter().filter_map(read).collect())
    }

    fn reach(&self, device_id: &str) -> (PathBuf, Vec<String>) {
        self.machine(device_id).reach(&["env", &format!("AUTOPILOT_WORKER_DATA_DIR={DATA}"), WORKER, "device-link"])
    }

    async fn suspend(&self, device_id: &str) -> Result<()> {
        self.machine(device_id).stop().await
    }

    async fn resume(&self, device_id: &str) -> Result<()> {
        self.machine(device_id).start().await
    }

    async fn destroy(&self, device_id: &str) -> Result<()> {
        self.machine(device_id).destroy().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::firecracker::tested;
    use crate::engines::Power;
    use autopilot_contracts::made_devices::BUILT_IN_IMAGE;
    use std::process::Stdio;
    use tokio::time::Instant;

    fn device(id: &str) -> WantedDevice {
        WantedDevice {
            device_id: id.into(),
            name: "Linux 1".into(),
            driver: Driver::Firecracker.as_str().into(),
            image: BUILT_IN_IMAGE.into(),
            cpus: 2,
            memory_mb: 2048,
            awake: true,
            ticket: Some("the-ticket".into()),
            serves: None,
        }
    }

    fn boot() -> Boot {
        let mut home = tar::Builder::new(Vec::new());
        super::super::mirror::put(&mut home, ".config/mine", tar::EntryType::Regular, 0o600, b"kept").unwrap();
        Boot { env: vec![("CONTROL_URL".into(), "wss://a.example/api/worker".into())], alias: Some("a.example".into()), home: home.into_inner().unwrap() }
    }

    #[test]
    fn a_device_is_told_what_it_must_know_and_nothing_outside_shows_its_ticket() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(&device("made_1"), &boot());
        let set = |name: &str| service.env.iter().find(|(known, _)| known == name).map(|(_, value)| value.as_str());
        assert_eq!((set(TICKET_ENV), set("RUNTIME_ID"), set("AUTOPILOT_WORKER_DATA_DIR")), (Some("the-ticket"), Some("made_1"), Some("/data")));
        assert_eq!((service.user.as_str(), service.alias.as_deref()), ("node", Some("a.example")));
        let (_, args) = Micro::of(dir.path()).reach("made_1");
        assert!(args.ends_with(&[WORKER.to_owned(), "device-link".into()]) && !args.join(" ").contains("the-ticket"), "{args:?}");
    }

    async fn power(micro: &Micro, id: &str) -> Option<Power> {
        micro.list().await.unwrap().into_iter().find(|found| found.device_id == id).map(|found| found.power)
    }

    /// The way in stays open once the worker inside answers, and ends at once before that.
    async fn answers(micro: &Micro, id: &str) {
        let (program, args) = micro.reach(id);
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let mut link = tokio::process::Command::new(&program).args(&args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true).spawn().unwrap();
            let _open = link.stdin.take();
            if tokio::time::timeout(Duration::from_secs(3), link.wait()).await.is_err() {
                return;
            }
            if Instant::now() > deadline {
                let inside = micro.machine(id).run(&["sh", "-c", "tail -n 20 /data/worker.log; ps ax -o pid,user,args | grep -v '\\['"], b"", COPY).await;
                panic!("the worker inside does not answer: {}{}{}", inside.stdout, inside.stderr, micro.machine(id).said());
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_device_is_made_sleeps_wakes_and_goes() {
        let Some(store) = tested() else { return };
        let (micro, id) = (Micro { store }, format!("test_{}", std::process::id()));
        let mut said = String::new();
        while let Some(doing) = micro.prepare(BUILT_IN_IMAGE).await {
            let doing = doing.unwrap();
            if doing != said {
                eprintln!("{doing}");
                said = doing;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let began = Instant::now();
        let made = micro.create(&device(&id), &boot()).await;
        eprintln!("made in {:?}", began.elapsed());
        let checked = tokio::spawn({
            let (micro, id) = (Micro { store: micro.store.clone() }, id.clone());
            async move {
                made.unwrap();
                check(&micro, &id).await;
            }
        });
        let checked = checked.await;
        micro.destroy(&id).await.unwrap();
        checked.unwrap();
        assert_eq!(power(&micro, &id).await, None);
    }

    async fn check(micro: &Micro, id: &str) {
        let machine = micro.machine(id);
        let say = |script: &'static str| {
            let machine = machine.clone();
            async move {
                let out = machine.run(&["setpriv", "--reuid=node", "--regid=node", "--init-groups", "bash", "-lc", script], b"", COPY).await;
                assert!(out.ok(), "{script}: {} {}", out.stdout, out.stderr);
                out.stdout.trim().to_owned()
            }
        };
        answers(micro, id).await;
        assert_eq!(say("cat /home/node/.config/mine; stat -c ' %U %a' /home/node/.config/mine").await, "kept node 600");
        assert_eq!(say("sudo -n id -u; getent hosts a.example; sudo -n stat -c '%U %a' /opt/autopilot/service.json").await, "0\n127.0.0.1       a.example\nroot 600");
        assert!(say("cat /opt/autopilot/service.json 2>/dev/null || echo hidden").await.ends_with("hidden"), "the ticket is only for root");
        say("cd /tmp && git clone -q --depth 1 https://github.com/octocat/Hello-World && test -s Hello-World/README && npm init -y >/dev/null && HOME=/tmp npm install --silent is-number && test -d node_modules/is-number").await;
        micro.suspend(id).await.unwrap();
        assert_eq!(power(micro, id).await, Some(Power::Stopped));
        micro.resume(id).await.unwrap();
        answers(micro, id).await;
        assert_eq!(say("cat /tmp/Hello-World/README | wc -l; pgrep -u node -fc 'autopilot-worker device$'").await.lines().last(), Some("1"));
    }
}
