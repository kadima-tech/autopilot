use std::io::{Error, ErrorKind, Result};

use autopilot_contracts::reach::TerminalSize;
use bytes::Bytes;
use serde::de::DeserializeOwned;
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};

const MAX_BLOCK: usize = 1 << 20;
pub const CHUNK: usize = 32 * 1024;

const WORDS: u8 = 0;
const DATA: u8 = 1;
const ERRORS: u8 = 2;
const FINISHED: u8 = 3;
const SIZE: u8 = 4;
const EXIT: u8 = 5;
const PROBLEM: u8 = 6;

/// What travels on a stream that carries more than plain bytes. A stream that stops without `Finished`, `Exit` or `Problem` was cut off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    /// Input, output or a piece of a file.
    Data(Bytes),
    /// What a command writes to its error output.
    Errors(Bytes),
    /// This side sends no more data.
    Finished,
    Size(TerminalSize),
    /// The command ended with this code.
    Exit(i32),
    /// It failed, and why.
    Problem(String),
}

async fn write(to: &mut (impl AsyncWrite + Unpin), kind: u8, bytes: &[u8]) -> Result<()> {
    let mut head = [kind, 0, 0, 0, 0];
    head[1..].copy_from_slice(&(bytes.len() as u32).to_be_bytes());
    to.write_all(&head).await?;
    to.write_all(bytes).await?;
    to.flush().await
}

async fn read(from: &mut (impl AsyncRead + Unpin)) -> Result<(u8, Vec<u8>)> {
    let kind = from.read_u8().await?;
    let length = from.read_u32().await? as usize;
    if length > MAX_BLOCK {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; length];
    from.read_exact(&mut bytes).await?;
    Ok((kind, bytes))
}

/// Sends an ask or an answer.
pub async fn say(to: &mut (impl AsyncWrite + Unpin), words: &impl Serialize) -> Result<()> {
    write(to, WORDS, &serde_json::to_vec(words)?).await
}

pub async fn hear<T: DeserializeOwned>(from: &mut (impl AsyncRead + Unpin)) -> Result<T> {
    match read(from).await? {
        (WORDS, bytes) => Ok(serde_json::from_slice(&bytes)?),
        _ => Err(ErrorKind::InvalidData.into()),
    }
}

pub async fn send(to: &mut (impl AsyncWrite + Unpin), frame: &Frame) -> Result<()> {
    match frame {
        Frame::Data(bytes) => write(to, DATA, bytes).await,
        Frame::Errors(bytes) => write(to, ERRORS, bytes).await,
        Frame::Finished => write(to, FINISHED, &[]).await,
        Frame::Size(size) => write(to, SIZE, &serde_json::to_vec(size)?).await,
        Frame::Exit(code) => write(to, EXIT, &code.to_be_bytes()).await,
        Frame::Problem(why) => write(to, PROBLEM, why.as_bytes()).await,
    }
}

pub async fn receive(from: &mut (impl AsyncRead + Unpin)) -> Result<Frame> {
    let (kind, bytes) = read(from).await?;
    Ok(match kind {
        DATA => Frame::Data(bytes.into()),
        ERRORS => Frame::Errors(bytes.into()),
        FINISHED => Frame::Finished,
        SIZE => Frame::Size(serde_json::from_slice(&bytes)?),
        EXIT => Frame::Exit(i32::from_be_bytes(bytes.try_into().map_err(|_| ErrorKind::InvalidData)?)),
        PROBLEM => Frame::Problem(String::from_utf8_lossy(&bytes).into_owned()),
        _ => return Err(Error::new(ErrorKind::InvalidData, "the other worker is a newer version")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn what_is_sent_is_received_and_a_cut_is_not_taken_for_the_end() {
        let frames = [
            Frame::Data(Bytes::from_static(b"out")),
            Frame::Errors(Bytes::from_static(b"err")),
            Frame::Size(TerminalSize { cols: 80, rows: 24 }),
            Frame::Exit(-9),
            Frame::Problem("no".into()),
            Frame::Finished,
        ];
        let (mut one, mut other) = tokio::io::duplex(1024);
        for frame in &frames {
            send(&mut one, frame).await.unwrap();
        }
        drop(one);
        for frame in frames {
            assert_eq!(receive(&mut other).await.unwrap(), frame);
        }
        assert_eq!(receive(&mut other).await.unwrap_err().kind(), ErrorKind::UnexpectedEof);
    }
}
