//! The archive a machine starts from: this worker as the first process, with the libraries it is linked to.

use std::io::{Result, Write};
use std::path::Path;

use autopilot_worker_kit::command::{self, CommandOptions};

const FOLDER: u32 = 0o040_755;
const PROGRAM: u32 = 0o100_755;
const DEVICE: u32 = 0o020_600;
/// What the first process needs before it can mount anything, by its two numbers.
const DEVICES: [(&str, u32, u32); 2] = [("/dev/console", 5, 1), ("/dev/null", 1, 3)];
/// Where the first process looks for its libraries.
pub const LIBRARIES: &str = "/lib";

/// Writes the format that `cpio -H newc` does, which the kernel unpacks into memory.
struct Cpio<W: Write> {
    to: W,
    entries: u32,
}

impl<W: Write> Cpio<W> {
    fn entry(&mut self, path: &str, mode: u32, bytes: &[u8]) -> Result<()> {
        self.numbered(path, mode, (0, 0), bytes)
    }

    fn numbered(&mut self, path: &str, mode: u32, device: (u32, u32), bytes: &[u8]) -> Result<()> {
        self.entries += 1;
        let (name, size) = (path.trim_start_matches('/'), bytes.len());
        let fields = [self.entries, mode, 0, 0, 1, 0, size as u32, 0, 0, device.0, device.1, name.len() as u32 + 1, 0];
        self.to.write_all(b"070701")?;
        for field in fields {
            write!(self.to, "{field:08X}")?;
        }
        self.to.write_all(name.as_bytes())?;
        self.to.write_all(&[0; 4][..padded(110 + name.len() + 1) - 110 - name.len()])?;
        self.to.write_all(bytes)?;
        self.to.write_all(&[0; 4][..padded(size) - size])
    }

    fn folders_above(&mut self, path: &str) -> Result<()> {
        let above: Vec<&Path> = Path::new(path).ancestors().skip(1).filter(|folder| folder.parent().is_some()).collect();
        above.into_iter().rev().try_for_each(|folder| self.entry(&folder.display().to_string(), FOLDER, &[]))
    }
}

fn padded(length: usize) -> usize {
    length.next_multiple_of(4)
}

/// The libraries of a program by the path the archive has them at, and where they are here.
async fn libraries(program: &Path) -> Vec<(String, String)> {
    let listing = CommandOptions { env: vec![("LD_TRACE_LOADED_OBJECTS".into(), "1".into())], ..Default::default() };
    linked(&command::output(&program.display().to_string(), &[] as &[&str], listing).await.stdout)
}

fn linked(listed: &str) -> Vec<(String, String)> {
    let read = |line: &str| {
        let line = line.trim().rsplit_once(" (0x")?.0;
        match line.split_once(" => ") {
            Some((name, path)) => Some((format!("{LIBRARIES}/{name}"), path.to_owned())),
            None => line.starts_with('/').then(|| (line.to_owned(), line.to_owned())),
        }
    };
    listed.lines().filter_map(read).collect()
}

pub async fn write(program: &Path, to: impl Write) -> Result<()> {
    let mut archive = Cpio { to, entries: 0 };
    for folder in ["/dev", "/proc", "/sys", "/disk"] {
        archive.entry(folder, FOLDER, &[])?;
    }
    for (path, major, minor) in DEVICES {
        archive.numbered(path, DEVICE, (major, minor), &[])?;
    }
    archive.entry("/init", PROGRAM, &std::fs::read(program)?)?;
    for (path, here) in libraries(program).await {
        archive.folders_above(&path)?;
        archive.entry(&path, PROGRAM, &std::fs::read(here)?)?;
    }
    archive.entry("TRAILER!!!", 0, &[])?;
    archive.to.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_comes_with_the_libraries_it_names() {
        let listed = "\tlinux-vdso.so.1 (0x00007ffd)\n\tlibgcc_s.so.1 => /usr/lib/libgcc_s-14.so.1 (0x00007f1)\n\t/lib64/ld-linux-x86-64.so.2 (0x00007f2)\n\tlibgone.so => not found\n";
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(linked(listed), [pair("/lib/libgcc_s.so.1", "/usr/lib/libgcc_s-14.so.1"), pair("/lib64/ld-linux-x86-64.so.2", "/lib64/ld-linux-x86-64.so.2")]);
    }

    #[test]
    fn every_entry_starts_at_a_multiple_of_four() {
        let mut archive = Cpio { to: Vec::new(), entries: 0 };
        archive.folders_above("/lib64/a/b.so").unwrap();
        archive.entry("/init", PROGRAM, b"hello").unwrap();
        archive.entry("TRAILER!!!", 0, &[]).unwrap();
        let text = String::from_utf8_lossy(&archive.to).into_owned();
        let starts: Vec<usize> = text.match_indices("070701").map(|(at, _)| at).collect();
        assert_eq!(starts.len(), 4);
        assert!(starts.iter().all(|at| at % 4 == 0) && archive.to.len() % 4 == 0, "{starts:?}");
        assert!(text.contains("lib64\0") && text.contains("lib64/a\0") && text.contains("init\0") && text.contains("hello\0\0\0"));
    }
}
