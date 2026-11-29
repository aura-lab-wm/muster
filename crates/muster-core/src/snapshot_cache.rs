//! The stat cache of the work-tree snapshot (Unix; Windows hashes every file every time).
//!
//! For each work tree this process snapshotted: the blob id of every file and symlink it hashed,
//! with the stat data that entry had when it was hashed. A later snapshot of the same work tree
//! takes the id again, without opening the file, only when all of this holds:
//!
//! - The entry's stat data now, read with `fstatat(AT_SYMLINK_NOFOLLOW)` relative to the same
//!   chain of directory handles (each opened `O_NOFOLLOW` below the one above it), is EXACTLY what
//!   was recorded: device, inode, file type and permission bits, size, modification time and
//!   status-change time, both to the nanosecond. The status-change time (ctime) is the one a writer
//!   cannot set: `utimes` or `touch -r` puts the modification time back but sets ctime to now, and
//!   a file renamed over the path is another inode.
//! - The entry was not racy when it was made (git's "racy git" problem): a file can change again,
//!   after it was read, within the granularity of its timestamps, and keep the same stat data. So
//!   an entry is kept only when both of its times are older, by [`RACY_MARGIN_NS`], than the moment
//!   its snapshot started reading files; otherwise the file is hashed again next time.
//! - The stat data was the same before and after git read the file through the descriptor that
//!   was opened (a file written while it was read is hashed again next time).
//! - The filesystem keeps stat data that can be trusted (`Dir::keeps_trusted_stat`: local, with a
//!   real ctime and stable inodes), and the entry is on the same device as the work tree's root.
//!
//! What a cached id stands for is only ever this process's own observation: nothing is saved to
//! disk or read from it, so no file anyone else can write (an agent included) can plant an entry.
//! The same rule as `invcache.rs`: a saved answer is somebody's earlier word, never proof.
//!
//! Bounded: [`MAX_TREES`] work trees (the least recently used is dropped) and [`MAX_ENTRIES`]
//! entries in all; each snapshot keeps entries only for the paths it saw, so deletions leave.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// How much older than the start of the snapshot that read a file both its modification time
/// and its status-change time must be for the entry to be kept: 3 seconds.
///
/// A file changed after it was read has times no earlier than (the moment of that change) minus
/// (the filesystem's timestamp granularity) minus (how far the kernel's coarse file clock lags
/// the clock read here). The coarsest granularity of a filesystem the cache is used on is 1 s
/// (HFS+, ext2/ext3 and ext4 with 128-byte inodes); the coarse clock lags by at most one tick
/// (10 ms at HZ=100). FAT's modification time has a 2 s granularity, so 3 s would still cover
/// it, but FAT and exFAT are refused for another reason: they have no status-change time.
pub(super) const RACY_MARGIN_NS: i128 = 3_000_000_000;

/// Work trees with a cache (the least recently used one is dropped). Tests run many at once.
pub(super) const MAX_TREES: usize = if cfg!(test) { 64 } else { 8 };

/// Entries in all work trees together (about 170 bytes each: some 70 MB at most); one work tree
/// may use all of them, and past this a snapshot keeps no more (the rest are hashed every time).
pub(super) const MAX_ENTRIES: usize = 400_000;

/// What identifies an entry's content without reading it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Stat {
    dev: u64,
    ino: u64,
    mode: u32,
    size: u64,
    /// Nanoseconds since the epoch.
    mtime: i128,
    ctime: i128,
}

impl Stat {
    /// `None` where a field is missing or out of range: such an entry is always hashed.
    // The libc field types differ between targets (e.g. `st_mode` is u16 on macOS).
    #[allow(clippy::unnecessary_cast, clippy::useless_conversion)]
    pub(super) fn of(st: &libc::stat) -> Option<Stat> {
        #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
        {
            let at = |s: i64, n: i64| {
                (0..1_000_000_000)
                    .contains(&n)
                    .then(|| i128::from(s) * 1_000_000_000 + i128::from(n))
            };
            Some(Stat {
                dev: st.st_dev as u64,
                ino: st.st_ino as u64,
                mode: st.st_mode as u32,
                size: u64::try_from(st.st_size).ok()?,
                mtime: at(st.st_mtime as i64, st.st_mtime_nsec as i64)?,
                ctime: at(st.st_ctime as i64, st.st_ctime_nsec as i64)?,
            })
        }
        #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
        {
            let _ = st;
            None
        }
    }

    pub(super) fn mode(&self) -> u32 {
        self.mode
    }

    pub(super) fn dev(&self) -> u64 {
        self.dev
    }

    /// Not racy for a snapshot that started reading at `start` (ns since the epoch).
    pub(super) fn settled(&self, start: i128) -> bool {
        let cutoff = start - RACY_MARGIN_NS;
        self.mtime < cutoff && self.ctime < cutoff
    }
}

