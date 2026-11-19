//! An append cursor for each ledger. An open handle distinguishes a replaced file
//! from the file previously indexed, even when the replacement has the same size.
use crate::recent::Rec;
use aura_core::record::{launches_path, turns_path};
use same_file::Handle;
use serde_json::Value;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

struct Source {
    handle: Handle,
    len: u64,
    modified: Option<SystemTime>,
}

impl Source {
    fn open(path: &Path) -> io::Result<Option<Self>> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let meta = file.metadata()?;
        Ok(Some(Self {
            handle: Handle::from_file(file)?,
            len: meta.len(),
            modified: meta.modified().ok(),
        }))
    }
}

#[derive(Default)]
struct Cursor {
    source: Option<Source>,
    offset: u64,
    // A valid legacy row ended at EOF without a newline. If it changes,
    // rebuild so its eventual newline or continuation cannot duplicate it.
    unsealed: bool,
}

impl Cursor {
    fn reset_needed(&self, next: &Option<Source>) -> bool {
        match (&self.source, next) {
            (Some(old), Some(new)) => {
                old.handle != new.handle
                    || new.len < old.len
                    || (old.len == new.len && old.modified != new.modified)
                    || (self.unsealed && old.len != new.len)
            }
            (Some(_), None) => true,
            _ => false,
        }
    }

    fn read(&mut self, source: Option<Source>, mut row: impl FnMut(Value)) -> io::Result<()> {
        if let Some(src) = &source {
            if self.source.as_ref().is_none_or(|old| old.len != src.len) {
                let mut file = src.handle.as_file();
                file.seek(SeekFrom::Start(self.offset))?;
                let mut lines = BufReader::new(file.take(src.len - self.offset));
                let mut buf = Vec::new();
                while lines.read_until(b'\n', &mut buf)? > 0 {
                    let complete = buf.ends_with(b"\n");
                    if let Ok(value) = serde_json::from_slice(&buf) {
                        row(value);
                        self.unsealed = !complete;
                    }
                    if complete {
                        self.offset += buf.len() as u64;
                    }
                    buf.clear();
                }
            }
        }
        self.source = source;
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct History {
    launches: Cursor,
    turns: Cursor,
    records: Arc<BTreeMap<String, Rec>>,
    // A turn can be visible before a concurrent launch append is complete.
    pending: BTreeMap<String, Vec<Value>>,
    by_start: BTreeSet<(Reverse<String>, String)>,
}

impl History {
    pub fn records(&mut self, home: &Path) -> Arc<BTreeMap<String, Rec>> {
        if let Err(e) = self.refresh(home) {
            eprintln!("aura: could not index session history: {e}");
            *self = Self::default();
        }
        self.records.clone()
    }

    pub fn summaries(
        &mut self,
        reg: &aura_core::registry::Registry,
        home: &Path,
        limit: usize,
    ) -> Vec<Value> {
        let records = self.records(home);
        self.by_start
            .iter()
            .take(limit)
            .map(|(_, id)| crate::recent::summary(reg, home, id, &records[id]))
            .collect()
    }

    fn refresh(&mut self, home: &Path) -> io::Result<()> {
        let launches = Source::open(&launches_path(home))?;
        let turns = Source::open(&turns_path(home))?;
        if self.launches.reset_needed(&launches) || self.turns.reset_needed(&turns) {
            *self = Self::default();
        }
        self.launches.read(launches, |launch| {
            if let Some(id) = launch["session"].as_str() {
                let rec = Arc::make_mut(&mut self.records)
                    .entry(id.to_owned())
                    .or_insert_with(|| Rec {
                        launch: Value::Null,
                        turns: self.pending.remove(id).unwrap_or_default(),
                    });
                let start = |row: &Value| Reverse(row["start"].as_str().unwrap_or("").to_owned());
                self.by_start.remove(&(start(&rec.launch), id.to_owned()));
                self.by_start.insert((start(&launch), id.to_owned()));
                rec.launch = launch;
            }
        })?;
        self.turns.read(turns, |turn| {
            if let Some(id) = turn["session"].as_str() {
                if let Some(rec) = Arc::make_mut(&mut self.records).get_mut(id) {
                    rec.turns.push(turn);
                } else {
                    self.pending.entry(id.to_owned()).or_default().push(turn);
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn index_tracks_append_partial_rows_and_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let launches = launches_path(home);
        let turns = turns_path(home);
        std::fs::write(&launches, b"{\"session\":\"a\"}\n").unwrap();
        std::fs::write(&turns, b"{\"session\":\"a\"}\n{\"session\":").unwrap();
        let mut history = History::default();
        let before = history.records(home);
        assert_eq!(before["a"].turns.len(), 1);
        assert!(Arc::ptr_eq(&before, &history.records(home)));
        File::options()
            .append(true)
            .open(&turns)
            .unwrap()
            .write_all(b"\"a\"}\n")
            .unwrap();
        assert_eq!(history.records(home)["a"].turns.len(), 2);
        std::fs::rename(&turns, home.join("archive")).unwrap();
        std::fs::write(&turns, b"{\"session\":\"b\"}\n").unwrap();
        assert!(history.records(home)["a"].turns.is_empty());
        std::fs::write(&launches, b"{\"session\":\"b\"}\n").unwrap();
        assert_eq!(history.records(home)["b"].turns.len(), 1);
    }
}
