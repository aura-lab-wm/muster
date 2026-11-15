//! Per-session transcripts: the masked, normalized events of every session, kept at
//! `<aura home>/sessions/<uuid>/events.jsonl` so a finished session can be read after aura (or
//! the web server) restarts.
//!
//! The events are the ones the engine already emits (every text field has passed
//! [`Event::sanitized`], secrets masked); nothing is stored that a live viewer would not see.
//! Unix: the directories are 0700 and the file 0600, nothing is followed through a symlink, the
//! session id must be a canonical UUID before a path is built from it, and a file stops growing
//! at [`MAX_BYTES`] (one `{"type":"log_truncated"}` marker is written, then nothing more).
//!
//! Writing never blocks the caller: rows go over a channel to one writer thread per session,
//! which opens the file on the first row.

use crate::event::Event;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

/// A file stops growing here (the same bound as the in-memory log of a live session).
pub const MAX_BYTES: u64 = 64 << 20;

/// The marker line written once when the cap is reached.
pub const TRUNCATED_LINE: &str = r#"{"type":"log_truncated"}"#;

/// A canonical session id: 36 characters, lowercase hex in 8-4-4-4-12 groups. Anything else (a
/// path separator, `..`, upper case, a NUL) is refused before a path is built from it.
pub fn is_session_id(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => matches!(c, b'0'..=b'9' | b'a'..=b'f'),
        })
}

/// `<home>/sessions/<id>`; `None` when `id` is not a session id.
pub fn dir_of(home: &Path, id: &str) -> Option<PathBuf> {
    is_session_id(id).then(|| home.join("sessions").join(id))
}

/// `<home>/sessions/<id>/events.jsonl`; `None` when `id` is not a session id.
pub fn path_of(home: &Path, id: &str) -> Option<PathBuf> {
    dir_of(home, id).map(|d| d.join("events.jsonl"))
}

/// A directory that exists, is a real directory (not a symlink) and is private (Unix 0700).
fn ensure_private_dir(d: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(d) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{} is not a plain directory", d.display()),
            ))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            crate::fsx::create_private_dir_all(d)?
        }
        Err(e) => return Err(e),
    }
    // Re-check after the create: a symlink raced in between is refused, not followed.
    if !std::fs::symlink_metadata(d)?.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is not a plain directory", d.display()),
        ));
    }
    crate::fsx::set_private_dir(d)
}

/// Open options that refuse a symlink as the final component (Unix `O_NOFOLLOW`).
fn nofollow(o: &mut std::fs::OpenOptions) {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(o, libc::O_NOFOLLOW);
    #[cfg(not(unix))]
    let _ = o;
}

fn open_for_append(home: &Path, id: &str) -> std::io::Result<(std::fs::File, u64)> {
    let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a session id");
    let dir = dir_of(home, id).ok_or_else(invalid)?;
    ensure_private_dir(&home.join("sessions"))?;
    ensure_private_dir(&dir)?;
    let mut o = crate::fsx::private_open_options();
    o.create(true).append(true);
    nofollow(&mut o);
    let f = o.open(dir.join("events.jsonl"))?;
    let meta = f.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "events.jsonl is not a regular file",
        ));
    }
    crate::fsx::ensure_private_file(&f)?;
    // A file that already ends with the marker is full; the cap counts as reached.
    let len = if ends_with_marker(&dir.join("events.jsonl"), meta.len()) {
        u64::MAX
    } else {
        meta.len()
    };
    Ok((f, len))
}

fn ends_with_marker(p: &Path, len: u64) -> bool {
    use std::io::{Seek, SeekFrom};
    let n = TRUNCATED_LINE.len() as u64 + 1;
    if len < n {
        return false;
    }
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    nofollow(&mut o);
    let Ok(mut f) = o.open(p) else { return false };
    let mut b = vec![0u8; n as usize];
    f.seek(SeekFrom::Start(len - n)).is_ok()
        && f.read_exact(&mut b).is_ok()
        && b == format!("{TRUNCATED_LINE}\n").as_bytes()
}