/// The time a snapshot starts reading files, in nanoseconds since the epoch (a clock before the
/// epoch counts as the epoch: nothing written since then is kept).
pub(super) fn now() -> i128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i128::try_from(d.as_nanos()).unwrap_or(i128::MAX))
        .unwrap_or(0)
}

/// A blob id as git prints it: 40 (SHA-1) or 64 (SHA-256) lower-case hex digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Oid {
    len: u8,
    hex: [u8; 64],
}

impl Oid {
    pub(super) fn parse(s: &str) -> Option<Oid> {
        let b = s.as_bytes();
        let hex_digit = |c: &u8| c.is_ascii_digit() || (b'a'..=b'f').contains(c);
        if !matches!(b.len(), 40 | 64) || !b.iter().all(hex_digit) {
            return None;
        }
        let mut hex = [0u8; 64];
        hex[..b.len()].copy_from_slice(b);
        Some(Oid {
            len: b.len() as u8,
            hex,
        })
    }

    pub(super) fn as_str(&self) -> &str {
        std::str::from_utf8(&self.hex[..usize::from(self.len)]).expect("hex digits")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) stat: Stat,
    pub(super) oid: Oid,
}

/// A work tree's entries: (path relative to its top level, as Git's bytes; entry), sorted by path.
pub(super) type Entries = [(Box<[u8]>, Entry)];

/// The cached entry for `path` when its stat data `now` (read through the pinned directory,
/// without following a link) is exactly the recorded one, on the trusted device. `prior` is
/// sorted by path and the paths come in the same order, so `cursor` only moves forward.
pub(super) fn reusable(
    prior: Option<&Entries>,
    cursor: &mut usize,
    path: &[u8],
    now: Option<Stat>,
    trusted: Option<u64>,
) -> Option<Entry> {
    let prior = prior?;
    while prior.get(*cursor).is_some_and(|(p, _)| p.as_ref() < path) {
        *cursor += 1;
    }
    let (p, e) = prior.get(*cursor)?;
    let (now, dev) = (now?, trusted?);
    (p.as_ref() == path && e.stat == now && now.dev() == dev).then_some(*e)
}

/// One work tree's entries: (path relative to its top level, as Git's bytes; entry), sorted by
/// path like the paths a snapshot walks, so a snapshot finds each one by a single merge pass
/// (no hashing of names an agent chose).
#[derive(Default)]
pub(super) struct TreeCache {
    pub(super) entries: Vec<(Box<[u8]>, Entry)>,
}

/// Which work tree: its top level, and the device and inode of the root directory that was
/// opened (another directory at the same path, a clone made again for instance, starts empty).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Key {
    top: PathBuf,
    dev: u64,
    ino: u64,
}

impl Key {
    #[allow(clippy::unnecessary_cast)] // the libc field types differ between targets
    pub(super) fn of(top: &Path, root: &libc::stat) -> Key {
        Key {
            top: top.to_path_buf(),
            dev: root.st_dev as u64,
            ino: root.st_ino as u64,
        }
    }
}

struct Slot {
    key: Key,
    used: u64,
    len: usize,
    cache: Arc<Mutex<TreeCache>>,
}

struct Slots {
    clock: u64,
    all: Vec<Slot>,
}

static SLOTS: Mutex<Slots> = Mutex::new(Slots {
    clock: 0,
    all: Vec::new(),
});

/// The cache of work tree `key` (empty when it is new). Its lock is held for a whole snapshot,
/// so two snapshots of one work tree take turns and the second reuses what the first hashed.
pub(super) fn of_tree(key: Key) -> Arc<Mutex<TreeCache>> {
    let mut s = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    s.clock += 1;
    let now = s.clock;
    if let Some(slot) = s.all.iter_mut().find(|x| x.key == key) {
        slot.used = now;
        return slot.cache.clone();
    }
    let cache = Arc::new(Mutex::new(TreeCache::default()));
    s.all.push(Slot {
        key,
        used: now,
        len: 0,
        cache: cache.clone(),
    });
    trim(&mut s.all, &cache, MAX_TREES, MAX_ENTRIES);
    cache
}

/// After a snapshot: `cache` now holds `len` entries. Drops the least recently used other work
/// trees while there are too many of them or too many entries in all.
pub(super) fn settle(cache: &Arc<Mutex<TreeCache>>, len: usize) {
    let mut s = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(slot) = s.all.iter_mut().find(|x| Arc::ptr_eq(&x.cache, cache)) {
        slot.len = len;
    }
    trim(&mut s.all, cache, MAX_TREES, MAX_ENTRIES);
}

