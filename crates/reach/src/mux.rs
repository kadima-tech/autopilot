use std::collections::VecDeque;
use std::io;
use std::task::{Context, Poll};

use futures::StreamExt as _;
use tokio::io::BufWriter;
use tokio::sync::{mpsc, oneshot};
use tokio_util::compat::{Compat, FuturesAsyncReadCompatExt as _, TokioAsyncReadCompatExt as _};
use tokio_util::io::{CopyToBytes, SinkWriter, StreamReader};
use tokio_util::sync::PollSender;
use yamux::{Config, Connection, Mode};

use crate::frames::CHUNK;
use crate::wire::{End, Wire, DONE};

/// One conversation in a link. It ends with the link.
pub type Stream = Compat<yamux::Stream>;

type Wanted = oneshot::Sender<io::Result<Stream>>;

/// Opens streams in a link. The link ends when the last clone is dropped.
#[derive(Clone)]
pub struct Mux {
    wanted: mpsc::Sender<Wanted>,
    pub end: End,
}

impl Mux {
    /// Uses this end of a link; also gives the streams the other end opens. Exactly one of the ends is the run's.
    pub fn new(wire: Wire, of_run: bool) -> (Mux, mpsc::UnboundedReceiver<Stream>) {
        let (wanted, asked) = mpsc::channel(8);
        let (opened, streams) = mpsc::unbounded_channel();
        let end = wire.end.clone();
        tokio::spawn(drive(wire, if of_run { Mode::Client } else { Mode::Server }, asked, opened));
        (Mux { wanted, end }, streams)
    }

    pub async fn stream(&self) -> io::Result<Stream> {
        let (give, take) = oneshot::channel();
        let over = || io::Error::new(io::ErrorKind::ConnectionAborted, self.end.why().to_owned());
        self.wanted.send(give).await.map_err(|_| over())?;
        take.await.map_err(|_| over())?
    }
}

async fn drive(wire: Wire, mode: Mode, mut asked: mpsc::Receiver<Wanted>, opened: mpsc::UnboundedSender<Stream>) {
    let Wire { mut incoming, outgoing, end } = wire;
    let reader = StreamReader::new(futures::stream::poll_fn(move |cx| incoming.poll_recv(cx)).map(io::Result::Ok));
    let sink = futures::SinkExt::sink_map_err(PollSender::new(outgoing), |_| io::Error::from(io::ErrorKind::BrokenPipe));
    let writer = BufWriter::with_capacity(CHUNK, SinkWriter::new(CopyToBytes::new(sink)));
    let mut connection = Connection::new(tokio::io::join(reader, writer).compat(), Config::default(), mode);
    let mut waiting: VecDeque<Wanted> = VecDeque::new();
    let running = std::future::poll_fn(|cx: &mut Context<'_>| loop {
        loop {
            match asked.poll_recv(cx) {
                Poll::Ready(Some(wanted)) => waiting.push_back(wanted),
                Poll::Ready(None) if waiting.is_empty() => return Poll::Ready(()),
                Poll::Ready(None) | Poll::Pending => break,
            }
        }
        while !waiting.is_empty() {
            let Poll::Ready(stream) = connection.poll_new_outbound(cx) else { break };
            if let Some(wanted) = waiting.pop_front() {
                let _ = wanted.send(stream.map(|stream| stream.compat()).map_err(io::Error::other));
            }
        }
        match connection.poll_next_inbound(cx) {
            Poll::Ready(Some(Ok(stream))) => drop(opened.send(stream.compat())),
            Poll::Ready(Some(Err(_)) | None) => return Poll::Ready(()),
            Poll::Pending => return Poll::Pending,
        }
    });
    tokio::select! {
        () = running => {}
        () = end.wait() => {}
    }
    end.over(DONE);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::pair;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    fn link() -> (Mux, Mux, mpsc::UnboundedReceiver<Stream>, mpsc::UnboundedReceiver<Stream>) {
        let (near, far) = pair(End::default());
        let ((near, back), (far, streams)) = (Mux::new(near, true), Mux::new(far, false));
        (near, far, streams, back)
    }

    #[tokio::test]
    async fn a_stream_nobody_reads_does_not_hold_up_another() {
        let (near, _far, mut streams, _back) = link();
        let mut stuck = near.stream().await.unwrap();
        let filling = tokio::spawn(async move { while stuck.write_all(&[0; CHUNK]).await.is_ok() {} });
        let _unread = streams.recv().await.unwrap();
        let mut other = near.stream().await.unwrap();
        other.write_all(b"hello").await.unwrap();
        other.shutdown().await.unwrap();
        let mut said = String::new();
        streams.recv().await.unwrap().read_to_string(&mut said).await.unwrap();
        assert_eq!(said, "hello");
        near.end.over("over");
        filling.await.unwrap();
        assert_eq!(near.stream().await.err().unwrap().to_string(), "over");
    }

    #[tokio::test]
    async fn both_ends_open_streams_and_much_data_arrives_whole() {
        let (near, far, mut streams, mut back) = link();
        let mut out = near.stream().await.unwrap();
        out.write_all(b"x").await.unwrap();
        let mut taken = streams.recv().await.unwrap();
        assert_eq!(taken.read_u8().await.unwrap(), b'x');
        let mut returned = far.stream().await.unwrap();
        let data: Vec<u8> = (0..5_000_000u32).map(|n| (n % 251) as u8).collect();
        let sent = data.clone();
        tokio::spawn(async move {
            returned.write_all(&sent).await.unwrap();
            returned.shutdown().await.unwrap();
        });
        let mut got = Vec::new();
        back.recv().await.unwrap().read_to_end(&mut got).await.unwrap();
        assert!(got == data);
    }

    #[tokio::test]
    async fn the_link_is_over_once_the_run_no_longer_uses_it() {
        let (near, far, ..) = link();
        drop(near);
        far.end.wait().await;
        assert_eq!(far.end.why(), DONE);
    }
}
