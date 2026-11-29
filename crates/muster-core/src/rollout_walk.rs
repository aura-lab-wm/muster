//! Walking Codex's rollout tree (`YYYY/MM/DD/rollout-*.jsonl`) without being redirected.
//!
//! The root (`~/.codex/sessions`, named once by the caller) is opened by its path and MAY be a
//! symlink: dotfile managers do exactly that, and the user chose it. Nothing BELOW the root is
//! ever followed:
//!
//! - Unix: every directory is a held descriptor and every step is relative to its parent,
//!   `openat(parent, name, O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)`; files are
//!   `openat(parent, name, O_NOFOLLOW)` and `fstat`-checked as regular files. No path is ever
//!   resolved a second time, so swapping an inspected ancestor for a symlink cannot redirect a
//!   later read: the descriptor already names the real directory.
//! - Windows: there is no `openat`, so every directory below the root is opened as itself
//!   (`FILE_FLAG_OPEN_REPARSE_POINT`), its attributes are checked, a reparse point (symlink,
//!   junction, mount point) is refused, and the handle stays open with `FILE_SHARE_READ` only
//!   (no write or delete sharing), so it cannot be renamed, deleted or turned into a reparse
//!   point while the walk uses it. Files are opened as themselves and refused if a reparse point.
//!
//! The walk is bounded: at most [`MAX_SCAN_ENTRIES`] directory entries examined in total and
//! [`MAX_ENTRIES`] in one folder.

use std::fs::File;
use std::time::SystemTime;

/// The most directory entries examined in one walk, across every folder.
pub const MAX_SCAN_ENTRIES: usize = 4000;
/// The most directory entries examined in one folder.
pub const MAX_ENTRIES: usize = 400;

#[cfg(unix)]
mod imp {
    use super::*;
    use std::ffi::{CStr, CString};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::time::Duration;

    pub struct DirH(OwnedFd);

    impl DirH {
        /// The root, by path (a symlink here is the user's own choice and is followed).
        pub fn open_root(p: &std::path::Path) -> Option<DirH> {
            let c = CString::new(std::os::unix::ffi::OsStrExt::as_bytes(p.as_os_str())).ok()?;
            // SAFETY: `c` is a valid NUL-terminated string.
            let fd = unsafe {
                libc::open(
                    c.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
                )
            };
            owned(fd).map(DirH)
        }