fn trim(all: &mut Vec<Slot>, keep: &Arc<Mutex<TreeCache>>, trees: usize, entries: usize) {
    loop {
        let total: usize = all.iter().map(|x| x.len).sum();
        if all.len() <= trees && total <= entries {
            return;
        }
        let oldest = all
            .iter()
            .enumerate()
            .filter(|(_, x)| !Arc::ptr_eq(&x.cache, keep))
            .min_by_key(|(_, x)| x.used)
            .map(|(i, _)| i);
        match oldest {
            Some(i) => {
                all.remove(i);
            }
            None => return,
        }
    }
}

/// Test hook: the entry this process holds for `path` in the work tree whose top level is `top`.
#[cfg(test)]
pub(super) fn cached(top: &Path, path: &[u8]) -> Option<Entry> {
    let s = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    s.all.iter().filter(|x| x.key.top == top).find_map(|x| {
        x.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .iter()
            .find(|(p, _)| p.as_ref() == path)
            .map(|(_, e)| *e)
    })
}

/// Test hook: the entry `cache` holds for `path`.
#[cfg(test)]
pub(super) fn cached_in(cache: &TreeCache, path: &[u8]) -> Option<Entry> {
    cache
        .entries
        .iter()
        .find(|(p, _)| p.as_ref() == path)
        .map(|(_, e)| *e)
}

