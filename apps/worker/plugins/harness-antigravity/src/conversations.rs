use std::path::{Path, PathBuf};

use anyhow::Context;
use autopilot_worker_kit::sessions::{percent_encoded, write_below, SessionFile};
use rusqlite::{params, Connection, OpenFlags};

pub fn file(session_id: &str) -> String {
    format!("{session_id}.db")
}

fn open(path: &Path) -> rusqlite::Result<Connection> {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
}

/// One whole file, also while Antigravity still has the conversation open.
pub fn export(dir: &Path, scratch: &Path, session_id: &str) -> anyhow::Result<Vec<SessionFile>> {
    let path = dir.join(file(session_id));
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let copy = scratch.join(file(session_id));
    let _ = std::fs::remove_file(&copy);
    open(&path)?.execute("vacuum into ?1", [copy.display().to_string()]).context("could not copy the Antigravity conversation")?;
    let bytes = std::fs::read(&copy);
    let _ = std::fs::remove_file(&copy);
    Ok(vec![SessionFile { path: file(session_id), bytes: bytes? }])
}

/// A conversation runs its commands in the folder its database names, whatever folder it is resumed from.
pub fn import(dir: &Path, scratch: &Path, session_id: &str, checkout: &Path, files: &[SessionFile]) -> anyhow::Result<bool> {
    let [only] = files else { return Ok(false) };
    if only.path != file(session_id) {
        return Ok(false);
    }
    write_below(scratch, files)?;
    let copy = scratch.join(&only.path);
    let moved = move_workspace(&copy, &file_uri(checkout));
    if matches!(moved, Ok(true)) {
        std::fs::create_dir_all(dir)?;
        for stale in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(dir.join(format!("{}{stale}", only.path)));
        }
        std::fs::copy(&copy, dir.join(&only.path))?;
    }
    let _ = std::fs::remove_file(&copy);
    moved
}

fn move_workspace(database: &Path, to: &str) -> anyhow::Result<bool> {
    let mut database = open(database)?;
    let change = database.transaction()?;
    let records: Vec<(String, Vec<u8>)> =
        change.prepare("select id, data from trajectory_metadata_blob")?.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<_, _>>()?;
    let mut moved = false;
    for (id, data) in records {
        let Some(from) = workspace(&data) else { continue };
        let Some(data) = replace_uri(&data, &from, to) else { continue };
        change.execute("update trajectory_metadata_blob set data = ?1 where id = ?2", params![data, id])?;
        moved = true;
    }
    change.commit()?;
    Ok(moved)
}

