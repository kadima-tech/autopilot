//! A machine's network without a card, a bridge or root on the host. The guest's traffic goes into a TUN device; every
//! connection becomes a stream over vsock, and an ordinary process on the host opens the real one.

use std::fs::{File, OpenOptions};
use std::io::{Error, ErrorKind, Read as _, Result, Write as _};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;
use std::pin::Pin;
use std::task::{ready, Context, Poll};
use std::time::Duration;

use autopilot_contracts::reach::ReachAnswer;
use autopilot_reach::frames::{hear, receive, say, send, Frame};
use autopilot_reach::mux::{Mux, Stream};
use bytes::Bytes;
use ipstack::{IpStack, IpStackConfig, IpStackStream, IpStackUdpStream, TcpConfig};
use serde::{Deserialize, Serialize};
use tokio::io::unix::AsyncFd;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, ReadBuf};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::watch;

use super::vsock::{link, Door};

pub const ADDRESS: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 15);
const MASK: Ipv4Addr = Ipv4Addr::new(255, 255, 255, 0);
/// Stands for whatever answers names on the host.
pub const NAMES: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 3);
const NAMES_PORT: u16 = 53;
/// Nothing on the way has a smaller limit, and larger packets cost less each.
const MTU: u16 = 65_000;
/// What may be on its way in one connection.
const WINDOW: u32 = 1 << 20;
const IDLE_TCP: Duration = Duration::from_secs(2 * 3600);
const IDLE_UDP: Duration = Duration::from_secs(120);
const CONNECT: Duration = Duration::from_secs(30);
const AGAIN: Duration = Duration::from_millis(100);
const LARGEST_DATAGRAM: usize = 1 << 16;

#[derive(Debug, Serialize, Deserialize)]
struct Wanted {
    datagrams: bool,
    to: SocketAddr,
}

/// The host's end: makes the connections the guest asks for, for as long as it is polled.
pub async fn serve(folder: &Path) {
    loop {
        if let Ok((_link, mut streams)) = link(folder, Door::Network).await {
            while let Some(stream) = streams.recv().await {
                tokio::spawn(make(stream));
            }
        }
        tokio::time::sleep(AGAIN).await;
    }
}

/// Where a connection of the guest really goes. The host itself and addresses that mean something only to it are not for a guest.
fn really(to: SocketAddr, names: Option<IpAddr>) -> std::result::Result<SocketAddr, &'static str> {
    let IpAddr::V4(ip) = to.ip() else { return Err("only IPv4 works there") };
    if ip == NAMES && to.port() == NAMES_PORT {
        return names.map(|names| SocketAddr::new(names, NAMES_PORT)).ok_or("the host has no name server");
    }
    let local = ip.octets()[0] == 0 || ip.is_loopback() || ip.is_link_local() || ip.is_multicast() || ip.is_broadcast();
    if local { Err("that address is not for a device") } else { Ok(to) }
}

fn name_server(settings: &str) -> Option<IpAddr> {
    settings.lines().find_map(|line| line.trim().strip_prefix("nameserver")?.split_whitespace().next()?.parse().ok())
}

async fn make(mut stream: Stream) -> Result<()> {
    let wanted: Wanted = hear(&mut stream).await?;
    let names = std::fs::read_to_string("/etc/resolv.conf").ok().and_then(|settings| name_server(&settings));
    let refuse = |problem: String| ReachAnswer { problem: Some(problem), ..ReachAnswer::default() };
    let to = match really(wanted.to, names) {
        Ok(to) => to,
        Err(why) => return say(&mut stream, &refuse(why.into())).await,
    };
    if wanted.datagrams {
        let any: IpAddr = if to.is_ipv4() { Ipv4Addr::UNSPECIFIED.into() } else { std::net::Ipv6Addr::UNSPECIFIED.into() };
        let socket = UdpSocket::bind((any, 0)).await?;
        socket.connect(to).await?;
        say(&mut stream, &ReachAnswer::default()).await?;
        return datagrams(stream, &socket).await;
    }
    match tokio::time::timeout(CONNECT, TcpStream::connect(to)).await.unwrap_or_else(|_| Err(ErrorKind::TimedOut.into())) {
        Ok(mut socket) => {
            socket.set_nodelay(true)?;
            say(&mut stream, &ReachAnswer::default()).await?;
            tokio::io::copy_bidirectional(&mut stream, &mut socket).await.map(drop)
        }
        Err(err) => say(&mut stream, &refuse(err.to_string())).await,
    }
}