        /// A subdirectory, relative to this descriptor, never through a link.
        pub fn child_dir(&self, name: &str) -> Option<DirH> {
            let c = CString::new(name).ok()?;
            // SAFETY: the descriptor is open and `c` is a valid NUL-terminated string.
            let fd = unsafe {
                libc::openat(
                    self.0.as_raw_fd(),
                    c.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            owned(fd).map(DirH)
        }

        /// Up to `limit` entry names (not `.` or `..`).
        pub fn names(&self, limit: usize) -> Vec<String> {
            let mut out = Vec::new();
            // SAFETY: `dup` gives a descriptor `fdopendir` takes over; `closedir` closes it.
            // `readdir` results are read before the next call.
            unsafe {
                let d = libc::dup(self.0.as_raw_fd());
                if d < 0 {
                    return out;
                }
                let dir = libc::fdopendir(d);
                if dir.is_null() {
                    libc::close(d);
                    return out;
                }
                libc::rewinddir(dir);
                while out.len() < limit {
                    let e = libc::readdir(dir);
                    if e.is_null() {
                        break;
                    }
                    let raw = CStr::from_ptr((*e).d_name.as_ptr()).to_bytes();
                    if raw == b"." || raw == b".." {
                        continue;
                    }
                    if let Ok(s) = std::str::from_utf8(raw) {
                        out.push(s.to_string());
                    }
                }
                libc::closedir(dir);
            }
            out
        }

        /// The modification time of the regular file `name` here, never through a link.
        pub fn regular_mtime(&self, name: &str) -> Option<SystemTime> {
            let c = CString::new(name).ok()?;
            // SAFETY: `st` is written by `fstatat`; the descriptor and name are valid.
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            let r = unsafe {
                libc::fstatat(
                    self.0.as_raw_fd(),
                    c.as_ptr(),
                    &mut st,
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            };
            if r != 0 || (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
                return None;
            }
            let secs = st.st_mtime;
            let nsec = st.st_mtime_nsec.clamp(0, 999_999_999) as u32;
            Some(if secs >= 0 {
                SystemTime::UNIX_EPOCH + Duration::new(secs as u64, nsec)
            } else {
                SystemTime::UNIX_EPOCH
            })
        }

        /// Open the regular file `name` here for reading, never through a link.
        pub fn open_file(&self, name: &str) -> Option<File> {
            let c = CString::new(name).ok()?;
            // SAFETY: the descriptor is open and `c` is a valid NUL-terminated string.
            let fd = unsafe {
                libc::openat(
                    self.0.as_raw_fd(),
                    c.as_ptr(),
                    libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
                )
            };
            let f = File::from(owned(fd)?);
            f.metadata().ok()?.is_file().then_some(f)
        }
    }

    fn owned(fd: RawFd) -> Option<OwnedFd> {
        // SAFETY: `fd` is a fresh descriptor returned by open/openat, owned by nobody else.
        (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::path::{Path, PathBuf};

    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_SHARE_READ: u32 = 1;

    pub struct DirH {
        path: PathBuf,
        _pin: File,
    }

    fn pin(p: &Path) -> Option<(File, u32)> {
        let f = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(p)
            .ok()?;
        let a = f.metadata().ok()?.file_attributes();
        Some((f, a))
    }

    impl DirH {
        /// The root, by path (a link here is the user's own choice and is followed).
        pub fn open_root(p: &Path) -> Option<DirH> {
            let f = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(p)
                .ok()?;
            (f.metadata().ok()?.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0).then(|| DirH {
                path: p.to_path_buf(),
                _pin: f,
            })
        }

        /// A subdirectory opened as itself; a reparse point or a file is refused.
        pub fn child_dir(&self, name: &str) -> Option<DirH> {
            let path = self.path.join(name);
            let (f, a) = pin(&path)?;
            (a & FILE_ATTRIBUTE_REPARSE_POINT == 0 && a & FILE_ATTRIBUTE_DIRECTORY != 0)
                .then_some(DirH { path, _pin: f })
        }

        pub fn names(&self, limit: usize) -> Vec<String> {
            std::fs::read_dir(&self.path)
                .map(|rd| {
                    rd.take(limit)
                        .flatten()
                        .filter_map(|e| e.file_name().into_string().ok())
                        .collect()
                })
                .unwrap_or_default()
        }

        pub fn regular_mtime(&self, name: &str) -> Option<SystemTime> {
            let m = std::fs::symlink_metadata(self.path.join(name)).ok()?;
            (m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 && m.is_file())
                .then(|| m.modified().ok())?
        }

        pub fn open_file(&self, name: &str) -> Option<File> {
            let f = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(self.path.join(name))
                .ok()?;
            let m = f.metadata().ok()?;
            (m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 && m.is_file()).then_some(f)
        }
    }
}

use imp::DirH;

fn numeric_desc(d: &DirH, budget: &mut usize) -> Vec<(u32, String)> {
    let names = d.names(MAX_ENTRIES.min(*budget));
    *budget -= names.len();
    let mut v: Vec<(u32, String)> = names
        .into_iter()
        .filter_map(|n| Some((n.parse::<u32>().ok()?, n)))
        .collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.0));
    v
}

/// The `keep` most recently MODIFIED rollout files under `root`, newest first, opened. Date
/// folders are visited newest first until the entry budget runs out; a file in an older folder
/// that was just appended to (a resumed session) beats an untouched file in a newer one.
pub fn newest_rollout_files(
    root: &std::path::Path,
    keep: usize,
    max_entries: usize,
) -> Vec<(SystemTime, File)> {
    let Some(root) = DirH::open_root(root) else {
        return Vec::new();
    };
    let mut budget = max_entries;
    let mut best: Vec<(SystemTime, File)> = Vec::new();
    'walk: for (_, y) in numeric_desc(&root, &mut budget) {
        let Some(yd) = root.child_dir(&y) else {
            continue;
        };
        for (_, m) in numeric_desc(&yd, &mut budget) {
            let Some(md) = yd.child_dir(&m) else {
                continue;
            };
            for (_, d) in numeric_desc(&md, &mut budget) {
                let Some(dd) = md.child_dir(&d) else {
                    continue;
                };
                let names = dd.names(MAX_ENTRIES.min(budget));
                budget -= names.len();
                for n in names {
                    if !n.starts_with("rollout-") || !n.ends_with(".jsonl") {
                        continue;
                    }
                    let Some(t) = dd.regular_mtime(&n) else {
                        continue;
                    };
                    let beats_last = best.len() < keep || best.last().is_some_and(|b| t > b.0);
                    if !beats_last {
                        continue;
                    }
                    if let Some(f) = dd.open_file(&n) {
                        best.push((t, f));
                        best.sort_by_key(|x| std::cmp::Reverse(x.0));
                        best.truncate(keep);
                    }
                }
                if budget == 0 {
                    break 'walk;
                }
            }
            if budget == 0 {
                break 'walk;
            }
        }
        if budget == 0 {
            break 'walk;
        }
    }
    best
}