struct Writer {
    home: PathBuf,
    id: String,
    cap: u64,
}

impl Writer {
    fn run(self, rx: std::sync::mpsc::Receiver<String>) {
        let mut out: Option<(std::io::BufWriter<std::fs::File>, u64)> = None;
        let mut dead = false;
        while let Ok(first) = rx.recv() {
            let mut batch = vec![first];
            while let Ok(more) = rx.try_recv() {
                batch.push(more);
            }
            if dead {
                continue;
            }
            if out.is_none() {
                match open_for_append(&self.home, &self.id) {
                    Ok((f, len)) => out = Some((std::io::BufWriter::new(f), len)),
                    Err(_) => {
                        dead = true;
                        continue;
                    }
                }
            }
            let Some((w, bytes)) = out.as_mut() else {
                continue;
            };
            for line in batch {
                let n = line.len() as u64 + 1;
                if *bytes >= self.cap {
                    break;
                }
                if *bytes + n > self.cap {
                    let _ = writeln!(w, "{TRUNCATED_LINE}");
                    *bytes = self.cap;
                    break;
                }
                if writeln!(w, "{line}").is_err() {
                    dead = true;
                    break;
                }
                *bytes += n;
            }
            let _ = w.flush();
        }
        if let Some((w, _)) = out.as_mut() {
            let _ = w.flush();
        }
    }
}

struct Inner {
    tx: Mutex<Option<(Sender<String>, u64)>>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

/// The write side. Cloning shares one writer (and one sequence counter); [`Transcript::finish`]
/// waits until every queued row is on disk.
#[derive(Clone)]
pub struct Transcript(Arc<Inner>);

impl Transcript {
    /// A writer for `id` under `home`; `None` when `id` is not a session id. The file is opened
    /// when the first row arrives.
    pub fn open(home: &Path, id: &str) -> Option<Transcript> {
        Transcript::open_capped(home, id, MAX_BYTES)
    }

    pub fn open_capped(home: &Path, id: &str, cap: u64) -> Option<Transcript> {
        if !is_session_id(id) {
            return None;
        }
        let (tx, rx) = channel();
        let w = Writer {
            home: home.to_path_buf(),
            id: id.to_string(),
            cap,
        };
        let th = std::thread::Builder::new()
            .name("aura-transcript".into())
            .spawn(move || w.run(rx))
            .ok()?;
        Some(Transcript(Arc::new(Inner {
            tx: Mutex::new(Some((tx, 0))),
            thread: Mutex::new(Some(th)),
        })))
    }

    /// Queue one event; its row carries the next `seq` (1, 2, ...). Never blocks on the disk.
    pub fn append(&self, e: &Event) {
        let mut g = self.0.tx.lock().unwrap_or_else(|x| x.into_inner());
        let Some((tx, seq)) = g.as_mut() else { return };
        *seq += 1;
        let mut row = serde_json::to_value(e).unwrap_or_else(|_| json!({}));
        if let Some(o) = row.as_object_mut() {
            o.insert("seq".into(), json!(*seq));
        }
        let _ = tx.send(row.to_string());
    }

    /// Stop accepting rows and wait for the writer to drain what is queued.
    pub fn finish(&self) {
        self.0.tx.lock().unwrap_or_else(|x| x.into_inner()).take();
        let th = self
            .0
            .thread
            .lock()
            .unwrap_or_else(|x| x.into_inner())
            .take();
        if let Some(th) = th {
            let _ = th.join();
        }
    }
}

/// A page of a stored transcript.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub events: Vec<Value>,
    /// The `seq` of the last row returned (or `since` when there is none).
    pub next: u64,
    /// The file hit its size cap (it ends with the `log_truncated` marker).
    pub truncated: bool,
}

