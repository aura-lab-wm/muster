//! Per-session transcripts: the masked, normalized events of every session, kept at
//! `<muster home>/sessions/<uuid>/events.jsonl` so a finished session can be read after muster (or
//! the web server) restarts.
//!
//! The events are the ones the engine already emits (every text field has passed
//! [`Event::sanitized`], secrets masked); nothing is stored that a live viewer would not see.
//! Unix: the directories are 0700 and the file 0600. On every platform nothing is followed through
//! a symlink, junction or reparse point (directories are opened one by one relative to the one
//! above, see `open_in_home`), the session id must be a canonical UUID before a path is built from
//! it, and a file stops growing at [`MAX_BYTES`] (one `{"type":"log_truncated"}` marker is
//! written, then nothing more).
//!
//! Writing never blocks the caller: rows go through a bounded queue to one writer thread per
//! session, which opens the file on the first row.

use crate::event::Event;
use crate::snapshot::fsops::{self, Open};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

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

/// Open `events.jsonl` of `id`. Every directory on the way (`sessions`, `<id>`) is opened
/// relative to the one above without following a symlink, junction or reparse point and held
/// while the file is opened (the step-2 snapshot file operations, `fsops`), so the file is the one
/// in `<home>/sessions/<id>` and nowhere else. The file itself is opened without following a link
/// and without blocking (a FIFO is refused, not waited for) and must be a regular file.
fn open_in_home(home: &Path, id: &str, how: Open) -> std::io::Result<Option<std::fs::File>> {
    let invalid = |m: String| std::io::Error::new(std::io::ErrorKind::InvalidInput, m);
    if !is_session_id(id) {
        return Err(invalid("not a session id".into()));
    }
    let create = how == Open::Append;
    if create {
        crate::fsx::create_private_dir_all(home)?;
    }
    let chain = fsops::open_chain(home, &["sessions", id], create)
        .map_err(|e| invalid(format!("{e:#}")))?;
    let Some(chain) = chain else { return Ok(None) };
    chain.open_file("events.jsonl", how).map(Some)
}

fn open_for_append(home: &Path, id: &str) -> std::io::Result<(std::fs::File, u64)> {
    let f = open_in_home(home, id, Open::Append)?.ok_or(std::io::ErrorKind::NotFound)?;
    crate::fsx::ensure_private_file(&f)?;
    let len = f.metadata()?.len();
    // A file that already ends with the marker is full; the cap counts as reached.
    let len = if ends_with_marker(&f, len) {
        u64::MAX
    } else {
        len
    };
    Ok((f, len))
}

fn ends_with_marker(f: &std::fs::File, len: u64) -> bool {
    use std::io::{Seek, SeekFrom};
    let n = TRUNCATED_LINE.len() as u64 + 1;
    if len < n {
        return false;
    }
    let mut b = vec![0u8; n as usize];
    let mut f = f;
    f.seek(SeekFrom::Start(len - n)).is_ok()
        && f.read_exact(&mut b).is_ok()
        && b == format!("{TRUNCATED_LINE}\n").as_bytes()
}

/// Bytes of serialized rows that may wait for the writer; a row that does not fit is dropped
/// (counted, and marked in the file by one `log_gap` row) rather than queued.
pub const MAX_QUEUE_BYTES: usize = 8 << 20;
/// Bytes the writer takes off the queue per write.
pub const MAX_BATCH_BYTES: usize = 1 << 20;

#[derive(Default)]
struct Queue {
    rows: VecDeque<String>,
    bytes: usize,
    seq: u64,
    /// Rows refused because the queue was full, not yet marked in the file.
    dropped: u64,
    closed: bool,
    /// The file is full or cannot be written: nothing more is accepted.
    stopped: bool,
    writing: bool,
    failure: Option<&'static str>,
    /// Test hook: the writer waits while this is set.
    paused: bool,
}

