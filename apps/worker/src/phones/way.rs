//! The way to a run's phones on another computer: a link, made again when it is lost.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use autopilot_contracts::reach::{ReachAsk, ReachBack};
use autopilot_reach::frames::hear;
use autopilot_reach::mux::Stream;
use autopilot_reach::near::ask;
use autopilot_worker_kit::reach::Reach;
use autopilot_worker_kit::tools::ap::Platform;
use tokio::io::AsyncReadExt as _;
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

use super::far::{Conn, Way};

const OPEN_AGAIN: Duration = Duration::from_secs(2);

/// Ports there, and the port here each leads to.
type Ports = Arc<Mutex<HashMap<u16, u16>>>;

pub struct LinkWay {
    reach: Arc<Reach>,
    ports: Ports,
    opening: tokio::sync::Mutex<()>,
    stop: CancellationToken,
}

fn lock(ports: &Ports) -> MutexGuard<'_, HashMap<u16, u16>> {
    ports.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

async fn come_back(mut stream: Stream, ports: Ports) {
    let Ok(ReachBack { port }) = hear(&mut stream).await else { return };
    let Some(here) = lock(&ports).get(&port).copied() else { return };
    if let Ok(mut socket) = TcpStream::connect(("127.0.0.1", here)).await {
        let _ = tokio::io::copy_bidirectional(&mut stream, &mut socket).await;
    }
}

impl LinkWay {
    pub fn new(platform: Platform, device_id: &str) -> LinkWay {
        let ports = Ports::default();
        let returned = ports.clone();
        let taking = Arc::new(move |stream| drop(tokio::spawn(come_back(stream, returned.clone()))));
        LinkWay { reach: Arc::new(Reach::to_phones(platform, device_id).taking(taking)), ports, opening: tokio::sync::Mutex::default(), stop: CancellationToken::new() }
    }
}

impl Drop for LinkWay {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

async fn listen(reach: &Reach, port: u16) -> Result<(Stream, u16), String> {
    let (stream, answer) = ask(&reach.link().await?, &ReachAsk::Listen { port }).await?;
    Ok((stream, answer.port.unwrap_or(port)))
}

#[async_trait::async_trait]
impl Way for LinkWay {
    async fn adb(&self) -> Result<Box<dyn Conn>, String> {
        let (stream, _) = ask(&self.reach.link().await?, &ReachAsk::Adb).await?;
        Ok(Box::new(stream))
    }

    async fn back(&self, here: u16) -> Result<u16, String> {
        let _one = self.opening.lock().await;
        if let Some(there) = lock(&self.ports).iter().find(|(_, to)| **to == here).map(|(there, _)| *there) {
            return Ok(there);
        }
        let (mut open, there) = listen(&self.reach, 0).await?;
        lock(&self.ports).insert(there, here);
        let (reach, stop) = (self.reach.clone(), self.stop.clone());
        tokio::spawn(async move {
            // The phone still sends to the same port after the connection was lost.
            let keeping = async {
                let mut byte = [0; 1];
                loop {
                    let _ = open.read(&mut byte).await;
                    open = loop {
                        tokio::time::sleep(OPEN_AGAIN).await;
                        if let Ok((stream, _)) = listen(&reach, there).await {
                            break stream;
                        }
                    };
                }
            };
            tokio::select! {
                () = keeping => {}
                () = stop.cancelled() => {}
            }
        });
        Ok(there)
    }

    fn here(&self) -> HashMap<u16, u16> {
        lock(&self.ports).clone()
    }
}
