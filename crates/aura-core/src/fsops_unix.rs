//! Unix file operations that cannot be redirected by a symlink: every directory is held by file
//! descriptor and every component is opened relative to it with `O_NOFOLLOW`.

use super::{components, Kind};
use anyhow::{anyhow, bail, Result};
use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn cstr(b: &[u8]) -> Result<CString> {
    CString::new(b).map_err(|_| anyhow!("path component holds a NUL"))
}

fn errno() -> std::io::Error {
    std::io::Error::last_os_error()
}

/// A directory held open by descriptor. Components below it are opened relative to it with
/// `O_NOFOLLOW`, so what was checked is what is used.
pub(crate) struct Dir(OwnedFd);

impl Dir {
    pub(crate) fn root(p: &Path) -> Result<Dir> {
        let c = cstr(p.as_os_str().as_bytes())?;
        // SAFETY: plain open(2) on a NUL-terminated path.
        let fd = unsafe {
            libc::open(
                c.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            bail!("cannot open {}: {}", p.display(), errno());
        }
        // SAFETY: fd is a fresh descriptor we own.
        Ok(Dir(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    fn fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }

    /// Open a subdirectory without following a symlink. `Ok(None)` = it does not exist.
    fn open_sub(&self, name: &[u8]) -> Result<Option<Dir>> {
        let c = cstr(name)?;
        // SAFETY: openat relative to a held directory fd.
        let fd = unsafe {
            libc::openat(
                self.fd(),
                c.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd >= 0 {
            // SAFETY: fresh descriptor.
            return Ok(Some(Dir(unsafe { OwnedFd::from_raw_fd(fd) })));
        }
        let e = errno();
        match e.raw_os_error() {
            Some(libc::ENOENT) => Ok(None),
            // ELOOP: a symlink is there. ENOTDIR: a file is there.
            Some(libc::ELOOP) | Some(libc::ENOTDIR) => bail!(
                "refusing to go through {:?}: it is a symlink or a file, not a directory",
                String::from_utf8_lossy(name)
            ),
            _ => bail!("cannot open {:?}: {e}", String::from_utf8_lossy(name)),
        }
    }

    fn unlink(&self, name: &[u8], dir: bool) -> std::io::Result<()> {
        let c = CString::new(name).map_err(|_| std::io::ErrorKind::InvalidInput)?;
        // SAFETY: unlinkat relative to a held directory fd; it never follows the final component.
        let r = unsafe {
            libc::unlinkat(
                self.fd(),
                c.as_ptr(),
                if dir { libc::AT_REMOVEDIR } else { 0 },
            )
        };
        if r == 0 {
            Ok(())
        } else {
            Err(errno())
        }
    }

    fn mkdir(&self, name: &[u8]) -> Result<()> {
        let c = cstr(name)?;
        // SAFETY: mkdirat relative to a held directory fd.
        if unsafe { libc::mkdirat(self.fd(), c.as_ptr(), 0o755) } != 0 {
            let e = errno();
            if e.raw_os_error() != Some(libc::EEXIST) {
                bail!("cannot create {:?}: {e}", String::from_utf8_lossy(name));
            }
        }
        Ok(())
    }
}

/// Remove `path` (a file or symlink) below `root`, then any directories that became empty.
/// Every ancestor is opened with `O_NOFOLLOW`; a symlinked ancestor is an error, not followed.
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
    match parent.unlink(leaf, false) {
        Ok(()) => {}
        Err(e) if e.raw_os_error() == Some(libc::ENOENT) => {}
        Err(e) => bail!("cannot remove {path}: {e}"),
    }
    for (i, name) in dirs.iter().enumerate().rev() {
        let parent = if i == 0 { root } else { &chain[i - 1] };
        if parent.unlink(name, true).is_err() {
            break;
        }
    }
    Ok(())
}

/// Create `path` below `root` with `data`, replacing whatever is there, never through a symlink.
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
                // a symlink or file sits where the snapshot has a directory: replace that entry
                // itself (unlinkat does not follow it), then make the directory.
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
    if let Err(e) = parent.unlink(leaf, false) {
        match e.raw_os_error() {
            Some(libc::ENOENT) => {}
            Some(libc::EISDIR) | Some(libc::EPERM) => parent
                .unlink(leaf, true)
                .map_err(|e| anyhow!("cannot replace directory {path}: {e}"))?,
            _ => bail!("cannot replace {path}: {e}"),
        }
    }
    let c = cstr(leaf)?;
    match kind {
        Kind::Symlink => {
            let t = cstr(data)?;
            // SAFETY: symlinkat relative to a held directory fd.
            if unsafe { libc::symlinkat(t.as_ptr(), parent.fd(), c.as_ptr()) } != 0 {
                bail!("cannot create symlink {path}: {}", errno());
            }
        }
        Kind::File { exec } => {
            // SAFETY: openat with O_EXCL|O_NOFOLLOW relative to a held directory fd.
            let fd = unsafe {
                libc::openat(
                    parent.fd(),
                    c.as_ptr(),
                    libc::O_WRONLY
                        | libc::O_CREAT
                        | libc::O_EXCL
                        | libc::O_NOFOLLOW
                        | libc::O_CLOEXEC,
                    0o600 as libc::c_uint,
                )
            };
            if fd < 0 {
                bail!("cannot create {path}: {}", errno());
            }
            // SAFETY: fresh descriptor we own.
            let mut f = unsafe { std::fs::File::from_raw_fd(fd) };
            use std::io::Write;
            f.write_all(data)?;
            f.set_permissions(std::fs::Permissions::from_mode(if exec {
                0o755
            } else {
                0o644
            }))?;
        }
    }
    Ok(())
}

/// How [`Chain::open_file`] opens a file.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Open {
    /// Read only.
    Read,
    /// Read, and append (created 0600 when missing).
    Append,
}

/// A directory reached from a root by going down named subdirectories, each opened relative to
/// the one above with `O_NOFOLLOW` and held by descriptor. A file opened through it is the file
/// in the directory that was checked, whatever happens to the path afterwards.
pub(crate) struct Chain {
    root: Dir,
    dirs: Vec<Dir>,
}

/// Go down `names` from `root`. `create`: missing directories are made private (0700), and every
/// directory on the way is narrowed to 0700. `Ok(None)` = a directory is missing (and `create` is
/// off). A symlink, a file or anything but a directory in the way is an error, never followed.
pub(crate) fn open_chain(root: &Path, names: &[&str], create: bool) -> Result<Option<Chain>> {
    let mut ch = Chain {
        root: Dir::root(root)?,
        dirs: Vec::new(),
    };
    for n in names {
        let parent = ch.dirs.last().unwrap_or(&ch.root);
        let b = n.as_bytes();
        let d = match parent.open_sub(b)? {
            Some(d) => d,
            None if create => {
                let c = cstr(b)?;
                // SAFETY: mkdirat relative to a held directory fd.
                if unsafe { libc::mkdirat(parent.fd(), c.as_ptr(), 0o700) } != 0 {
                    let e = errno();
                    if e.raw_os_error() != Some(libc::EEXIST) {
                        bail!("cannot create {n:?}: {e}");
                    }
                }
                parent
                    .open_sub(b)?
                    .ok_or_else(|| anyhow!("directory vanished"))?
            }
            None => return Ok(None),
        };
        if create {
            // SAFETY: fchmod on a descriptor we hold.
            if unsafe { libc::fchmod(d.fd(), 0o700) } != 0 {
                bail!("cannot make {n:?} private: {}", errno());
            }
        }
        ch.dirs.push(d);
    }
    Ok(Some(ch))
}

impl Chain {
    /// Open `name` in the last directory without following a link and without ever blocking on
    /// it (`O_NONBLOCK`: a FIFO opens at once). Anything but a regular file is refused.
    pub(crate) fn open_file(&self, name: &str, how: Open) -> std::io::Result<std::fs::File> {
        let leaf = self.dirs.last().unwrap_or(&self.root);
        let c = CString::new(name).map_err(|_| std::io::ErrorKind::InvalidInput)?;
        let mut flags = libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
        flags |= match how {
            Open::Read => libc::O_RDONLY,
            Open::Append => libc::O_RDWR | libc::O_APPEND | libc::O_CREAT,
        };
        // SAFETY: openat relative to a held directory fd.
        let fd = unsafe { libc::openat(leaf.fd(), c.as_ptr(), flags, 0o600 as libc::c_uint) };
        if fd < 0 {
            return Err(errno());
        }
        // SAFETY: fresh descriptor we own.
        let f = unsafe { std::fs::File::from_raw_fd(fd) };
        if !f.metadata()?.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{name} is not a regular file"),
            ));
        }
        Ok(f)
    }
}
