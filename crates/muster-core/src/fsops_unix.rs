//! Unix file operations that cannot be redirected by a symlink: every directory is held by file
//! descriptor and every component is opened relative to it with `O_NOFOLLOW`.

use super::{components, BlobInput, Kind, LeafGuard};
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
        Self::open_root(p, 0)
    }

    pub(super) fn worktree_root(p: &Path) -> Result<Dir> {
        Self::open_root(p, libc::O_NOFOLLOW)
    }

    fn open_root(p: &Path, extra: libc::c_int) -> Result<Dir> {
        let c = cstr(p.as_os_str().as_bytes())?;
        // SAFETY: plain open(2) on a NUL-terminated path.
        let fd = unsafe {
            libc::open(
                c.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | extra,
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

    fn open_dir_at(&self, name: &[u8]) -> std::io::Result<Dir> {
        let c = CString::new(name).map_err(|_| std::io::ErrorKind::InvalidInput)?;
        // SAFETY: openat relative to a held directory fd, with a NUL-terminated name.
        let fd = unsafe {
            libc::openat(
                self.fd(),
                c.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(errno());
        }
        // SAFETY: this call owns the descriptor returned by openat.
        Ok(Dir(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    fn open_sub(&self, name: &[u8]) -> Result<Option<Dir>> {
        match self.open_dir_at(name) {
            Ok(dir) => Ok(Some(dir)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) if matches!(e.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) => bail!(
                "refusing to go through {:?}: it is a symlink or a file, not a directory",
                String::from_utf8_lossy(name)
            ),
            Err(e) => Err(e.into()),
        }
    }

    pub(super) fn capture_parent(&self, name: &[u8]) -> Result<Option<Dir>> {
        // A tracked directory may now be a file or a link. Its former children are absent.
        match self.open_dir_at(name) {
            Ok(dir) => Ok(Some(dir)),
            Err(e)
                if matches!(
                    e.raw_os_error(),
                    Some(libc::ENOENT | libc::ENOTDIR | libc::ELOOP)
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(e.into()),
        }
    }

    pub(super) fn capture_leaf(&self, name: &[u8]) -> Result<Option<BlobInput>> {
        let c = cstr(name)?;
        // SAFETY: fstatat initializes stat on success and never follows the leaf link.
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        if unsafe {
            libc::fstatat(
                self.fd(),
                c.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } < 0
        {
            let e = errno();
            return if e.kind() == std::io::ErrorKind::NotFound {
                Ok(None)
            } else {
                Err(e.into())
            };
        }
        // SAFETY: fstatat succeeded above.
        let mode = unsafe { stat.assume_init() }.st_mode & libc::S_IFMT;
        match mode {
            libc::S_IFLNK => {
                let mut target = vec![0u8; 256];
                loop {
                    // SAFETY: writable buffer of the supplied length; readlinkat reads link text.
                    let size = unsafe {
                        libc::readlinkat(
                            self.fd(),
                            c.as_ptr(),
                            target.as_mut_ptr().cast(),
                            target.len(),
                        )
                    };
                    if size < 0 {
                        return Err(errno().into());
                    }
                    if (size as usize) < target.len() {
                        target.truncate(size as usize);
                        return Ok(Some(BlobInput::Link(target)));
                    }
                    target.resize(target.len() * 2, 0);
                }
            }
            libc::S_IFREG => {
                // SAFETY: openat is relative to the pinned parent; an exchanged link is refused.
                let fd = unsafe {
                    libc::openat(
                        self.fd(),
                        c.as_ptr(),
                        libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    )
                };
                if fd < 0 {
                    return Err(errno().into());
                }
                // SAFETY: this openat returned a fresh descriptor.
                let file = unsafe { std::fs::File::from_raw_fd(fd) };
                if !file.metadata()?.is_file() {
                    bail!("snapshot entry changed while opening it");
                }
                Ok(Some(BlobInput::File(file)))
            }
            libc::S_IFDIR => Ok(None),
            _ => Ok(Some(BlobInput::Special)),
        }
    }

    /// What is at `name` in this directory, from `fstatat(AT_SYMLINK_NOFOLLOW)` relative to the
    /// held descriptor: the entry itself (a link is not followed), and nothing is opened.
    pub(super) fn stat_leaf(&self, name: &[u8]) -> Result<Leaf> {
        let c = cstr(name)?;
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: fstatat initializes stat on success and never follows the leaf link.
        if unsafe {
            libc::fstatat(
                self.fd(),
                c.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } < 0
        {
            let e = errno();
            return if e.kind() == std::io::ErrorKind::NotFound {
                Ok(Leaf::Absent)
            } else {
                Err(e.into())
            };
        }
        // SAFETY: fstatat succeeded above.
        let stat = unsafe { stat.assume_init() };
        Ok(match stat.st_mode & libc::S_IFMT {
            libc::S_IFREG => Leaf::File(stat),
            libc::S_IFLNK => Leaf::Link(stat),
            libc::S_IFDIR => Leaf::Directory,
            _ => Leaf::Special,
        })
    }

    /// Open the regular file `name` for reading, relative to the held descriptor, as
    /// [`Dir::capture_leaf`] does: `O_NOFOLLOW` (an exchanged link is refused), `O_NONBLOCK` (a
    /// FIFO swapped in opens at once), and anything but a regular file once opened is an error.
    pub(super) fn open_leaf_file(&self, name: &[u8]) -> Result<std::fs::File> {
        let c = cstr(name)?;
        // SAFETY: openat is relative to the pinned parent; an exchanged link is refused.
        let fd = unsafe {
            libc::openat(
                self.fd(),
                c.as_ptr(),
                libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(errno().into());
        }
        // SAFETY: this openat returned a fresh descriptor.
        let file = unsafe { std::fs::File::from_raw_fd(fd) };
        if !file.metadata()?.is_file() {
            bail!("snapshot entry changed while opening it");
        }
        Ok(file)
    }

    /// The text of the symlink `name` in this directory (`readlinkat`, which never follows it).
    pub(super) fn read_leaf_link(&self, name: &[u8]) -> Result<Vec<u8>> {
        let c = cstr(name)?;
        let mut target = vec![0u8; 256];
        loop {
            // SAFETY: writable buffer of the supplied length; readlinkat reads link text.
            let size = unsafe {
                libc::readlinkat(
                    self.fd(),
                    c.as_ptr(),
                    target.as_mut_ptr().cast(),
                    target.len(),
                )
            };
            if size < 0 {
                return Err(errno().into());
            }
            if (size as usize) < target.len() {
                target.truncate(size as usize);
                return Ok(target);
            }
            target.resize(target.len() * 2, 0);
        }
    }

    /// `fstat` of the held directory itself.
    pub(super) fn stat_self(&self) -> Result<libc::stat> {
        fstat_fd(self.fd()).map_err(Into::into)
    }

    /// Whether the filesystem holding this directory keeps stat data a snapshot may trust in
    /// place of reading a file (`snapshot_cache.rs`): a local filesystem that stamps every change
    /// of a file with a status-change time from this machine's clock and keeps inode numbers.
    /// Network filesystems (their times come from another clock), FUSE (whatever its daemon
    /// reports), FAT and exFAT (no status-change time: what is shown is the modification time
    /// or the creation time, which a writer can set back) and anything unknown are not.
    pub(super) fn keeps_trusted_stat(&self) -> bool {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            let mut s = std::mem::MaybeUninit::<libc::statfs>::uninit();
            // SAFETY: fstatfs on a descriptor we hold initializes the buffer on success.
            if unsafe { libc::fstatfs(self.fd(), s.as_mut_ptr()) } != 0 {
                return false;
            }
            // SAFETY: fstatfs succeeded above.
            let s = unsafe { s.assume_init() };
            // The field's width and sign differ between targets; the magic numbers are 32-bit.
            let magic = (s.f_type as u64) & 0xffff_ffff;
            matches!(
                magic,
                0xef53 // ext2, ext3, ext4
                    | 0x5846_5342 // xfs
                    | 0x9123_683e // btrfs
                    | 0x0102_1994 // tmpfs
                    | 0xf2f5_2010 // f2fs
                    | 0x2fc1_2fc1 // zfs
                    | 0xca45_1a4e // bcachefs
                    | 0x794c_7630 // overlayfs (a copy-up gives the file a new inode or new times)
            )
        }
        #[cfg(target_vendor = "apple")]
        {
            let mut s = std::mem::MaybeUninit::<libc::statfs>::uninit();
            // SAFETY: fstatfs on a descriptor we hold initializes the buffer on success.
            if unsafe { libc::fstatfs(self.fd(), s.as_mut_ptr()) } != 0 {
                return false;
            }
            // SAFETY: fstatfs succeeded above.
            let s = unsafe { s.assume_init() };
            let name: Vec<u8> = s
                .f_fstypename
                .iter()
                .take_while(|c| **c != 0)
                .map(|c| *c as u8)
                .collect();
            matches!(name.as_slice(), b"apfs" | b"hfs")
        }
        #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
        {
            false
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

/// What [`Dir::stat_leaf`] found at a name, with the entry's own stat data where it matters.
pub(super) enum Leaf {
    Absent,
    Directory,
    /// A FIFO, socket or device: never read.
    Special,
    File(libc::stat),
    Link(libc::stat),
}

/// `fstat` of an open descriptor.
pub(super) fn fstat_fd(fd: RawFd) -> std::io::Result<libc::stat> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: fstat on a descriptor the caller holds initializes stat on success.
    if unsafe { libc::fstat(fd, stat.as_mut_ptr()) } < 0 {
        return Err(errno());
    }
    // SAFETY: fstat succeeded above.
    Ok(unsafe { stat.assume_init() })
}

/// Remove `path` (a file or symlink) below `root`, then any directories that became empty.
/// Every ancestor is opened with `O_NOFOLLOW`; a symlinked ancestor is an error, not followed.
pub(super) fn remove_checked(root: &Dir, path: impl AsRef<[u8]>, guard: &LeafGuard) -> Result<()> {
    let bytes = path.as_ref();
    let path = String::from_utf8_lossy(bytes);
    let comps = components(bytes)?;
    let (leaf, dirs) = comps.split_last().expect("non-empty");
    let mut chain: Vec<Dir> = Vec::new();
    for c in dirs {
        let parent = chain.last().unwrap_or(root);
        match parent.open_sub(c)? {
            Some(d) => chain.push(d),
            None => bail!("parent directory disappeared since undo was planned"),
        }
    }
    let parent = chain.last().unwrap_or(root);
    guard.verify(parent, leaf)?;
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
#[cfg(test)]
pub(super) fn write_below(
    root: &Dir,
    path: impl AsRef<[u8]>,
    kind: Kind,
    data: &[u8],
) -> Result<()> {
    write_checked(root, path, kind, data, &LeafGuard::unchecked())
}

pub(super) fn write_checked(
    root: &Dir,
    path: impl AsRef<[u8]>,
    kind: Kind,
    data: &[u8],
    guard: &LeafGuard,
) -> Result<()> {
    let bytes = path.as_ref();
    let path = String::from_utf8_lossy(bytes);
    let comps = components(bytes)?;
    let (leaf, dirs) = comps.split_last().expect("non-empty");
    let mut chain: Vec<Dir> = Vec::new();
    for c in dirs {
        let parent = chain.last().unwrap_or(root);
        let d = match parent.open_sub(c)? {
            Some(d) => d,
            None => {
                parent.mkdir(c)?;
                parent
                    .open_sub(c)?
                    .ok_or_else(|| anyhow!("directory vanished"))?
            }
        };
        chain.push(d);
    }
    let parent = chain.last().unwrap_or(root);
    replace_leaf(parent, leaf, kind, data, guard)
        .map_err(|e| anyhow!("cannot restore {path}: {e}"))?;
    Ok(())
}

// Test hook: make the restore fail at a named stage, to prove the temp file never survives.
#[cfg(test)]
thread_local! {
    pub(super) static FAIL_AT: std::cell::Cell<Option<&'static str>> =
        const { std::cell::Cell::new(None) };
}

fn inject(stage: &'static str) -> std::io::Result<()> {
    #[cfg(test)]
    if FAIL_AT.with(|f| f.get()) == Some(stage) {
        return Err(std::io::Error::other(format!(
            "injected failure at {stage}"
        )));
    }
    let _ = stage;
    Ok(())
}

/// 128 random bits from the kernel, so a temp name cannot be guessed or pre-planted.
fn random_hex() -> std::io::Result<String> {
    use std::io::Read;
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// Put `data` at `leaf` in `parent` so a reader sees either the old entry or the new complete
/// one, never a missing or partial file: build it under a fresh unpredictable name in the SAME
/// directory (`O_CREAT|O_EXCL|O_NOFOLLOW`, written, `fsync`ed), then `renameat` it over the
/// target. The temp entry is removed on every error path. All of it is relative to `parent`.
fn replace_leaf(
    parent: &Dir,
    leaf: &[u8],
    kind: Kind,
    data: &[u8],
    guard: &LeafGuard,
) -> std::io::Result<()> {
    let target = CString::new(leaf).map_err(|_| std::io::ErrorKind::InvalidInput)?;
    let mut attempts = 0;
    let (tmp_name, tmp) = loop {
        let name = format!(".muster-restore-{}.tmp", random_hex()?);
        let c = CString::new(name.as_bytes()).expect("hex has no NUL");
        let r = match kind {
            Kind::Symlink => {
                let t = CString::new(data).map_err(|_| std::io::ErrorKind::InvalidInput)?;
                // SAFETY: symlinkat relative to a held directory fd; it never follows.
                if unsafe { libc::symlinkat(t.as_ptr(), parent.fd(), c.as_ptr()) } == 0 {
                    Ok(None)
                } else {
                    Err(errno())
                }
            }
            Kind::File { .. } => {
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
                    Err(errno())
                } else {
                    // SAFETY: fresh descriptor we own.
                    Ok(Some(unsafe { std::fs::File::from_raw_fd(fd) }))
                }
            }
        };
        match r {
            Ok(f) => break (c, f),
            Err(e) if e.raw_os_error() == Some(libc::EEXIST) && attempts < 8 => attempts += 1,
            Err(e) => return Err(e),
        }
    };
    let built = (|| -> std::io::Result<()> {
        if let (Kind::File { exec }, Some(mut f)) = (kind, tmp) {
            use std::io::Write;
            f.write_all(data)?;
            inject("after_write")?;
            f.set_permissions(std::fs::Permissions::from_mode(if exec {
                0o755
            } else {
                0o644
            }))?;
            f.sync_all()?;
        }
        inject("before_rename")?;
        guard.verify(parent, leaf)?;
        if !guard.replace {
            return publish_absent(parent, &tmp_name, &target);
        }
        let rename = || {
            // SAFETY: renameat inside one held directory fd; replaces the entry, never follows.
            if unsafe {
                libc::renameat(parent.fd(), tmp_name.as_ptr(), parent.fd(), target.as_ptr())
            } == 0
            {
                Ok(())
            } else {
                Err(errno())
            }
        };
        match rename() {
            Err(e) if e.raw_os_error() == Some(libc::EISDIR) => {
                // a directory sits at the name: remove it (empty only), then swap in
                guard.verify(parent, leaf)?;
                parent.unlink(leaf, true)?;
                publish_absent(parent, &tmp_name, &target)
            }
            r => r,
        }
    })();
    if built.is_err() {
        // SAFETY: unlinkat relative to a held directory fd; the temp name is ours.
        unsafe { libc::unlinkat(parent.fd(), tmp_name.as_ptr(), 0) };
    } else {
        // SAFETY: fsync on a descriptor we hold; best effort for rename durability.
        unsafe { libc::fsync(parent.fd()) };
    }
    built
}

/// Publish a staged file or symlink only if its destination is absent.
fn publish_absent(parent: &Dir, staged: &CString, target: &CString) -> std::io::Result<()> {
    let dir = parent.fd();
    // SAFETY: the names are NUL-terminated and relative to the held directory.
    #[cfg(target_vendor = "apple")]
    let result = unsafe {
        libc::renameatx_np(
            dir,
            staged.as_ptr(),
            dir,
            target.as_ptr(),
            libc::RENAME_EXCL,
        )
    };
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            dir,
            staged.as_ptr(),
            dir,
            target.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
    let result = unsafe {
        // linkat with zero flags links the staged entry itself, including a symlink.
        libc::linkat(dir, staged.as_ptr(), dir, target.as_ptr(), 0)
    };
    if result != 0 {
        return Err(errno());
    }
    #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
    parent.unlink(staged.as_bytes(), false)?;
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
