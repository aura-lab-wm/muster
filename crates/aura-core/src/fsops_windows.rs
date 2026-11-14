//! Windows file operations for snapshot undo.
//!
//! Windows has no `openat`/`O_NOFOLLOW`, so the Unix design (descriptor-relative opens) cannot
//! be copied. What is done instead, for every component of a path below the work tree root:
//!
//! 1. the directory is opened with `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS`
//!    (so a symlink or junction is opened as itself, never followed);
//! 2. the attributes of the opened handle are inspected: `FILE_ATTRIBUTE_REPARSE_POINT` (a
//!    symlink, a junction, a mount point, OneDrive placeholder ...) is refused, as is a file where
//!    a directory should be;
//! 3. the handle is kept open with a share mode that omits `FILE_SHARE_DELETE`, so while the
//!    operation runs nobody can rename or delete that directory and put a link in its place.
//!
//! The check for each ancestor therefore happens immediately before the delete or write below
//! it, and holds until the operation finishes.
//!
//! Residual race, stated plainly: the leaf. Between "inspect the leaf" and "delete/create the
//! leaf" another process can replace the leaf itself. Deleting never follows (`remove_file` on a
//! symlink removes the link; `remove_dir` on a junction removes the junction), and creating uses
//! `CREATE_NEW | FILE_FLAG_OPEN_REPARSE_POINT`, which fails on an existing entry rather than
//! writing through it. What remains is that a process running as the same user, racing the
//! microseconds between our own calls, can make aura remove or create an entry of the wrong kind
//! *inside the work tree*. It cannot redirect a write outside the tree through an ancestor. The
//! work-tree root itself is whatever path the caller named; it is pinned but not required to be
//! free of reparse points (a user may legitimately keep a project under a junction).

use super::{components, Kind};
use anyhow::{anyhow, bail, Result};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::windows::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

/// A directory held open: no rename or delete of it is possible while this value lives.
pub(super) struct Dir {
    path: PathBuf,
    _pin: File,
}

fn open_dir_pinned(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

fn is_reparse(attrs: u32) -> bool {
    attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

fn is_dir(attrs: u32) -> bool {
    attrs & FILE_ATTRIBUTE_DIRECTORY != 0
}

fn name_str(name: &[u8]) -> Result<&str> {
    std::str::from_utf8(name).map_err(|_| anyhow!("path component is not valid UTF-8"))
}

impl Dir {
    pub(super) fn root(p: &Path) -> Result<Dir> {
        let f = open_dir_pinned(p).map_err(|e| anyhow!("cannot open {}: {e}", p.display()))?;
        let attrs = f.metadata()?.file_attributes();
        if !is_dir(attrs) {
            bail!("cannot open {}: not a directory", p.display());
        }
        Ok(Dir {
            path: p.to_path_buf(),
            _pin: f,
        })
    }

    /// Open a subdirectory without following a link. `Ok(None)` = it does not exist.
    fn open_sub(&self, name: &[u8]) -> Result<Option<Dir>> {
        let n = name_str(name)?;
        let path = self.path.join(n);
        let f = match open_dir_pinned(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => bail!("cannot open {n:?}: {e}"),
        };
        let attrs = f.metadata()?.file_attributes();
        if is_reparse(attrs) || !is_dir(attrs) {
            bail!(
                "refusing to go through {n:?}: it is a symlink, junction or reparse point, or a \
                 file, not a directory"
            );
        }
        Ok(Some(Dir { path, _pin: f }))
    }

    /// Remove the entry `name` itself (a file, a symlink, a junction or an empty directory when
    /// `dir`), never following it. `Ok(false)` = it was not there.
    fn unlink(&self, name: &[u8], dir: bool) -> std::io::Result<bool> {
        let n = std::str::from_utf8(name).map_err(|_| std::io::ErrorKind::InvalidInput)?;
        let path = self.path.join(n);
        let md = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        let attrs = md.file_attributes();
        let ft = md.file_type();
        if is_reparse(attrs) {
            // Removes the link, not its target. Directory symlinks and junctions need remove_dir.
            if ft.is_symlink_dir() || is_dir(attrs) {
                std::fs::remove_dir(&path)?;
            } else {
                std::fs::remove_file(&path)?;
            }
        } else if is_dir(attrs) {
            if !dir {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::IsADirectory,
                    "is a directory",
                ));
            }
            std::fs::remove_dir(&path)?;
        } else {
            clear_readonly(&path, &md);
            std::fs::remove_file(&path)?;
        }
        Ok(true)
    }

    fn mkdir(&self, name: &[u8]) -> Result<()> {
        let n = name_str(name)?;
        match std::fs::create_dir(self.path.join(n)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(e) => bail!("cannot create {n:?}: {e}"),
        }
    }
}