/// Test hook: put an entry for `path` (stat data `stat`, blob `oid`) in the process-wide cache
/// of the work tree at `top`, as a stale or forged entry would be.
#[cfg(test)]
pub(super) fn plant(top: &Path, path: &[u8], stat: Stat, oid: &str) {
    let s = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    let entry = Entry {
        stat,
        oid: Oid::parse(oid).expect("an object id"),
    };
    for x in s.all.iter().filter(|x| x.key.top == top) {
        let mut c = x.cache.lock().unwrap_or_else(|e| e.into_inner());
        match c.entries.binary_search_by(|(p, _)| p.as_ref().cmp(path)) {
            Ok(i) => c.entries[i].1 = entry,
            Err(i) => c.entries.insert(i, (path.into(), entry)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(n: u64, used: u64, len: usize) -> Slot {
        Slot {
            key: Key {
                top: PathBuf::from(format!("/t{n}")),
                dev: 1,
                ino: n,
            },
            used,
            len,
            cache: Arc::new(Mutex::new(TreeCache::default())),
        }
    }

    #[test]
    fn the_least_recently_used_work_trees_leave_first_never_the_current_one() {
        let mut all: Vec<Slot> = (0..5).map(|n| slot(n, 10 - n, 10)).collect();
        let keep = all[4].cache.clone(); // used least recently, but it is the current one
        trim(&mut all, &keep, 3, 1000);
        let left: Vec<u64> = all.iter().map(|x| x.key.ino).collect();
        assert_eq!(left, [0, 1, 4]);
        // too many entries in all: others leave until the total fits, the current one stays
        let mut all: Vec<Slot> = (0..3).map(|n| slot(n, n, 40)).collect();
        let keep = all[0].cache.clone();
        trim(&mut all, &keep, 8, 90);
        assert_eq!(all.iter().map(|x| x.key.ino).collect::<Vec<_>>(), [0, 2]);
        trim(&mut all, &keep, 8, 30);
        assert_eq!(all.iter().map(|x| x.key.ino).collect::<Vec<_>>(), [0]);
    }

    const NS: i128 = 1_000_000_000;

    fn recorded() -> Stat {
        Stat {
            dev: 7,
            ino: 100,
            mode: 0o100644,
            size: 4,
            mtime: 1_000 * NS,
            ctime: 1_000 * NS,
        }
    }

    fn entry(stat: Stat) -> Entry {
        Entry {
            stat,
            oid: Oid::parse("e69de29bb2d1d6434b8b29ae775ad8c2e48c5391").unwrap(),
        }
    }

    fn lookup(
        prior: Option<&Entries>,
        path: &str,
        now: Option<Stat>,
        trusted: Option<u64>,
    ) -> bool {
        reusable(prior, &mut 0, path.as_bytes(), now, trusted).is_some()
    }

    #[test]
    fn an_entry_is_reused_only_when_every_field_of_its_stat_data_is_the_same() {
        let rec = recorded();
        let prior = [(b"a/f".to_vec().into_boxed_slice(), entry(rec))];
        let prior = Some(&prior[..]);
        assert!(lookup(prior, "a/f", Some(rec), Some(7)));
        let changed = [
            ("size", Stat { size: 5, ..rec }),
            (
                "mtime, by one nanosecond",
                Stat {
                    mtime: rec.mtime + 1,
                    ..rec
                },
            ),
            (
                "ctime only (chmod, utimes, touch -r)",
                Stat {
                    ctime: rec.ctime + 1,
                    ..rec
                },
            ),
            ("inode (renamed over)", Stat { ino: 101, ..rec }),
            ("device", Stat { dev: 8, ..rec }),
            (
                "permission bits",
                Stat {
                    mode: 0o100755,
                    ..rec
                },
            ),
            (
                "type: now a symlink",
                Stat {
                    mode: 0o120777,
                    ..rec
                },
            ),
            (
                "type: now a directory",
                Stat {
                    mode: 0o040755,
                    ..rec
                },
            ),
        ];
        for (what, now) in changed {
            assert!(!lookup(prior, "a/f", Some(now), Some(now.dev)), "{what}");
        }
        assert!(
            !lookup(prior, "a/f", Some(rec), Some(8)),
            "on another device than the root"
        );
        assert!(
            !lookup(prior, "a/f", Some(rec), None),
            "on a filesystem whose stat data is not trusted"
        );
        assert!(!lookup(prior, "a/f", None, Some(7)), "without stat data");
        assert!(!lookup(prior, "a/g", Some(rec), Some(7)), "another path");
        assert!(
            !lookup(None, "a/f", Some(rec), Some(7)),
            "without a cache (undo)"
        );
    }

    #[test]
    fn an_entry_is_racy_until_both_of_its_times_are_older_than_the_margin() {
        let rec = recorded(); // both times at 1000 s
        assert!(!rec.settled(1_000 * NS), "hashed in the same second");
        assert!(
            !rec.settled(1_000 * NS + RACY_MARGIN_NS),
            "exactly the margin is still racy"
        );
        assert!(rec.settled(1_000 * NS + RACY_MARGIN_NS + 1));
        let start = 1_000 * NS + 10 * NS;
        assert!(
            !Stat {
                mtime: start - 2 * NS,
                ..rec
            }
            .settled(start),
            "mtime recent"
        );
        assert!(
            !Stat {
                ctime: start - 2 * NS,
                ..rec
            }
            .settled(start),
            "ctime recent"
        );
        assert!(
            !Stat {
                mtime: start + 60 * NS,
                ..rec
            }
            .settled(start),
            "mtime in the future"
        );
        assert!(
            Stat {
                mtime: -5 * NS,
                ..rec
            }
            .settled(start),
            "before the epoch is old"
        );
    }

    #[test]
    fn the_lookup_is_one_forward_pass_over_paths_in_the_same_order() {
        let prior: Vec<_> = ["a", "b/c", "b/d", "e"]
            .iter()
            .map(|p| (p.as_bytes().to_vec().into_boxed_slice(), entry(recorded())))
            .collect();
        let mut cursor = 0;
        for (p, hit) in [
            ("a", true),
            ("a.txt", false),
            ("b/c", true),
            ("b/cc", false),
            ("b/d", true),
            ("d", false),
            ("e", true),
            ("f", false),
        ] {
            let got = reusable(
                Some(&prior),
                &mut cursor,
                p.as_bytes(),
                Some(recorded()),
                Some(7),
            );
            assert_eq!(got.is_some(), hit, "{p}");
        }
    }

    #[test]
    fn stat_data_comes_from_the_kernel_to_the_nanosecond() {
        use std::os::unix::fs::MetadataExt;
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("f");
        std::fs::write(&f, "four").unwrap();
        let c = std::ffi::CString::new(f.as_os_str().as_encoded_bytes()).unwrap();
        let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: lstat fills the buffer on success.
        assert_eq!(unsafe { libc::lstat(c.as_ptr(), st.as_mut_ptr()) }, 0);
        // SAFETY: lstat succeeded.
        let s = Stat::of(&unsafe { st.assume_init() }).unwrap();
        let m = std::fs::symlink_metadata(&f).unwrap();
        assert_eq!(
            (s.dev, s.ino, s.mode, s.size),
            (m.dev(), m.ino(), m.mode(), 4)
        );
        assert_eq!(
            s.mtime,
            i128::from(m.mtime()) * NS + i128::from(m.mtime_nsec())
        );
        assert_eq!(
            s.ctime,
            i128::from(m.ctime()) * NS + i128::from(m.ctime_nsec())
        );
    }

    #[test]
    fn ids_are_hex_of_one_of_the_two_lengths() {
        let sha1 = "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391";
        assert_eq!(Oid::parse(sha1).unwrap().as_str(), sha1);
        let sha256 = "473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813";
        assert_eq!(Oid::parse(sha256).unwrap().as_str(), sha256);
        for bad in [
            "",
            "e69de29",
            &sha1.to_uppercase(),
            &format!("{sha1}0"),
            "g".repeat(40).as_str(),
        ] {
            assert!(Oid::parse(bad).is_none(), "{bad:?}");
        }
    }
}