fn open_for_read(home: &Path, id: &str) -> Option<std::fs::File> {
    let p = path_of(home, id)?;
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    nofollow(&mut o);
    let f = o.open(p).ok()?;
    f.metadata().ok()?.is_file().then_some(f)
}

/// Whether a transcript file exists for `id`.
pub fn exists(home: &Path, id: &str) -> bool {
    open_for_read(home, id).is_some()
}

/// Up to `limit` rows with `seq > since`, in order. `None` = no transcript was recorded.
/// Unreadable lines (a torn last line) are skipped; rows without a `seq` are numbered by position.
pub fn read(home: &Path, id: &str, since: u64, limit: usize) -> Option<Page> {
    let f = open_for_read(home, id)?;
    let mut r = BufReader::new(f.take(MAX_BYTES + 4096));
    let (mut events, mut seq, mut truncated) = (Vec::new(), 0u64, false);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match r.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let Ok(mut row) = serde_json::from_slice::<Value>(&buf) else {
            continue;
        };
        seq = row["seq"].as_u64().unwrap_or(seq + 1);
        if row["type"] == "log_truncated" {
            truncated = true;
        }
        if seq <= since {
            continue;
        }
        if events.len() >= limit {
            break;
        }
        if let Some(o) = row.as_object_mut() {
            o.insert("seq".into(), json!(seq));
        }
        events.push(row);
    }
    let next = events
        .last()
        .and_then(|e| e["seq"].as_u64())
        .unwrap_or(since);
    Some(Page {
        events,
        next,
        truncated,
    })
}