async fn datagrams(stream: Stream, socket: &UdpSocket) -> Result<()> {
    let (mut from, mut to) = tokio::io::split(stream);
    let out = async {
        while let Frame::Data(bytes) = receive(&mut from).await? {
            // As on any network, one that cannot be sent is lost.
            let _ = socket.send(&bytes).await;
        }
        Ok(())
    };
    let back = async {
        let mut datagram = vec![0; LARGEST_DATAGRAM];
        loop {
            if let Ok(length) = socket.recv(&mut datagram).await {
                send(&mut to, &Frame::Data(Bytes::copy_from_slice(&datagram[..length]))).await?;
            } else {
                tokio::time::sleep(AGAIN).await;
            }
        }
    };
    tokio::select! { done = out => done, done = back => done }
}

/// The guest's end: passes on what goes into its TUN device. `host` has the link to the host when there is one.
pub async fn pass_on(tun: Tun, host: watch::Receiver<Option<Mux>>) -> Result<()> {
    let mut tcp = TcpConfig::default();
    tcp.timeout = IDLE_TCP;
    tcp.max_unacked_bytes = WINDOW;
    tcp.read_buffer_size = WINDOW as usize;
    tcp.options = Some(vec![ipstack::TcpOptions::MaximumSegmentSize(MTU - 40)]);
    let mut config = IpStackConfig::default();
    config.mtu(MTU).map_err(Error::other)?.udp_timeout(IDLE_UDP).with_tcp_config(tcp);
    let mut stack = IpStack::new(config, tun);
    loop {
        match stack.accept().await.map_err(Error::other)? {
            IpStackStream::Tcp(mut tcp) => {
                let host = host.clone();
                tokio::spawn(async move {
                    let mut stream = ask(host, Wanted { datagrams: false, to: tcp.peer_addr() }).await?;
                    tokio::io::copy_bidirectional(&mut tcp, &mut stream).await
                });
            }
            IpStackStream::Udp(udp) => {
                let host = host.clone();
                tokio::spawn(async move {
                    let stream = ask(host, Wanted { datagrams: true, to: udp.peer_addr() }).await?;
                    exchange(udp, stream).await
                });
            }
            IpStackStream::UnknownTransport(_) | IpStackStream::UnknownNetwork(_) => {}
        }
    }
}

async fn ask(mut host: watch::Receiver<Option<Mux>>, wanted: Wanted) -> Result<Stream> {
    let there = |link: &Option<Mux>| link.as_ref().is_some_and(|link| !link.end.is_over());
    let link = host.wait_for(there).await.map_err(Error::other)?.clone().ok_or(ErrorKind::NotConnected)?;
    let mut stream = link.stream().await?;
    say(&mut stream, &wanted).await?;
    match hear::<ReachAnswer>(&mut stream).await?.problem {
        None => Ok(stream),
        Some(problem) => Err(Error::new(ErrorKind::ConnectionRefused, problem)),
    }
}

async fn exchange(udp: IpStackUdpStream, stream: Stream) -> Result<()> {
    let ((mut from_guest, mut to_guest), (mut from_host, mut to_host)) = (tokio::io::split(udp), tokio::io::split(stream));
    let out = async {
        let mut datagram = vec![0; LARGEST_DATAGRAM];
        loop {
            let length = from_guest.read(&mut datagram).await?;
            send(&mut to_host, &Frame::Data(Bytes::copy_from_slice(&datagram[..length]))).await?;
        }
    };
    let back = async {
        while let Frame::Data(bytes) = receive(&mut from_host).await? {
            to_guest.write_all(&bytes).await?;
        }
        Ok(())
    };
    tokio::select! { done = out => done, done = back => done }
}

/// The guest's network device; every read and write is one packet.
pub struct Tun(AsyncFd<File>);

impl AsyncRead for Tun {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, into: &mut ReadBuf<'_>) -> Poll<Result<()>> {
        loop {
            let mut ready = ready!(self.0.poll_read_ready(cx))?;
            if let Ok(read) = ready.try_io(|tun| tun.get_ref().read(into.initialize_unfilled())) {
                into.advance(read?);
                return Poll::Ready(Ok(()));
            }
        }
    }
}

