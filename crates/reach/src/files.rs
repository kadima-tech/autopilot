use std::io::{BufWriter, Error, Read, Result, Write};
use std::path::{Path, PathBuf};

use bytes::{Buf as _, Bytes};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;

use crate::frames::{receive, send, Frame, CHUNK};

struct Pieces(mpsc::Sender<Bytes>);

impl Write for Pieces {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        self.0.blocking_send(Bytes::copy_from_slice(bytes)).map_err(|_| Error::from(std::io::ErrorKind::BrokenPipe))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

/// What the other side sends, as it arrives.
pub struct Arriving {
    pieces: mpsc::Receiver<Result<Bytes>>,
    piece: Bytes,
}

impl Read for Arriving {
    fn read(&mut self, into: &mut [u8]) -> Result<usize> {
        while self.piece.is_empty() {
            match self.pieces.blocking_recv() {
                Some(piece) => self.piece = piece?,
                None => return Ok(0),
            }
        }
        let length = into.len().min(self.piece.len());
        self.piece.copy_to_slice(&mut into[..length]);
        Ok(length)
    }
}

/// The name a file or folder keeps on the other side, and whether it is a folder.
pub fn named(path: &Path) -> Result<(String, bool)> {
    let whole = std::fs::canonicalize(path)?;
    let name = whole.file_name().ok_or_else(|| Error::other("a whole disk cannot be copied"))?;
    Ok((name.to_string_lossy().into_owned(), whole.is_dir()))
}

/// Where something called `name` goes: into a folder that is there or that ends with a slash, and otherwise to that very path.
pub fn place(path: &Path, name: &str) -> PathBuf {
    let into = path.is_dir() || path.to_string_lossy().ends_with(['/', std::path::MAIN_SEPARATOR]);
    if into { path.join(name) } else { path.to_owned() }
}

fn archive(path: &Path, name: &str, folder: bool, to: impl Write) -> Result<()> {
    let mut archive = tar::Builder::new(to);
    archive.follow_symlinks(false);
    if folder {
        archive.append_dir_all(".", path)?;
    } else {
        archive.append_file(name, &mut std::fs::File::open(path)?)?;
    }
    archive.finish()
}

/// Sends a file or folder and says that it is complete, or why it is not.
pub async fn pack(path: &Path, to: &mut (impl AsyncWrite + Unpin)) -> Result<()> {
    let path = path.to_owned();
    give(to, move |pieces| {
        let (name, folder) = named(&path)?;
        archive(&path, &name, folder, pieces)
    })
    .await
}

/// Sends everything that is written, and then that it is complete, or why it is not.
pub async fn give(to: &mut (impl AsyncWrite + Unpin), written: impl FnOnce(&mut dyn Write) -> Result<()> + Send + 'static) -> Result<()> {
    let (pieces, mut packed) = mpsc::channel(4);
    let packing = tokio::task::spawn_blocking(move || {
        let mut whole = BufWriter::with_capacity(CHUNK, Pieces(pieces));
        written(&mut whole)?;
        whole.flush()
    });
    while let Some(piece) = packed.recv().await {
        send(to, &Frame::Data(piece)).await?;
    }
    let done = packing.await.map_err(Error::other)?;
    let last = done.as_ref().map_or_else(|err| Frame::Problem(err.to_string()), |()| Frame::Finished);
    send(to, &last).await?;
    done
}

fn write(archived: Arriving, target: &Path, folder: bool) -> Result<()> {
    let mut archive = tar::Archive::new(archived);
    let finish = |archive: tar::Archive<Arriving>| std::io::copy(&mut archive.into_inner(), &mut std::io::sink()).map(drop);
    if folder {
        std::fs::create_dir_all(target)?;
        archive.unpack(target)?;
        return finish(archive);
    }
    let parent = target.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let beside = tempfile::Builder::new().prefix(".ap-copy").tempdir_in(parent)?;
    archive.unpack(beside.path())?;
    finish(archive)?;
    let file = std::fs::read_dir(beside.path())?.next().ok_or_else(|| Error::other("no file arrived"))??;
    std::fs::rename(file.path(), target)
}

/// Writes what `pack` sends. A file appears only once it is complete.
pub async fn unpack(from: &mut (impl AsyncRead + Unpin), target: &Path, folder: bool) -> Result<()> {
    let target = target.to_owned();
    take(from, move |arriving| write(arriving, &target, folder)).await
}

/// Reads what `give` sends. An incomplete whole is an error, also for the reader.
pub async fn take(from: &mut (impl AsyncRead + Unpin), read: impl FnOnce(Arriving) -> Result<()> + Send + 'static) -> Result<()> {
    let (pieces, arriving) = mpsc::channel(4);
    let writing = tokio::task::spawn_blocking(move || read(Arriving { pieces: arriving, piece: Bytes::new() }));
    let cut = loop {
        match receive(from).await {
            Ok(Frame::Data(piece)) => {
                if pieces.send(Ok(piece)).await.is_err() {
                    break None;
                }
            }
            Ok(Frame::Finished) => break None,
            Ok(Frame::Problem(why)) => break Some(why),
            Ok(_) | Err(_) => break Some("the connection was lost before everything was copied".to_owned()),
        }
    };
    if cut.is_some() {
        let _ = pieces.send(Err(std::io::ErrorKind::UnexpectedEof.into())).await;
    }
    drop(pieces);
    let written = writing.await.map_err(Error::other)?;
    cut.map_or(written, |why| Err(Error::other(why)))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn copy(from: &Path, to: &Path) -> Result<()> {
        let (name, folder) = named(from)?;
        let (mut one, mut other) = tokio::io::duplex(1 << 16);
        let target = place(to, &name);
        let (packed, unpacked) = tokio::join!(pack(from, &mut one), unpack(&mut other, &target, folder));
        packed.and(unpacked)
    }

    #[tokio::test]
    async fn a_folder_arrives_with_its_files_links_and_modes() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        std::fs::create_dir_all(from.join("deep")).unwrap();
        std::fs::write(from.join("deep/a.txt"), "a").unwrap();
        std::fs::write(from.join("run.sh"), "#!/bin/sh").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(from.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
            std::os::unix::fs::symlink("deep/a.txt", from.join("link")).unwrap();
        }
        let to = dir.path().join("to");
        copy(&from, &to).await.unwrap();
        assert_eq!(std::fs::read_to_string(to.join("deep/a.txt")).unwrap(), "a");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(std::fs::metadata(to.join("run.sh")).unwrap().permissions().mode() & 0o777, 0o755);
            assert_eq!(std::fs::read_link(to.join("link")).unwrap(), Path::new("deep/a.txt"));
        }
        copy(&from, &to).await.unwrap();
        assert!(to.join("from/run.sh").exists(), "into a folder that is there");
    }

    #[tokio::test]
    async fn a_large_file_arrives_whole_and_half_a_file_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("big.bin"), dir.path().join("new/copy.bin"));
        let data: Vec<u8> = (0..3_000_000u32).map(|n| (n % 253) as u8).collect();
        std::fs::write(&from, &data).unwrap();
        copy(&from, &to).await.unwrap();
        assert!(std::fs::read(&to).unwrap() == data);

        let (mut one, mut other) = tokio::io::duplex(1 << 23);
        pack(&from, &mut one).await.unwrap();
        let mut half = tokio::io::AsyncReadExt::take(&mut other, 1_000_000);
        let cut = dir.path().join("cut.bin");
        assert!(unpack(&mut half, &cut, false).await.unwrap_err().to_string().contains("lost"));
        assert!(!cut.exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2, "nothing is left behind");
    }
}