struct Shared {
    q: Mutex<Queue>,
    cv: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.q.lock().unwrap_or_else(|x| x.into_inner())
    }

    /// The writer stops for good: what is queued is dropped and producers stop enqueueing.
    fn stop(&self, reason: &'static str) {
        let mut q = self.lock();
        q.stopped = true;
        q.failure = Some(reason);
        q.writing = false;
        self.cv.notify_all();
        q.rows.clear();
        q.bytes = 0;
    }
}

struct Writer {
    home: PathBuf,
    id: String,
    cap: u64,
    sh: Arc<Shared>,
}

impl Writer {
    fn run(self) {
        let mut out: Option<(std::io::BufWriter<std::fs::File>, u64)> = None;
        loop {
            let batch = {
                let mut q = self.sh.lock();
                while (q.rows.is_empty() || q.paused) && !q.closed {
                    q = self.sh.cv.wait(q).unwrap_or_else(|x| x.into_inner());
                }
                if q.rows.is_empty() {
                    break;
                }
                let mut batch = Vec::new();
                let mut size = 0usize;
                while let Some(r) = q.rows.front() {
                    if !batch.is_empty() && size + r.len() > MAX_BATCH_BYTES {
                        break;
                    }
                    size += r.len() + 1;
                    q.bytes = q.bytes.saturating_sub(r.len() + 1);
                    batch.extend(q.rows.pop_front());
                }
                q.writing = true;
                batch
            };
            if out.is_none() {
                match open_for_append(&self.home, &self.id) {
                    Ok((f, len)) => out = Some((std::io::BufWriter::new(f), len)),
                    Err(_) => {
                        self.sh.stop("The transcript could not be opened. Check the state directory’s permissions and free space.");
                        break;
                    }
                }
            }
            let Some((w, bytes)) = out.as_mut() else {
                continue;
            };
            let mut stop = None;
            for line in batch {
                let n = line.len() as u64 + 1;
                if *bytes >= self.cap {
                    stop = Some("The saved transcript reached its size limit. Later events are available only in the live session.");
                    break;
                }
                if *bytes + n > self.cap {
                    let _ = writeln!(w, "{TRUNCATED_LINE}");
                    *bytes = self.cap;
                    stop = Some("The saved transcript reached its size limit. Later events are available only in the live session.");
                    break;
                }
                if writeln!(w, "{line}").is_err() {
                    stop = Some("The transcript write failed. Check the state directory’s permissions and free space.");
                    break;
                }
                *bytes += n;
            }
            if w.flush().is_err() {
                stop = Some("The transcript write failed. Check the state directory’s permissions and free space.");
            }
            if let Some(reason) = stop {
                self.sh.stop(reason);
                break;
            }
            self.sh.lock().writing = false;
            self.sh.cv.notify_all();
        }
        if let Some((w, _)) = out.as_mut() {
            let _ = w.flush();
        }
    }
}