fn file_uri(path: &Path) -> String {
    let path = path.display().to_string();
    let path = path.trim_start_matches(r"\\?\").replace('\\', "/");
    format!("file:///{}", percent_encoded(path.trim_start_matches('/'), b"/:"))
}

enum Field<'a> {
    Plain(&'a [u8]),
    Bytes { key: u64, value: &'a [u8] },
}

fn varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let (first, rest) = bytes.split_first()?;
        *bytes = rest;
        value |= u64::from(first & 0x7f) << shift;
        if first & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value > 0x7f {
        out.push((value & 0x7f) as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// The fields of a protobuf message; none when the bytes are not one.
fn fields(message: &[u8]) -> Option<Vec<Field<'_>>> {
    let mut rest = message;
    let mut fields = Vec::new();
    while !rest.is_empty() {
        let start = rest;
        let key = varint(&mut rest)?;
        let size = match key & 7 {
            _ if key >> 3 == 0 => return None,
            0 => varint(&mut rest).map(|_| 0)?,
            1 => 8,
            5 => 4,
            2 => varint(&mut rest)?,
            _ => return None,
        };
        let (value, after) = rest.split_at_checked(usize::try_from(size).ok()?)?;
        rest = after;
        fields.push(if key & 7 == 2 { Field::Bytes { key, value } } else { Field::Plain(&start[..start.len() - rest.len()]) });
    }
    Some(fields)
}

fn first_field(message: &[u8]) -> Option<&[u8]> {
    fields(message)?.into_iter().find_map(|field| match field {
        Field::Bytes { key, value } if key >> 3 == 1 => Some(value),
        _ => None,
    })
}

fn workspace(record: &[u8]) -> Option<String> {
    let uri = std::str::from_utf8(first_field(first_field(record)?)?).ok()?;
    uri.starts_with("file:///").then(|| uri.to_owned())
}

/// The message with this URI, and those below it, under another one.
fn replace_uri(message: &[u8], from: &str, to: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(message.len());
    for field in fields(message)? {
        let (key, value) = match field {
            Field::Plain(bytes) => {
                out.extend_from_slice(bytes);
                continue;
            }
            Field::Bytes { key, value } => (key, value),
        };
        let below = value.strip_prefix(from.as_bytes()).filter(|rest| rest.is_empty() || rest.starts_with(b"/"));
        let value = match below {
            Some(rest) => [to.as_bytes(), rest].concat(),
            None if value.windows(from.len()).any(|part| part == from.as_bytes()) => replace_uri(value, from, to).unwrap_or_else(|| value.to_vec()),
            None => value.to_vec(),
        };
        put_varint(&mut out, key);
        put_varint(&mut out, value.len() as u64);
        out.extend(value);
    }
    Some(out)
}

/// Where Antigravity keeps its conversations, whichever account is signed in.
pub fn dir() -> PathBuf {
    autopilot_worker_kit::paths::home_dir().join(".gemini").join("antigravity-cli").join("conversations")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(parts: &[(u64, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (number, value) in parts {
            put_varint(&mut out, number << 3 | 2);
            put_varint(&mut out, value.len() as u64);
            out.extend_from_slice(value);
        }
        out
    }

    fn record(folder: &str) -> Vec<u8> {
        let uri = format!("file://{folder}");
        let place = message(&[(1, uri.as_bytes()), (2, uri.as_bytes()), (3, b"")]);
        let mut record = message(&[(1, &place), (3, b"3ec2d593-7e7f"), (7, uri.as_bytes()), (9, format!("{uri}/src").as_bytes()), (10, format!("{uri}b").as_bytes())]);
        record.extend([2 << 3, 0xbb, 0x80, 0x01, 6 << 3 | 5, 1, 2, 3, 4]);
        record
    }

    fn conversation(dir: &Path, folder: &str) {
        let database = Connection::open(dir.join(file("c-1"))).unwrap();
        database.execute_batch("pragma journal_mode = wal; create table trajectory_metadata_blob (id text primary key, data blob); create table steps (idx integer, payload text); insert into steps values (0, 'marmalade');").unwrap();
        database.execute("insert into trajectory_metadata_blob values ('main', ?1)", [record(folder)]).unwrap();
        std::mem::forget(database);
    }

    #[test]
    fn a_moved_conversation_works_in_the_new_checkout() {
        let (old, new, scratch) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        conversation(old.path(), "/old/checkout");
        let files = export(old.path(), scratch.path(), "c-1").unwrap();
        assert_eq!(files.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), ["c-1.db"]);
        assert!(export(old.path(), scratch.path(), "c-2").unwrap().is_empty());

        let checkout = Path::new("/Users/me/Application Support/a much longer place/checkout");
        assert!(import(&new.path().join("conversations"), scratch.path(), "c-1", checkout, &files).unwrap());
        let moved = open(&new.path().join("conversations/c-1.db")).unwrap();
        let data: Vec<u8> = moved.query_row("select data from trajectory_metadata_blob", [], |row| row.get(0)).unwrap();
        let expected = record("/Users/me/Application%20Support/a%20much%20longer%20place/checkout");
        let (kept, other) = (b"file:///old/checkoutb".as_slice(), b"file:///Users/me/Application%20Support/a%20much%20longer%20place/checkoutb".as_slice());
        assert!(data.windows(kept.len()).any(|part| part == kept), "a folder that only starts the same stays");
        assert_eq!(replace_uri(&expected, std::str::from_utf8(other).unwrap(), "file:///old/checkoutb").unwrap(), data);
        assert_eq!(moved.query_row("select payload from steps", [], |row| row.get::<_, String>(0)).unwrap(), "marmalade");

        assert!(!import(new.path(), scratch.path(), "c-2", checkout, &files).unwrap(), "another conversation's file");
        assert_eq!(std::fs::read_dir(scratch.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_conversation_that_names_no_folder_is_not_taken_over() {
        let (dir, scratch) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        conversation(dir.path(), "/old");
        Connection::open(dir.path().join("c-1.db")).unwrap().execute("update trajectory_metadata_blob set data = x'0801'", []).unwrap();
        let files = export(dir.path(), scratch.path(), "c-1").unwrap();
        assert!(!import(&dir.path().join("new"), scratch.path(), "c-1", Path::new("/new"), &files).unwrap());
        assert!(!dir.path().join("new").exists());
    }

    #[test]
    fn a_checkout_becomes_a_uri() {
        assert_eq!(file_uri(Path::new("/home/a b/é")), "file:///home/a%20b/%C3%A9");
        assert_eq!(file_uri(Path::new(r"\\?\C:\work\app")), "file:///C:/work/app");
    }
}
