use std::io::{Error, ErrorKind, Result};
use std::os::fd::AsRawFd as _;
use std::path::Path;
use std::time::Duration;

use autopilot_reach::mux::{Mux, Stream};
use autopilot_reach::wire::{pipe, End};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio_vsock::{VsockAddr, VsockListener, VsockStream, VMADDR_CID_ANY};

/// The file in a machine's folder through which Firecracker lets the host connect to the guest.
pub const SOCKET: &str = "vsock.sock";

/// What the guest answers on each port.
#[derive(Clone, Copy)]
pub enum Door {
    /// Commands, files and ports, as between two computers.
    Reach = 1,
    /// The guest opens a stream for every connection it wants made.
    Network = 2,
    /// A layer of a container image for the disk.
    Layer = 3,
    /// Shuts the guest down.
    Off = 4,
}

const ANSWER: Duration = Duration::from_secs(5);

/// Connects to a door of the machine in this folder.
pub async fn connect(folder: &Path, door: Door) -> Result<UnixStream> {
    tokio::time::timeout(ANSWER, knock(folder, door)).await?
}

async fn knock(folder: &Path, door: Door) -> Result<UnixStream> {
    let folder = std::fs::File::open(folder)?;
    // A socket's path may have only 108 bytes, and a data directory can be deep.
    let mut stream = UnixStream::connect(format!("/proc/self/fd/{}/{SOCKET}", folder.as_raw_fd())).await?;
    stream.write_all(format!("CONNECT {}\n", door as u32).as_bytes()).await?;
    let mut answer = Vec::new();
    while answer.last() != Some(&b'\n') {
        match stream.read_u8().await {
            Ok(byte) if answer.len() < 32 => answer.push(byte),
            _ => return Err(Error::new(ErrorKind::ConnectionRefused, "the virtual machine does not answer")),
        }
    }
    if answer.starts_with(b"OK ") { Ok(stream) } else { Err(ErrorKind::InvalidData.into()) }
}

/// The same with many streams over the one connection.
pub async fn link(folder: &Path, door: Door) -> Result<(Mux, UnboundedReceiver<Stream>)> {
    let (from, to) = connect(folder, door).await?.into_split();
    Ok(Mux::new(pipe(from, to, End::default()), true))
}

/// The guest's end of a door.
pub fn open(door: Door) -> Result<VsockListener> {
    VsockListener::bind(VsockAddr::new(VMADDR_CID_ANY, door as u32))
}

pub fn answer(stream: VsockStream) -> (Mux, UnboundedReceiver<Stream>) {
    let (from, to) = stream.into_split();
    Mux::new(pipe(from, to, End::default()), false)
}