struct Inner {
    sh: Arc<Shared>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

/// The write side. Cloning shares one writer; [`Transcript::finish`] waits until every queued
/// row is on disk.
///
/// Memory is bounded: at most [`MAX_QUEUE_BYTES`] of rows wait for the disk, the writer takes at
/// most [`MAX_BATCH_BYTES`] at a time, and once the file is full or unwritable the queue is
/// emptied and nothing more is accepted.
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
        let sh = Arc::new(Shared {
            q: Mutex::new(Queue::default()),
            cv: Condvar::new(),
        });
        let w = Writer {
            home: home.to_path_buf(),
            id: id.to_string(),
            cap,
            sh: sh.clone(),
        };
        let th = std::thread::Builder::new()
            .name("muster-transcript".into())
            .spawn(move || w.run())
            .ok()?;
        Some(Transcript(Arc::new(Inner {
            sh,
            thread: Mutex::new(Some(th)),
        })))
    }

    /// Queue one event. Its row carries the event's own `seq` (the session stream's number) or,
    /// for an event that has none, the next number after the previous row. Never blocks on the
    /// disk; a row that finds the queue full is dropped and counted.
    pub fn append(&self, e: &Event) {
        let mut q = self.0.sh.lock();
        if q.closed || q.stopped {
            return;
        }
        q.seq = if e.seq != 0 { e.seq } else { q.seq + 1 };
        let mut row = serde_json::to_value(e).unwrap_or_else(|_| json!({}));
        if let Some(o) = row.as_object_mut() {
            o.insert("seq".into(), json!(q.seq));
        }
        let row = row.to_string();
        let size = row.len() + 1;
        if q.bytes + size > MAX_QUEUE_BYTES {
            q.dropped += 1;
            return;
        }
        if q.dropped > 0 {
            let gap = json!({"type": "log_gap", "dropped": q.dropped}).to_string();
            q.bytes += gap.len() + 1;
            q.rows.push_back(gap);
            q.dropped = 0;
        }
        q.bytes += size;
        q.rows.push_back(row);
        drop(q);
        self.0.sh.cv.notify_one();
    }

    /// Bytes of rows waiting for the disk.
    pub fn queued_bytes(&self) -> usize {
        self.0.sh.lock().bytes
    }

    /// Whether the file is full or unwritable (nothing more is accepted).
    pub fn failure(&self) -> Option<&'static str> {
        self.0.sh.lock().failure
    }

    pub fn is_stopped(&self) -> bool {
        self.0.sh.lock().stopped
    }

    /// Hold the writer back (true) or let it go (false). For tests of a stalled disk.
    #[doc(hidden)]
    pub fn pause_writer(&self, on: bool) {
        self.0.sh.lock().paused = on;
        self.0.sh.cv.notify_all();
    }

    /// Observe final write failures before storing the launch outcome. Keep the writer
    /// available to record a subsequent ledger warning.
    pub fn flush_pending(&self) {
        let mut q = self.0.sh.lock();
        while !q.stopped && (q.writing || !q.rows.is_empty()) {
            q = self.0.sh.cv.wait(q).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Stop accepting rows and wait for the writer to drain what is queued.
    pub fn finish(&self) {
        {
            let mut q = self.0.sh.lock();
            if q.dropped > 0 && !q.stopped {
                let gap = json!({"type": "log_gap", "dropped": q.dropped}).to_string();
                q.bytes += gap.len() + 1;
                q.rows.push_back(gap);
                q.dropped = 0;
            }
            q.closed = true;
            q.paused = false;
        }
        self.0.sh.cv.notify_all();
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
    open_in_home(home, id, Open::Read).ok().flatten()
}

/// Metadata of the transcript opened with the same path checks as a replay.
pub fn metadata(home: &Path, id: &str) -> Option<std::fs::Metadata> {
    open_for_read(home, id)?.metadata().ok()
}

/// When the transcript of `id` was last written: the time of its last event. `None` = no
/// transcript.
pub fn modified(home: &Path, id: &str) -> Option<std::time::SystemTime> {
    metadata(home, id)?.modified().ok()
}

/// Whether a transcript file exists for `id`.
pub fn exists(home: &Path, id: &str) -> bool {
    open_for_read(home, id).is_some()
}

/// The lock a running session's process holds, in the session's folder.
pub const LIVE_LOCK: &str = "live.lock";

/// Hold session `id`'s live lock for as long as the returned file is open, so other processes
/// (`muster snapshots prune`) can tell a session that runs from one whose process is gone.
pub fn hold_live(home: &Path, id: &str) -> std::io::Result<std::fs::File> {
    if !is_session_id(id) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a session id",
        ));
    }
    crate::fsx::create_private_dir_all(home)?;
    let chain = fsops::open_chain(home, &["sessions", id], true)
        .map_err(|e| std::io::Error::other(format!("{e:#}")))?
        .ok_or(std::io::ErrorKind::NotFound)?;
    let f = chain.open_file(LIVE_LOCK, Open::Append)?;
    match f.try_lock() {
        Ok(()) => Ok(f),
        Err(std::fs::TryLockError::WouldBlock) => Err(std::io::Error::other(
            "the session is held by another process",
        )),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

/// Whether session `id`'s process still holds its live lock (see [`hold_live`]). `None`: it has
/// none to ask (an older Muster ran it, or its folder is gone).
pub fn live_state(home: &Path, id: &str) -> Option<bool> {
    if !is_session_id(id) {
        return None;
    }
    let chain = fsops::open_chain(home, &["sessions", id], false).ok()??;
    let f = chain.open_file(LIVE_LOCK, Open::Read).ok()?;
    match f.try_lock() {
        Ok(()) => Some(false),
        Err(std::fs::TryLockError::WouldBlock) => Some(true),
        Err(std::fs::TryLockError::Error(_)) => None,
    }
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
        let previous = seq;
        seq = row["seq"].as_u64().unwrap_or_else(|| {
            let step = if row["type"] == "log_gap" {
                row["dropped"].as_u64().unwrap_or(1)
            } else {
                1
            };
            previous.saturating_add(step)
        });
        if row["type"] == "log_gap" {
            let cursor = previous.max(since);
            row["from"] = json!(cursor.saturating_add(1));
            row["to"] = json!(seq);
            row["dropped"] = json!(seq.saturating_sub(cursor));
        }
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

/// Rows that follow byte `offset` of the transcript of `id` (opened as [`read`] opens it), at most
/// `limit`, with the offset to ask from next: just past the last COMPLETE line returned, so a line
/// the writer has not finished yet is read whole on a later call. For following a transcript that
/// grows (`muster sessions context --watch`) without reading it again from the start. `None` = no
/// transcript (yet). Unreadable complete lines are skipped.
pub fn read_from(home: &Path, id: &str, offset: u64, limit: usize) -> Option<(Vec<Value>, u64)> {
    use std::io::{Seek, SeekFrom};
    let mut f = open_for_read(home, id)?;
    let len = f.metadata().ok()?.len();
    if offset >= len.min(MAX_BYTES + 4096) {
        return Some((Vec::new(), offset));
    }
    f.seek(SeekFrom::Start(offset)).ok()?;
    let mut r = BufReader::new(f.take(MAX_BYTES + 4096 - offset));
    let (mut rows, mut at) = (Vec::new(), offset);
    let mut buf = Vec::new();
    while rows.len() < limit {
        buf.clear();
        match r.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if buf.last() != Some(&b'\n') {
            break; // a line still being written
        }
        at += buf.len() as u64;
        if let Ok(row) = serde_json::from_slice::<Value>(&buf) {
            rows.push(row);
        }
    }
    Some((rows, at))
}

/// How far into a transcript the first prompt is looked for. An agent's handshake can come
/// first and be large (grok's command and skill lists: ~1.2 MB).
const PROMPT_SCAN: u64 = 8 << 20;

/// First prompts already found, by transcript path, with the file length they were read at: the
/// list of sessions is re-read often, and an ended transcript does not change.
static FIRST_PROMPTS: std::sync::Mutex<std::collections::BTreeMap<String, (u64, Option<String>)>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// The text of the first prompt (already masked), for a one-line title. Reads at most
/// [`PROMPT_SCAN`] bytes, and parses only lines that can hold a prompt.
pub fn first_prompt(home: &Path, id: &str) -> Option<String> {
    let f = open_for_read(home, id)?;
    let key = path_of(home, id)?.to_string_lossy().into_owned();
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut cache = FIRST_PROMPTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, p)) = cache.get(&key) {
        // a found prompt never changes; a missing one is looked for again once the file grows
        if p.is_some() || *at == len {
            return p.clone();
        }
    }
    let r = BufReader::new(f.take(PROMPT_SCAN));
    let mut found = None;
    for line in r.split(b'\n').map_while(Result::ok) {
        if !line.windows(13).any(|w| w == b"\"user_prompt\"") {
            continue;
        }
        if let Ok(v) = serde_json::from_slice::<Value>(&line) {
            if v["type"] == "user_prompt" {
                found = v["text"].as_str().map(str::to_string);
                break;
            }
        }
    }
    cache.insert(key, (len, found.clone()));
    found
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

    /// Following a growing transcript: each call returns only what was added, a half-written last
    /// line waits for its end, and a missing transcript is `None`.
    #[test]
    fn read_from_follows_a_growing_transcript_by_offset() {
        use std::io::Write as _;
        let h = tempfile::tempdir().unwrap();
        assert!(read_from(h.path(), ID, 0, 10).is_none());
        let d = dir_of(h.path(), ID).unwrap();
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("events.jsonl");
        std::fs::write(
            &p,
            "{\"seq\":1,\"type\":\"a\"}\n{\"seq\":2,\"type\":\"b\"}\n{\"seq\":3,",
        )
        .unwrap();
        let (rows, at) = read_from(h.path(), ID, 0, 10).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1]["type"], "b");
        let (none, same) = read_from(h.path(), ID, at, 10).unwrap();
        assert!(
            none.is_empty() && same == at,
            "the torn line is not consumed"
        );
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        writeln!(f, "\"type\":\"c\"}}").unwrap();
        writeln!(f, "not json").unwrap();
        writeln!(f, "{{\"seq\":4,\"type\":\"d\"}}").unwrap();
        let (rows, at2) = read_from(h.path(), ID, at, 1).unwrap();
        assert_eq!((rows.len(), rows[0]["type"].as_str()), (1, Some("c")));
        let (rows, end) = read_from(h.path(), ID, at2, 10).unwrap();
        let types: Vec<&str> = rows.iter().filter_map(|r| r["type"].as_str()).collect();
        assert_eq!(types, ["d"], "the bad line is skipped");
        assert_eq!(end, std::fs::metadata(&p).unwrap().len());
    }

    #[test]
    fn the_first_prompt_is_found_after_a_large_handshake() {
        // grok's handshake events (its command and skill lists) came to ~1.2 MB before the
        // prompt, so the title read "No prompt recorded"
        let h = tempfile::tempdir().unwrap();
        let d = dir_of(h.path(), ID).unwrap();
        std::fs::create_dir_all(&d).unwrap();
        let big = serde_json::json!({"type": "unmapped", "raw": "x".repeat(600 << 10)}).to_string();
        let prompt = serde_json::json!({"type": "user_prompt", "text": "say ok"}).to_string();
        std::fs::write(d.join("events.jsonl"), format!("{big}\n{big}\n{prompt}\n")).unwrap();
        assert_eq!(first_prompt(h.path(), ID).as_deref(), Some("say ok"));
        // read again: the same answer (from the cache while the file is unchanged)
        assert_eq!(first_prompt(h.path(), ID).as_deref(), Some("say ok"));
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
    fn resuming_inside_a_gap_counts_only_the_unavailable_suffix() {
        let home = tempfile::tempdir().unwrap();
        let t = Transcript::open(home.path(), ID).unwrap();
        t.append(&chunk("first"));
        t.finish();
        let path = path_of(home.path(), ID).unwrap();
        std::fs::OpenOptions::new()
            .append(true)
            .open(path)
            .unwrap()
            .write_all(b"{\"type\":\"log_gap\",\"dropped\":5}\n")
            .unwrap();
        let page = read(home.path(), ID, 4, 1).unwrap();
        assert_eq!(
            page.events,
            vec![json!({"type":"log_gap","seq":6,"from":5,"to":6,"dropped":2})]
        );
        assert_eq!(page.next, 6);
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
    fn a_session_s_live_lock_says_whether_its_process_still_holds_it() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(live_state(home.path(), ID), None, "no lock yet");
        let held = hold_live(home.path(), ID).unwrap();
        assert_eq!(live_state(home.path(), ID), Some(true));
        assert!(hold_live(home.path(), ID).is_err(), "one holder at a time");
        drop(held);
        // a child another test forks (and has not exec'd yet) can hold a copy for a moment
        let free = (0..300).any(|_| {
            live_state(home.path(), ID) == Some(false)
                || (
                    std::thread::sleep(std::time::Duration::from_millis(10)),
                    false,
                )
                    .1
        });
        assert!(free, "the lock is let go with its file");
        assert!(hold_live(home.path(), "../x").is_err());
        assert_eq!(live_state(home.path(), "../x"), None);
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
                queued: false,
            },
        ));
        t.finish();
        assert_eq!(
            first_prompt(home.path(), ID).as_deref(),
            Some("fix the build")
        );
    }

    fn prompt(text: &str) -> Event {
        Event::new(
            ID,
            2,
            Body::UserPrompt {
                text: text.into(),
                steer: false,
                queued: false,
            },
        )
    }

    #[cfg(any(unix, windows))]
    const OTHER_ROW: &str = r#"{"session":"x","t":1,"seq":1,"type":"user_prompt","text":"stolen prompt","steer":false}"#;

    #[cfg(unix)]
    #[test]
    fn a_symlinked_session_dir_holding_a_transcript_is_not_served() {
        use std::os::unix::fs::symlink;
        let home = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::write(
            elsewhere.path().join("events.jsonl"),
            format!("{OTHER_ROW}\n"),
        )
        .unwrap();
        std::fs::create_dir_all(home.path().join("sessions")).unwrap();
        symlink(elsewhere.path(), dir_of(home.path(), ID).unwrap()).unwrap();
        assert!(read(home.path(), ID, 0, 10).is_none());
        assert!(!exists(home.path(), ID));
        assert!(first_prompt(home.path(), ID).is_none());
        // and a write does not touch it either
        let t = Transcript::open(home.path(), ID).unwrap();
        t.append(&chunk("more"));
        t.finish();
        assert_eq!(
            std::fs::read_to_string(elsewhere.path().join("events.jsonl")).unwrap(),
            format!("{OTHER_ROW}\n")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_sessions_dir_is_not_followed_for_reads_or_writes() {
        use std::os::unix::fs::symlink;
        let home = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let d = elsewhere.path().join(ID);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("events.jsonl"), format!("{OTHER_ROW}\n")).unwrap();
        symlink(elsewhere.path(), home.path().join("sessions")).unwrap();
        assert!(read(home.path(), ID, 0, 10).is_none());
        assert!(first_prompt(home.path(), ID).is_none());
        let t = Transcript::open(home.path(), ID).unwrap();
        t.append(&chunk("more"));
        t.finish();
        assert_eq!(
            std::fs::read_to_string(d.join("events.jsonl")).unwrap(),
            format!("{OTHER_ROW}\n")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_refused_without_blocking() {
        let home = tempfile::tempdir().unwrap();
        let d = dir_of(home.path(), ID).unwrap();
        std::fs::create_dir_all(&d).unwrap();
        let p = std::ffi::CString::new(d.join("events.jsonl").to_str().unwrap()).unwrap();
        // SAFETY: mkfifo on a NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(p.as_ptr(), 0o600) }, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        let h = home.path().to_path_buf();
        std::thread::spawn(move || {
            let r = read(&h, ID, 0, 10).is_none() && !exists(&h, ID);
            let t = Transcript::open(&h, ID).unwrap();
            t.append(&chunk("x"));
            t.finish();
            tx.send(r).ok();
        });
        let r = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("a FIFO blocked the transcript");
        assert!(r);
    }

    #[test]
    fn a_stalled_writer_cannot_grow_the_queue_without_bound() {
        let home = tempfile::tempdir().unwrap();
        let t = Transcript::open(home.path(), ID).unwrap();
        t.pause_writer(true);
        let big = "x".repeat(64 << 10);
        // 4x the queue bound in rows
        let rows = 4 * MAX_QUEUE_BYTES / big.len();
        for _ in 0..rows {
            t.append(&chunk(&big));
        }
        assert!(
            t.queued_bytes() <= MAX_QUEUE_BYTES + 1024,
            "queued {}",
            t.queued_bytes()
        );
        t.pause_writer(false);
        t.finish();
        let p = read(home.path(), ID, 0, 100_000).unwrap();
        let kept = p.events.iter().filter(|e| e["type"] == "chunk").count();
        assert!(kept < rows, "nothing was dropped");
        assert!(kept > 0);
        // the dropped rows are marked, and the numbers after the gap still count them
        let gap = p
            .events
            .iter()
            .position(|e| e["type"] == "log_gap")
            .unwrap();
        assert!(p.events[gap]["dropped"].as_u64().unwrap() > 0);
    }

    #[test]
    fn producers_stop_after_the_file_is_full_and_the_queue_is_emptied() {
        let home = tempfile::tempdir().unwrap();
        let one = chunk("x").to_line().len() as u64 + 20;
        let t = Transcript::open_capped(home.path(), ID, one * 2).unwrap();
        for _ in 0..20 {
            t.append(&chunk("x"));
        }
        let t0 = std::time::Instant::now();
        while !t.is_stopped() && t0.elapsed().as_secs() < 10 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(t.is_stopped());
        assert_eq!(t.queued_bytes(), 0);
        t.append(&chunk("late"));
        assert_eq!(t.queued_bytes(), 0, "a row was queued after truncation");
        t.finish();
    }

    #[test]
    fn a_row_keeps_the_sequence_number_the_stream_gave_it() {
        let home = tempfile::tempdir().unwrap();
        let t = Transcript::open(home.path(), ID).unwrap();
        let mut a = chunk("a");
        a.seq = 7;
        let mut b = prompt("b");
        b.seq = 9;
        t.append(&a);
        t.append(&b);
        t.finish();
        let p = read(home.path(), ID, 0, 10).unwrap();
        let seqs: Vec<_> = p
            .events
            .iter()
            .map(|e| e["seq"].as_u64().unwrap())
            .collect();
        assert_eq!(seqs, vec![7, 9]);
        assert_eq!(read(home.path(), ID, 7, 10).unwrap().events.len(), 1);
    }

    /// A junction needs no privilege (`mklink /J`), so this runs on every Windows machine.
    #[cfg(windows)]
    #[test]
    fn a_junctioned_session_dir_or_sessions_dir_is_not_followed() {
        let home = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let d = elsewhere.path().join(ID);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("events.jsonl"), format!("{OTHER_ROW}\n")).unwrap();
        let junction = |link: &Path, target: &Path| {
            let st = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(st.success(), "mklink /J failed");
        };
        // `sessions` itself is a junction to a folder that holds `<id>/events.jsonl`
        junction(&home.path().join("sessions"), elsewhere.path());
        assert!(read(home.path(), ID, 0, 10).is_none());
        assert!(!exists(home.path(), ID));
        let t = Transcript::open(home.path(), ID).unwrap();
        t.append(&chunk("more"));
        t.finish();
        assert_eq!(
            std::fs::read_to_string(d.join("events.jsonl")).unwrap(),
            format!("{OTHER_ROW}\n")
        );
        // `sessions/<id>` is a junction to a folder that holds events.jsonl
        let home2 = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home2.path().join("sessions")).unwrap();
        junction(&dir_of(home2.path(), ID).unwrap(), &d);
        assert!(read(home2.path(), ID, 0, 10).is_none());
        assert!(first_prompt(home2.path(), ID).is_none());
    }
}
