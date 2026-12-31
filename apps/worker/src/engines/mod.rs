//! What runs containers and virtual machines on this computer, for desktops, project services and made devices alike.

pub mod containers;
#[cfg(all(test, unix))]
pub mod fake_engine;
#[cfg(target_os = "linux")]
pub mod firecracker;
pub mod owner;
pub mod prepare;
pub mod recipe;
pub mod tart;

use autopilot_contracts::devices::HostDriver;
use autopilot_contracts::made_devices::Driver;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    Running,
    Paused,
    Stopped,
}

/// What this computer can make devices with, and why not with the others.
pub async fn drivers() -> Vec<HostDriver> {
    futures::future::join_all(Driver::ALL.map(|driver| async move {
        let problem = problem(driver).await;
        HostDriver { driver: driver.as_str().to_owned(), ready: problem.is_none(), problem }
    }))
    .await
}

async fn problem(driver: Driver) -> Option<String> {
    match driver {
        Driver::Docker => containers::Runtime::usable(containers::Engine::Docker).await.err(),
        Driver::AppleContainer => containers::Runtime::usable(containers::Engine::AppleContainer).await.err(),
        Driver::Tart => tart::Tart::find().err(),
        #[cfg(target_os = "linux")]
        Driver::Firecracker => firecracker::problem(),
        #[cfg(not(target_os = "linux"))]
        Driver::Firecracker => Some("Firecracker runs only on Linux".into()),
    }
}

/// One word for a shell.
pub fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub fn random_id() -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut bytes = [0u8; 28];
    if getrandom::getrandom(&mut bytes).is_err() {
        let seed = format!("{:?}{}", std::time::SystemTime::now(), std::process::id());
        bytes.copy_from_slice(&Sha256::digest(seed.as_bytes())[..28]);
    }
    bytes.iter().map(|byte| ALPHABET[(*byte as usize) % ALPHABET.len()] as char).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_computer_says_of_every_driver_whether_it_works_here() {
        let drivers = drivers().await;
        assert_eq!(drivers.iter().map(|driver| driver.driver.as_str()).collect::<Vec<_>>(), ["docker", "apple-container", "tart", "firecracker"]);
        assert!(drivers.iter().all(|driver| driver.ready == driver.problem.is_none()), "{drivers:?}");
        if !cfg!(target_os = "macos") {
            assert!(drivers[2].problem.as_deref().unwrap().contains("Apple Silicon"), "{drivers:?}");
        }
        if !cfg!(target_os = "linux") {
            assert!(drivers[3].problem.as_deref().unwrap().contains("only on Linux"), "{drivers:?}");
        }
    }

    #[test]
    fn quotes_for_the_guest_shell() {
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's"), "'it'\\''s'");
    }
}