fn clear_readonly(path: &Path, md: &std::fs::Metadata) {
    let mut p = md.permissions();
    if p.readonly() {
        #[allow(clippy::permissions_set_readonly_false)]
        p.set_readonly(false);
        let _ = std::fs::set_permissions(path, p);
    }
}

/// Remove `path` (a file or link) below `root`, then any directories that became empty.
/// Every ancestor is opened as itself and refused if it is a reparse point.
pub(super) fn remove_below(root: &Dir, path: &str) -> Result<()> {
    let comps = components(path)?;
    let (leaf, dirs) = comps.split_last().expect("non-empty");
    let mut chain: Vec<Dir> = Vec::new();
    for c in dirs {
        let parent = chain.last().unwrap_or(root);
        match parent.open_sub(c)? {
            Some(d) => chain.push(d),
            None => return Ok(()), // already gone
        }
    }
    let parent = chain.last().unwrap_or(root);
    parent
        .unlink(leaf, false)
        .map_err(|e| anyhow!("cannot remove {path}: {e}"))?;
    // Empty parents, deepest first. A held handle blocks its own removal (no FILE_SHARE_DELETE),
    // so each directory is released before it is removed; its parent stays pinned.
    for name in dirs.iter().rev() {
        let held = chain.pop();
        drop(held);
        let parent = chain.last().unwrap_or(root);
        if parent.unlink(name, true).is_err() {
            break;
        }
    }
    Ok(())
}

/// Create `path` below `root` with `data`, replacing whatever is there, never through a link.
pub(super) fn write_below(root: &Dir, path: &str, kind: Kind, data: &[u8]) -> Result<()> {
    let comps = components(path)?;
    let (leaf, dirs) = comps.split_last().expect("non-empty");
    let mut chain: Vec<Dir> = Vec::new();
    for c in dirs {
        let parent = chain.last().unwrap_or(root);
        let d = match parent.open_sub(c) {
            Ok(Some(d)) => d,
            Ok(None) => {
                parent.mkdir(c)?;
                parent
                    .open_sub(c)?
                    .ok_or_else(|| anyhow!("directory vanished"))?
            }
            Err(_) => {
                // a link or file sits where the snapshot has a directory: replace that entry
                // itself (never following it), then make the directory.
                parent
                    .unlink(c, false)
                    .map_err(|e| anyhow!("cannot replace {:?}: {e}", String::from_utf8_lossy(c)))?;
                parent.mkdir(c)?;
                parent
                    .open_sub(c)?
                    .ok_or_else(|| anyhow!("directory vanished"))?
            }
        };
        chain.push(d);
    }
    let parent = chain.last().unwrap_or(root);
    match parent.unlink(leaf, false) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::IsADirectory => {
            parent
                .unlink(leaf, true)
                .map_err(|e| anyhow!("cannot replace directory {path}: {e}"))?;
        }
        Err(e) => bail!("cannot replace {path}: {e}"),
    }
    let full = parent.path.join(name_str(leaf)?);
    match kind {
        Kind::Symlink => {
            // Creating a symlink needs a privilege most users do not hold; git itself falls back
            // to a plain file holding the target when `core.symlinks` is false. So do we.
            let target = String::from_utf8_lossy(data).into_owned();
            let made = std::os::windows::fs::symlink_file(&target, &full);
            if made.is_err() {
                write_new(&full, target.as_bytes())
                    .map_err(|e| anyhow!("cannot create symlink {path}: {e}"))?;
            }
        }
        Kind::File { .. } => {
            write_new(&full, data).map_err(|e| anyhow!("cannot create {path}: {e}"))?;
        }
    }
    Ok(())
}

/// Create a new file: fails if the name exists (including as a link), and a link at the name is
/// opened as itself, never followed.
fn write_new(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    f.write_all(data)
}