/// The text of the first prompt (already masked), for a one-line title; reads only the head of
/// the file.
pub fn first_prompt(home: &Path, id: &str) -> Option<String> {
    let f = open_for_read(home, id)?;
    let r = BufReader::new(f.take(256 << 10));
    for line in r.split(b'\n').take(200).map_while(Result::ok) {
        if let Ok(v) = serde_json::from_slice::<Value>(&line) {
            if v["type"] == "user_prompt" {
                return v["text"].as_str().map(str::to_string);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Body, Role};

    const ID: &str = "0b5f6a2e-1c4d-4e8f-9a7b-3d2c1e0f9a8b";

    fn chunk(text: &str) -> Event {
        Event::new(
            ID,
            1,
            Body::Chunk {
                role: Role::Agent,
                text: text.into(),
            },
        )
    }

    #[test]
    fn only_canonical_session_ids_make_a_path() {
        assert!(is_session_id(ID));
        for bad in [
            "",
            "..",
            "../../etc/passwd",
            "0B5F6A2E-1C4D-4E8F-9A7B-3D2C1E0F9A8B",
            "0b5f6a2e-1c4d-4e8f-9a7b-3d2c1e0f9a8",
            "0b5f6a2e-1c4d-4e8f-9a7b-3d2c1e0f9a8b/..",
            "0b5f6a2e-1c4d-4e8f-9a7b-3d2c1e0f9a8\0",
            "0b5f6a2e_1c4d_4e8f_9a7b_3d2c1e0f9a8b",
        ] {
            assert!(!is_session_id(bad), "{bad:?}");
            assert!(path_of(Path::new("/h"), bad).is_none(), "{bad:?}");
        }
        assert!(Transcript::open(Path::new("/h"), "../x").is_none());
        assert!(read(Path::new("/h"), "../../etc/passwd", 0, 10).is_none());
    }

    #[test]
    fn rows_are_numbered_paged_and_private() {
        let home = tempfile::tempdir().unwrap();
        let t = Transcript::open(home.path(), ID).unwrap();
        for i in 0..5 {
            t.append(&chunk(&format!("part {i}")));
        }
        t.finish();
        let p = read(home.path(), ID, 0, 100).unwrap();
        assert_eq!(p.events.len(), 5);
        assert_eq!(p.events[0]["seq"], 1);
        assert_eq!(p.events[4]["text"], "part 4");
        assert_eq!(p.next, 5);
        assert!(!p.truncated);
        let p = read(home.path(), ID, 2, 2).unwrap();
        assert_eq!(
            p.events
                .iter()
                .map(|e| e["seq"].clone())
                .collect::<Vec<_>>(),
            vec![json!(3), json!(4)]
        );
        assert_eq!(p.next, 4);
        let p = read(home.path(), ID, 5, 10).unwrap();
        assert!(p.events.is_empty());
        assert_eq!(p.next, 5);
        assert!(read(home.path(), "11111111-1111-4111-8111-111111111111", 0, 10).is_none());
        #[cfg(unix)]
        {
            assert_eq!(
                crate::fsx::mode_bits(&home.path().join("sessions")),
                Some(0o700)
            );
            assert_eq!(
                crate::fsx::mode_bits(&dir_of(home.path(), ID).unwrap()),
                Some(0o700)
            );
            assert_eq!(
                crate::fsx::mode_bits(&path_of(home.path(), ID).unwrap()),
                Some(0o600)
            );
        }
    }

    #[test]
    fn a_file_stops_at_the_cap_with_one_marker() {
        let home = tempfile::tempdir().unwrap();
        let one = chunk("x").to_line().len() as u64 + 20;
        let t = Transcript::open_capped(home.path(), ID, one * 3).unwrap();
        for _ in 0..50 {
            t.append(&chunk("x"));
        }
        t.finish();
        let raw = std::fs::read_to_string(path_of(home.path(), ID).unwrap()).unwrap();
        assert!(
            raw.len() as u64 <= one * 3 + TRUNCATED_LINE.len() as u64 + 2,
            "{}",
            raw.len()
        );
        assert_eq!(raw.matches("log_truncated").count(), 1, "{raw}");
        assert!(raw.trim_end().ends_with(TRUNCATED_LINE));
        let p = read(home.path(), ID, 0, 100).unwrap();
        assert!(p.truncated);
        assert!(p.events.len() < 50);
        // reopening a capped file adds nothing
        let t = Transcript::open_capped(home.path(), ID, one * 3).unwrap();
        t.append(&chunk("late"));
        t.finish();
        let raw2 = std::fs::read_to_string(path_of(home.path(), ID).unwrap()).unwrap();
        assert_eq!(raw, raw2);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_is_never_followed() {
        use std::os::unix::fs::symlink;
        let home = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        // the session directory is a symlink to somewhere else
        std::fs::create_dir_all(home.path().join("sessions")).unwrap();
        symlink(elsewhere.path(), dir_of(home.path(), ID).unwrap()).unwrap();
        let t = Transcript::open(home.path(), ID).unwrap();
        t.append(&chunk("secret"));
        t.finish();
        assert!(std::fs::read_dir(elsewhere.path())
            .unwrap()
            .next()
            .is_none());
        assert!(read(home.path(), ID, 0, 10).is_none());
        // the file itself is a symlink to a victim
        let home2 = tempfile::tempdir().unwrap();
        let victim = elsewhere.path().join("victim");
        std::fs::write(&victim, "keep").unwrap();
        let d = dir_of(home2.path(), ID).unwrap();
        std::fs::create_dir_all(&d).unwrap();
        symlink(&victim, d.join("events.jsonl")).unwrap();
        let t = Transcript::open(home2.path(), ID).unwrap();
        t.append(&chunk("secret"));
        t.finish();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
        assert!(read(home2.path(), ID, 0, 10).is_none());
    }

    #[test]
    fn the_first_prompt_is_found_in_the_head() {
        let home = tempfile::tempdir().unwrap();
        let t = Transcript::open(home.path(), ID).unwrap();
        t.append(&chunk("hi"));
        t.append(&Event::new(
            ID,
            2,
            Body::UserPrompt {
                text: "fix the build".into(),
                steer: false,
            },
        ));
        t.finish();
        assert_eq!(
            first_prompt(home.path(), ID).as_deref(),
            Some("fix the build")
        );
    }
}