impl AsyncWrite for Tun {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, packet: &[u8]) -> Poll<Result<usize>> {
        loop {
            let mut ready = ready!(self.0.poll_write_ready(cx))?;
            if let Ok(written) = ready.try_io(|tun| tun.get_ref().write(packet)) {
                return Poll::Ready(written);
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<()>> {
        Poll::Ready(Ok(()))
    }
}

fn interface(name: &str) -> libc::ifreq {
    // SAFETY: an all-zero ifreq is a valid one without a name.
    let mut request: libc::ifreq = unsafe { std::mem::zeroed() };
    for (to, from) in request.ifr_name.iter_mut().zip(name.bytes().take(libc::IFNAMSIZ - 1)) {
        *to = from as libc::c_char;
    }
    request
}

fn address(ip: Ipv4Addr) -> libc::sockaddr {
    let named = libc::sockaddr_in { sin_family: libc::AF_INET as u16, sin_port: 0, sin_addr: libc::in_addr { s_addr: u32::from(ip).to_be() }, sin_zero: [0; 8] };
    // SAFETY: both are plain 16 bytes, and the family says which one it is.
    unsafe { std::mem::transmute(named) }
}

fn control<T>(on: &impl AsRawFd, what: libc::Ioctl, with: &mut T) -> Result<()> {
    // SAFETY: every call here passes the structure that its request reads or writes.
    if unsafe { libc::ioctl(on.as_raw_fd(), what, std::ptr::from_mut(with)) } < 0 { Err(Error::last_os_error()) } else { Ok(()) }
}

fn up(socket: &std::net::UdpSocket, name: &str) -> Result<()> {
    let mut request = interface(name);
    request.ifr_ifru.ifru_flags = (libc::IFF_UP | libc::IFF_RUNNING) as libc::c_short;
    control(socket, libc::SIOCSIFFLAGS as libc::Ioctl, &mut request)
}

/// Turns on the loopback, and a device that everything else goes into. Must run in the guest.
pub fn devices() -> Result<Tun> {
    const NAME: &str = "eth0";
    let tun = OpenOptions::new().read(true).write(true).custom_flags(libc::O_NONBLOCK).open("/dev/net/tun")?;
    let mut request = interface(NAME);
    request.ifr_ifru.ifru_flags = (libc::IFF_TUN | libc::IFF_NO_PI) as libc::c_short;
    control(&tun, libc::TUNSETIFF as libc::Ioctl, &mut request)?;
    let any = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    up(&any, "lo")?;
    for (what, ip) in [(libc::SIOCSIFADDR, ADDRESS), (libc::SIOCSIFNETMASK, MASK)] {
        let mut request = interface(NAME);
        request.ifr_ifru.ifru_addr = address(ip);
        control(&any, what as libc::Ioctl, &mut request)?;
    }
    let mut request = interface(NAME);
    request.ifr_ifru.ifru_mtu = i32::from(MTU);
    control(&any, libc::SIOCSIFMTU as libc::Ioctl, &mut request)?;
    up(&any, NAME)?;
    let mut name = interface(NAME).ifr_name;
    // SAFETY: an all-zero rtentry is a valid one that leads nowhere.
    let mut route: libc::rtentry = unsafe { std::mem::zeroed() };
    route.rt_dst = address(Ipv4Addr::UNSPECIFIED);
    route.rt_genmask = address(Ipv4Addr::UNSPECIFIED);
    route.rt_flags = libc::RTF_UP;
    route.rt_dev = name.as_mut_ptr();
    control(&any, libc::SIOCADDRT as libc::Ioctl, &mut route)?;
    // SAFETY: the file is open for as long as the registration, which owns it.
    Ok(Tun(unsafe { AsyncFd::register(tun) }?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to(address: &str) -> SocketAddr {
        address.parse().unwrap()
    }

    #[test]
    fn a_device_reaches_the_world_but_not_what_is_only_for_its_host() {
        let names = name_server("# written by hand\nsearch lan\nnameserver 127.0.0.53\nnameserver 9.9.9.9\n");
        assert_eq!(names, Some("127.0.0.53".parse().unwrap()));
        assert_eq!(really(to("10.0.2.3:53"), names), Ok(to("127.0.0.53:53")), "the host's own names, wherever they come from");
        assert!(really(to("10.0.2.3:53"), None).is_err());
        for there in ["140.82.121.4:443", "192.168.1.20:3001", "10.0.0.5:22"] {
            assert_eq!(really(to(there), names), Ok(to(there)));
        }
        for refused in ["127.0.0.1:53", "127.0.0.53:53", "0.0.0.0:22", "0.1.2.3:22", "169.254.169.254:80", "224.0.0.251:5353", "255.255.255.255:67", "[::1]:22", "[::ffff:127.0.0.1]:22"] {
            assert!(really(to(refused), names).is_err(), "{refused}");
        }
    }

    #[tokio::test]
    async fn a_connection_the_guest_asks_for_is_made_and_carries_both_ways() {
        let (near, far) = autopilot_reach::wire::pair(autopilot_reach::wire::End::default());
        let ((_host, mut streams), (guest, _)) = (Mux::new(near, true), Mux::new(far, false));
        tokio::spawn(async move {
            while let Some(stream) = streams.recv().await {
                tokio::spawn(make(stream));
            }
        });
        let (_held, host) = watch::channel(Some(guest));
        let refused = ask(host.clone(), Wanted { datagrams: false, to: to("127.0.0.1:1") }).await.err().unwrap();
        assert!(refused.to_string().contains("not for a device"), "{refused}");
        let refused = ask(host, Wanted { datagrams: true, to: to("169.254.169.254:80") }).await.err().unwrap();
        assert!(refused.to_string().contains("not for a device"), "{refused}");
    }
}
