use std::sync::{Arc, OnceLock};
use std::time::Duration;

use autopilot_contracts::reach::{LINK_OVER_CLOSE, LINK_PING_SECONDS, LINK_SILENCE_SECONDS};
use bytes::Bytes;
use futures::{Sink, SinkExt as _, Stream, StreamExt as _};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_util::sync::CancellationToken;

/// Messages on their way through one end; more wait at their source.
const QUEUED: usize = 16;
pub const LOST: &str = "the connection was lost";
pub const DONE: &str = "it was closed";

/// Ends a link for everything that uses it, once, with the reason.
#[derive(Clone, Default)]
pub struct End(Arc<(CancellationToken, OnceLock<String>)>);

impl End {
    pub fn over(&self, why: &str) {
        let _ = self.0 .1.set(why.to_owned());
        self.0 .0.cancel();
    }

    pub fn is_over(&self) -> bool {
        self.0 .0.is_cancelled()
    }

    pub fn why(&self) -> &str {
        self.0 .1.get().map_or(LOST, String::as_str)
    }

    pub async fn wait(&self) {
        self.0 .0.cancelled().await;
    }
}

/// One end of a link, as bytes.
pub struct Wire {
    pub incoming: mpsc::Receiver<Bytes>,
    pub outgoing: mpsc::Sender<Bytes>,
    pub end: End,
}

/// Both ends of a link inside one process.
pub fn pair(end: End) -> (Wire, Wire) {
    let ((one, from_one), (other, from_other)) = (mpsc::channel(QUEUED), mpsc::channel(QUEUED));
    (Wire { incoming: from_other, outgoing: one, end: end.clone() }, Wire { incoming: from_one, outgoing: other, end })
}

/// An end that is on another computer. It says something at least every `LINK_PING_SECONDS`, and the link is over when it
/// hears nothing for `LINK_SILENCE_SECONDS`.
pub fn socket<S>(socket: S, end: End) -> Wire
where
    S: Stream<Item = Result<Message, Error>> + Sink<Message, Error = Error> + Send + Unpin + 'static,
{
    timed(socket, end, Duration::from_secs(LINK_PING_SECONDS), Duration::from_secs(LINK_SILENCE_SECONDS))
}

fn timed<S>(socket: S, end: End, ping: Duration, silence: Duration) -> Wire
where
    S: Stream<Item = Result<Message, Error>> + Sink<Message, Error = Error> + Send + Unpin + 'static,
{
    let (here, there) = pair(end.clone());
    let (sink, stream) = socket.split();
    tokio::spawn(write(sink, there.incoming, end.clone(), ping, silence));
    tokio::spawn(read(stream, there.outgoing, end, silence));
    here
}

async fn write<S>(mut sink: S, mut outgoing: mpsc::Receiver<Bytes>, end: End, ping: Duration, silence: Duration)
where
    S: Sink<Message, Error = Error> + Unpin,
{
    let mut pings = tokio::time::interval(ping);
    loop {
        let message = tokio::select! {
            () = end.wait() => break,
            bytes = outgoing.recv() => match bytes {
                Some(bytes) => Message::Binary(bytes),
                None => {
                    end.over(DONE);
                    break;
                }
            },
            _ = pings.tick() => Message::Ping(Bytes::new()),
        };
        if !matches!(tokio::time::timeout(silence, sink.send(message)).await, Ok(Ok(()))) {
            end.over(LOST);
            return;
        }
    }
    let close = CloseFrame { code: LINK_OVER_CLOSE.into(), reason: end.why().to_owned().into() };
    let _ = tokio::time::timeout(ping, sink.send(Message::Close(Some(close)))).await;
}

async fn read<S>(mut stream: S, incoming: mpsc::Sender<Bytes>, end: End, silence: Duration)
where
    S: Stream<Item = Result<Message, Error>> + Unpin,
{
    loop {
        let message = tokio::select! {
            () = end.wait() => return,
            message = tokio::time::timeout(silence, stream.next()) => message,
        };
        match message {
            Ok(Some(Ok(Message::Binary(bytes)))) => tokio::select! {
                () = end.wait() => return,
                sent = incoming.send(bytes) => if sent.is_err() {
                    return end.over(DONE);
                },
            },
            Ok(Some(Ok(Message::Close(frame)))) => {
                let reason = frame.map(|frame| frame.reason.to_string()).filter(|reason| !reason.is_empty());
                return end.over(reason.as_deref().unwrap_or(LOST));
            }
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(_)) | None) | Err(_) => return end.over(LOST),
        }
    }
}

/// Carries everything between two ends until the link is over.
pub async fn join(one: Wire, other: Wire) {
    let end = one.end.clone();
    let copy = |mut from: mpsc::Receiver<Bytes>, to: mpsc::Sender<Bytes>| async move {
        while let Some(bytes) = from.recv().await {
            if to.send(bytes).await.is_err() {
                return;
            }
        }
    };
    tokio::select! {
        () = copy(one.incoming, other.outgoing) => {}
        () = copy(other.incoming, one.outgoing) => {}
        () = end.wait() => {}
    }
    end.over(DONE);
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::tungstenite::protocol::Role;
    use tokio_tungstenite::WebSocketStream;

    async fn sockets() -> (WebSocketStream<tokio::io::DuplexStream>, WebSocketStream<tokio::io::DuplexStream>) {
        let (one, other) = tokio::io::duplex(1 << 16);
        (WebSocketStream::from_raw_socket(one, Role::Client, None).await, WebSocketStream::from_raw_socket(other, Role::Server, None).await)
    }

    #[tokio::test]
    async fn the_end_of_a_link_reaches_the_other_computer_with_its_reason() {
        let (near, far) = sockets().await;
        let (near, mut far) = (socket(near, End::default()), socket(far, End::default()));
        near.outgoing.send(Bytes::from_static(b"hello")).await.unwrap();
        assert_eq!(far.incoming.recv().await.unwrap(), "hello");
        near.end.over("the run's turn ended");
        far.end.wait().await;
        assert_eq!(far.end.why(), "the run's turn ended");
        assert!(far.incoming.recv().await.is_none());
    }

    #[tokio::test]
    async fn an_end_that_falls_silent_ends_the_link_and_one_that_only_pings_does_not() {
        let (short, long) = (Duration::from_millis(40), Duration::from_millis(400));
        let (near, silent) = sockets().await;
        let near = timed(near, End::default(), short, long);
        tokio::time::timeout(long * 10, near.end.wait()).await.expect("nobody answers");
        assert_eq!(near.end.why(), LOST);
        drop(silent);

        let (near, far) = sockets().await;
        let (near, far) = (timed(near, End::default(), short, long), timed(far, End::default(), short, long));
        tokio::time::sleep(long * 3).await;
        assert!(!near.end.is_over() && !far.end.is_over());
    }
}
