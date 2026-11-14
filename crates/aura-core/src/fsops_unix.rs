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
pub(super) struct Dir(OwnedFd);

impl Dir {
    pub(super) fn root(p: &Path) -> Result<Dir> {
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
