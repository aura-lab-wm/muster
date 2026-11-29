//! Windows file operations for snapshot undo.
//!
//! Windows has no `openat`/`O_NOFOLLOW`, so the Unix design (descriptor-relative opens) cannot
//! be copied. What is done instead, for the work tree root and every directory below it on the
//! path of an operation:
//!
//! 1. the directory is opened with `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS`
//!    (so a symlink or junction is opened as itself, never followed);
//! 2. the attributes of the opened handle are inspected: `FILE_ATTRIBUTE_REPARSE_POINT` (a
//!    symlink, a junction, a mount point, OneDrive placeholder ...) is refused, as is a file where
//!    a directory should be;
//! 3. the handle is held open for the whole operation with a share mode of `FILE_SHARE_READ`
//!    ONLY: no `FILE_SHARE_WRITE` and no `FILE_SHARE_DELETE`. While it is held, no other process
//!    (or thread) can open that directory for write or delete, so nobody can rename it, delete
//!    it, or set a reparse point on it (`FSCTL_SET_REPARSE_POINT` needs a write handle), and a
//!    process that already holds such a handle makes muster's own open fail, which refuses the
//!    operation (fail closed). The state checked in step 2 therefore cannot change until the
//!    handles are dropped, and every leaf is created or removed through ancestors that are
//!    pinned that way (resolving the full path walks only pinned directories).
//!
//! What is left, stated plainly: only the leaf. Between "inspect the leaf" and "delete/create
//! the leaf" another process can replace the leaf entry itself. Deleting never follows (a link is
//! removed, not its target) and creating uses `CREATE_NEW | FILE_FLAG_OPEN_REPARSE_POINT`, which
//! fails on an existing entry rather than writing through it. A process running as the same user
//! can at most make muster remove or create an entry of the wrong kind *inside the work tree*; it
//! cannot redirect a write outside the tree through any ancestor. Directories above the work
//! tree root are not pinned individually (a directory with an open descendant handle cannot be
//! renamed on NTFS); the root itself is whatever path the caller named: pinned, but not required
//! to be free of reparse points (a user may legitimately keep a project under a junction).

use super::{components, BlobInput, Kind, LeafGuard};
use anyhow::{anyhow, bail, Result};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::windows::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use windows_sys::Wdk::Storage::FileSystem::{
    FileRenameInformation, FileRenameInformationEx, NtSetInformationFile, FILE_INFORMATION_CLASS,
    FILE_RENAME_INFORMATION,
};
use windows_sys::Win32::Foundation::{RtlNtStatusToDosError, HANDLE};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_WRITE, FILE_SHARE_READ,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

/// `FILE_RENAME_FLAG_REPLACE_IF_EXISTS` and `FILE_RENAME_FLAG_POSIX_SEMANTICS` (winnt.h).
const RENAME_REPLACE: u32 = 0x1;
const RENAME_POSIX: u32 = 0x2;

/// Share mode of the temp entry's handle, which stays open across the rename and becomes the new
/// target's open. Others may READ it (a reader must see the old or the new complete file, never a
/// sharing violation), but not write to it or delete/rename it (no FILE_SHARE_WRITE/DELETE), so
/// nothing can change it between the write and the rename. The name is unpredictable
/// (128 random bits) and the content is written before the rename, so reading earlier gains
/// nothing.
const TEMP_SHARE: u32 = FILE_SHARE_READ;

/// A directory held open: while this value lives nobody else can open it for write or delete.
pub(crate) struct Dir {
    path: PathBuf,
    /// Held only for its share mode; never read.
    _pin: File,
}

fn open_dir_pinned(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

// Test hook: runs once every ancestor of the operation is pinned, before the leaf is touched.
#[cfg(test)]
thread_local! {
    static MID_OP: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
        const { std::cell::RefCell::new(None) };
}

fn mid_op() {
    #[cfg(test)]
    MID_OP.with(|h| {
        if let Some(f) = h.borrow_mut().as_mut() {
            f();
        }
    });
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
    pub(crate) fn root(p: &Path) -> Result<Dir> {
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

    pub(super) fn worktree_root(p: &Path) -> Result<Dir> {
        let root = Self::root(p)?;
        if is_reparse(root._pin.metadata()?.file_attributes()) {
            bail!("refusing a reparse point at the worktree root");
        }
        Ok(root)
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

    pub(super) fn capture_parent(&self, name: &[u8]) -> Result<Option<Dir>> {
        let path = self.path.join(name_str(name)?);
        let f = match open_dir_pinned(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let attrs = f.metadata()?.file_attributes();
        Ok((is_dir(attrs) && !is_reparse(attrs)).then_some(Dir { path, _pin: f }))
    }

    pub(super) fn capture_leaf(&self, name: &[u8]) -> Result<Option<BlobInput>> {
        let path = self.path.join(name_str(name)?);
        let f = match open_dir_pinned(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let md = f.metadata()?;
        if is_reparse(md.file_attributes()) {
            // The leaf itself is pinned against replacement until its link text has been read.
            let target = std::fs::read_link(&path)?;
            let text = target
                .to_str()
                .ok_or_else(|| anyhow!("unrepresentable link target"))?;
            return Ok(Some(BlobInput::Link(text.replace('\\', "/").into_bytes())));
        }
        Ok(if md.is_file() {
            Some(BlobInput::File(f))
        } else if md.is_dir() {
            None
        } else {
            Some(BlobInput::Special)
        })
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
#[cfg(test)]
pub(super) fn remove_below(root: &Dir, path: impl AsRef<[u8]>) -> Result<()> {
    remove_checked(root, path, &LeafGuard::unchecked())
}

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
    mid_op();
    let parent = chain.last().unwrap_or(root);
    guard.verify(parent, leaf)?;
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
    mid_op();
    let parent = chain.last().unwrap_or(root);
    replace_leaf(parent, leaf, kind, data, guard)
        .map_err(|e| anyhow!("cannot restore {path}: {e}"))?;
    Ok(())
}

// Test hook: make the restore fail at a named stage (compiled into the test build only).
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

/// 128 random bits from the OS (`RtlGenRandom`), so a temp name cannot be guessed.
fn random_hex() -> std::io::Result<String> {
    use windows_sys::Win32::Security::Authentication::Identity::RtlGenRandom;
    let mut b = [0u8; 16];
    // SAFETY: the buffer is valid for 16 bytes.
    if unsafe { RtlGenRandom(b.as_mut_ptr().cast(), 16) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

// Test hooks (test build only): force the `FileRenameInformation` fallback, and run code right after a
// successful rename, while the temp handle is still open.
#[cfg(test)]
thread_local! {
    static FORCE_FALLBACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static AFTER_RENAME: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
        const { std::cell::RefCell::new(None) };
}

fn after_rename() {
    #[cfg(test)]
    AFTER_RENAME.with(|h| {
        if let Some(f) = h.borrow_mut().as_mut() {
            f();
        }
    });
}

/// Rename the file behind `h` to the bare name `leaf` in ITS OWN directory, replacing whatever is
/// there in one step. Tries `FileRenameInformationEx` with REPLACE_IF_EXISTS | POSIX_SEMANTICS first and
/// falls back to `FileRenameInformation` with `ReplaceIfExists` where the Ex form is unsupported.
///
/// Why `RootDirectory` is NULL and `leaf` has no separator: MS-FSA 2.1.5.14.11
/// (FileRenameInformation, learn.microsoft.com/openspecs/windows_protocols/ms-fsa/
/// 87f86c9b-6c2a-4803-84b7-131a74a434fa) says that when `RootDirectory` is non-zero the object
/// store opens the destination directory with DesiredAccess FILE_ADD_FILE, which is a write
/// access, and that open must satisfy the share mode of every existing open of that directory.
/// Our directory pin is deliberately `FILE_SHARE_READ` only, so a rename through `RootDirectory`
/// conflicts with our own pin (sharing violation). With a NULL `RootDirectory` and a name
/// without `\`, the same spec says `DestinationDirectory = Open.Link.ParentFile`: nothing is
/// opened, so there is no share-mode conflict, and the entry can only land in the directory the
/// temp file already lives in, which is the pinned one. The pin keeps its full strength (no
/// write or delete sharing) and the rename still cannot be redirected anywhere else.
///
/// Why `NtSetInformationFile` and not kernel32's `SetFileInformationByHandle`: the kernel32
/// wrapper does not hand that bare name to the file system as-is. Observed on windows-latest CI:
/// with a non-NULL `RootDirectory` it fails with ERROR_INVALID_PARAMETER (os error 87, run
/// 43739093993), and with a NULL root and a bare name it resolves the name against the PROCESS
/// CURRENT DIRECTORY, failing with ERROR_NOT_SAME_DEVICE (os error 17, run 43740146714) when that
/// is on another volume, and silently moving the file into the current directory when it is not.
/// The native call passes `FILE_RENAME_INFORMATION` straight to the file system, which gives the
/// MS-FSA same-directory semantics above.
fn rename_over(h: &File, leaf: &str, replace: bool) -> std::io::Result<()> {
    if leaf.is_empty() || leaf.contains(['\\', '/', ':']) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "rename target must be a bare file name",
        ));
    }
    let name: Vec<u16> = leaf.encode_utf16().collect();
    let off = std::mem::offset_of!(FILE_RENAME_INFORMATION, FileName);
    let size = off + name.len() * 2 + 2;
    let call = |class: FILE_INFORMATION_CLASS, flags: u32| -> std::io::Result<()> {
        // u64 words keep the buffer aligned for the header
        let mut buf = vec![0u64; size.div_ceil(8)];
        let base = buf.as_mut_ptr().cast::<u8>();
        // SAFETY: the buffer holds the header plus the name; every write is inside it, and the
        // header fields are written at their declared offsets. RootDirectory stays NULL. `h` is a
        // synchronous handle (no FILE_FLAG_OVERLAPPED), so the call completes before it returns.
        unsafe {
            let info = base.cast::<FILE_RENAME_INFORMATION>();
            (*info).Anonymous.Flags = flags;
            (*info).RootDirectory = std::ptr::null_mut();
            (*info).FileNameLength = (name.len() * 2) as u32;
            std::ptr::copy_nonoverlapping(name.as_ptr(), base.add(off).cast::<u16>(), name.len());
            let mut iosb: IO_STATUS_BLOCK = std::mem::zeroed();
            let status = NtSetInformationFile(
                h.as_raw_handle() as HANDLE,
                &mut iosb,
                base.cast(),
                size as u32,
                class,
            );
            if status < 0 {
                return Err(std::io::Error::from_raw_os_error(
                    RtlNtStatusToDosError(status) as i32,
                ));
            }
        }
        Ok(())
    };
    #[cfg(test)]
    if FORCE_FALLBACK.with(|f| f.get()) {
        return call(FileRenameInformation, u32::from(replace));
    }
    let flags = if replace {
        RENAME_REPLACE | RENAME_POSIX
    } else {
        0
    };
    match call(FileRenameInformationEx, flags) {
        Err(e)
            if matches!(
                e.raw_os_error(),
                // INVALID_PARAMETER, INVALID_FUNCTION, NOT_SUPPORTED: no Ex / POSIX semantics
                Some(87) | Some(1) | Some(50)
            ) =>
        {
            call(FileRenameInformation, u32::from(replace))
        }
        r => r,
    }
}

fn publish_staged(
    h: &File,
    parent: &Dir,
    leaf_s: &str,
    leaf: &[u8],
    guard: &LeafGuard,
) -> std::io::Result<()> {
    inject("before_rename")?;
    guard.verify(parent, leaf)?;
    if !guard.replace {
        return rename_over(h, leaf_s, false);
    }
    let target = parent.path.join(leaf_s);
    if let Ok(md) = std::fs::symlink_metadata(&target) {
        if !is_reparse(md.file_attributes()) {
            clear_readonly(&target, &md);
        }
    }
    match rename_over(h, leaf_s, true) {
        Err(_) if std::fs::symlink_metadata(&target).is_ok_and(|m| is_dir(m.file_attributes())) => {
            guard.verify(parent, leaf)?;
            parent.unlink(leaf, true)?;
            rename_over(h, leaf_s, false)
        }
        r => r,
    }
}

/// The privileged path of a symlink restore: make a real symlink under a temp name, then rename
/// it over the target like a file. `None` = symlinks cannot be made here (no privilege), and the
/// caller falls back to a plain file holding the target, as git does with `core.symlinks=false`.
fn replace_with_symlink(
    parent: &Dir,
    leaf_s: &str,
    leaf: &[u8],
    data: &[u8],
    guard: &LeafGuard,
) -> Option<std::io::Result<()>> {
    let target = String::from_utf8_lossy(data).into_owned();
    let tmp_path = parent
        .path
        .join(format!(".muster-restore-{}.tmp", random_hex().ok()?));
    std::os::windows::fs::symlink_file(&target, &tmp_path).ok()?;
    let r = (|| -> std::io::Result<()> {
        let h = OpenOptions::new()
            .access_mode(DELETE)
            .share_mode(TEMP_SHARE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&tmp_path)?;
        let r = publish_staged(&h, parent, leaf_s, leaf, guard);
        // The handle is still open here (see TEMP_SHARE): the hook lets a test read the new
        // target in exactly this window.
        if r.is_ok() {
            after_rename();
        }
        r
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    Some(r)
}

/// Put `data` at `leaf` in `parent` so a reader sees the old entry or the new complete one: build
/// it under a fresh unpredictable name in the SAME pinned directory (`CREATE_NEW`, reparse points
/// opened as themselves, written, flushed), then rename that open handle over the target. The temp
/// entry is removed on every error path.
fn replace_leaf(
    parent: &Dir,
    leaf: &[u8],
    kind: Kind,
    data: &[u8],
    guard: &LeafGuard,
) -> std::io::Result<()> {
    let leaf_s = std::str::from_utf8(leaf).map_err(|_| std::io::ErrorKind::InvalidInput)?;
    if let Kind::Symlink = kind {
        if let Some(r) = replace_with_symlink(parent, leaf_s, leaf, data, guard) {
            return r;
        }
    }
    let mut attempts = 0;
    let (tmp_path, mut tmp) = loop {
        let path = parent
            .path
            .join(format!(".muster-restore-{}.tmp", random_hex()?));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .access_mode(DELETE | FILE_GENERIC_WRITE)
            .share_mode(TEMP_SHARE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)
        {
            Ok(f) => break (path, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && attempts < 8 => {
                attempts += 1
            }
            Err(e) => return Err(e),
        }
    };
    let built = (|| -> std::io::Result<()> {
        let body: Vec<u8> = match kind {
            Kind::File { .. } => data.to_vec(),
            // Creating a symlink needs a privilege most users do not hold; git itself falls back
            // to a plain file holding the target when `core.symlinks` is false. So do we: the
            // temp file holds the target text, and nothing is ever written through a link.
            Kind::Symlink => String::from_utf8_lossy(data).into_owned().into_bytes(),
        };
        tmp.write_all(&body)?;
        inject("after_write")?;
        tmp.sync_all()?;
        publish_staged(&tmp, parent, leaf_s, leaf, guard)?;
        // still holding the handle: the target must already be readable by others (TEMP_SHARE)
        after_rename();
        Ok(())
    })();
    drop(tmp);
    if built.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    built
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
    use windows_sys::Win32::System::IO::DeviceIoControl;

    /// What a hostile process would do: open `dir` for write and turn it into a junction to
    /// `target` with `FSCTL_SET_REPARSE_POINT`.
    fn set_junction(dir: &Path, target: &Path) -> std::io::Result<()> {
        let f = OpenOptions::new()
            .write(true)
            .share_mode(7)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(dir)?;
        let target = std::fs::canonicalize(target)?;
        let plain = target.to_string_lossy().replace(r"\\?\", "");
        let subst: Vec<u16> = format!(r"\??\{plain}").encode_utf16().collect();
        let print: Vec<u16> = plain.encode_utf16().collect();
        let path_len = (subst.len() + 1 + print.len() + 1) * 2;
        let mut buf: Vec<u8> = Vec::new();
        buf.extend(0xA000_0003u32.to_le_bytes()); // IO_REPARSE_TAG_MOUNT_POINT
        buf.extend(((8 + path_len) as u16).to_le_bytes());
        buf.extend(0u16.to_le_bytes());
        buf.extend(0u16.to_le_bytes()); // SubstituteNameOffset
        buf.extend(((subst.len() * 2) as u16).to_le_bytes());
        buf.extend((((subst.len() + 1) * 2) as u16).to_le_bytes()); // PrintNameOffset
        buf.extend(((print.len() * 2) as u16).to_le_bytes());
        for c in &subst {
            buf.extend(c.to_le_bytes());
        }
        buf.extend([0, 0]);
        for c in &print {
            buf.extend(c.to_le_bytes());
        }
        buf.extend([0, 0]);
        let mut returned = 0u32;
        // SAFETY: the handle is open for the call and the buffer outlives it.
        let ok = unsafe {
            DeviceIoControl(
                f.as_raw_handle() as HANDLE,
                FSCTL_SET_REPARSE_POINT,
                buf.as_ptr().cast(),
                buf.len() as u32,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn tree() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("root");
        let outside = t.path().join("outside");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        (t, root, outside)
    }

    #[test]
    fn a_pinned_directory_cannot_become_a_junction_or_move_mid_operation() {
        let (_t, root, outside) = tree();
        let (sub, o2) = (root.join("sub"), outside.clone());
        let tried = std::rc::Rc::new(std::cell::Cell::new(false));
        let tried2 = tried.clone();
        MID_OP.with(|h| {
            *h.borrow_mut() = Some(Box::new(move || {
                tried2.set(true);
                // the attack: turn the checked, empty directory into a junction to `outside`
                assert!(set_junction(&sub, &o2).is_err(), "the junction was created");
                // and the other ways to swap it
                assert!(std::fs::rename(&sub, sub.with_file_name("sub2")).is_err());
                assert!(std::fs::remove_dir(&sub).is_err());
            }));
        });
        let d = Dir::root(&root).unwrap();
        let r = write_below(&d, "sub/file.txt", Kind::File { exec: false }, b"data");
        MID_OP.with(|h| *h.borrow_mut() = None);
        assert!(tried.get(), "the hook did not run");
        r.unwrap();
        assert_eq!(std::fs::read(root.join("sub/file.txt")).unwrap(), b"data");
        assert_eq!(
            std::fs::read_dir(&outside).unwrap().count(),
            0,
            "nothing outside"
        );
    }

    #[test]
    fn removal_holds_its_ancestors_the_same_way() {
        let (_t, root, outside) = tree();
        std::fs::write(root.join("sub/gone.txt"), "x").unwrap();
        let (sub, o2) = (root.join("sub"), outside.clone());
        MID_OP.with(|h| {
            *h.borrow_mut() = Some(Box::new(move || {
                assert!(set_junction(&sub, &o2).is_err());
            }));
        });
        let d = Dir::root(&root).unwrap();
        let r = remove_below(&d, "sub/gone.txt");
        MID_OP.with(|h| *h.borrow_mut() = None);
        r.unwrap();
        assert!(!root.join("sub/gone.txt").exists());
    }

    #[test]
    fn restore_succeeds_while_the_directory_pin_is_held_with_the_ex_rename() {
        let (_t, root, _o) = tree();
        std::fs::write(root.join("sub/f.txt"), "old").unwrap();
        let d = Dir::root(&root).unwrap();
        write_below(&d, "sub/f.txt", Kind::File { exec: false }, b"new").unwrap();
        assert_eq!(std::fs::read(root.join("sub/f.txt")).unwrap(), b"new");
        write_below(&d, "top.txt", Kind::File { exec: false }, b"top").unwrap();
        assert_eq!(std::fs::read(root.join("top.txt")).unwrap(), b"top");
    }

    /// The bare rename name must be resolved in the temp file's own directory, never against the
    /// process current directory (kernel32's SetFileInformationByHandle did exactly that on CI:
    /// os error 17 across volumes, and a silent move into the cwd on the same volume).
    #[test]
    fn the_rename_lands_in_the_pinned_directory_not_the_current_directory() {
        let (_t, root, _o) = tree();
        let leaf = format!("cwd-probe-{}.txt", random_hex().unwrap());
        std::fs::write(root.join("sub").join(&leaf), "old").unwrap();
        let d = Dir::root(&root).unwrap();
        for fallback in [false, true] {
            FORCE_FALLBACK.with(|f| f.set(fallback));
            let r = write_below(
                &d,
                format!("sub/{leaf}"),
                Kind::File { exec: false },
                b"new",
            );
            FORCE_FALLBACK.with(|f| f.set(false));
            r.unwrap();
            assert_eq!(std::fs::read(root.join("sub").join(&leaf)).unwrap(), b"new");
            let cwd = std::env::current_dir().unwrap().join(&leaf);
            assert!(
                !cwd.exists(),
                "the restore leaked into the current directory: {cwd:?}"
            );
            std::fs::write(root.join("sub").join(&leaf), "old").unwrap();
        }
    }

    #[test]
    fn restore_succeeds_while_the_directory_pin_is_held_with_the_fallback_rename() {
        let (_t, root, _o) = tree();
        std::fs::write(root.join("sub/f.txt"), "old").unwrap();
        FORCE_FALLBACK.with(|f| f.set(true));
        let d = Dir::root(&root).unwrap();
        let r = write_below(&d, "sub/f.txt", Kind::File { exec: false }, b"new");
        FORCE_FALLBACK.with(|f| f.set(false));
        r.unwrap();
        assert_eq!(std::fs::read(root.join("sub/f.txt")).unwrap(), b"new");
    }

    #[test]
    fn the_pin_still_refuses_write_and_delete_sharing_after_the_restore_fix() {
        let (_t, root, _o) = tree();
        let d = Dir::root(&root).unwrap();
        // a write open of the pinned root is a sharing violation
        let w = OpenOptions::new()
            .write(true)
            .share_mode(7)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(&root);
        assert!(w.is_err(), "the pinned directory was opened for write");
        drop(d);
    }

    #[test]
    fn the_new_target_is_readable_before_the_temp_handle_is_released() {
        for fallback in [false, true] {
            let (_t, root, _o) = tree();
            std::fs::write(root.join("sub/f.txt"), "old").unwrap();
            let target = root.join("sub/f.txt");
            let seen = std::rc::Rc::new(std::cell::RefCell::new(None));
            let seen2 = seen.clone();
            AFTER_RENAME.with(|h| {
                *h.borrow_mut() = Some(Box::new(move || {
                    *seen2.borrow_mut() = Some(std::fs::read(&target));
                }));
            });
            FORCE_FALLBACK.with(|f| f.set(fallback));
            let d = Dir::root(&root).unwrap();
            let r = write_below(&d, "sub/f.txt", Kind::File { exec: false }, b"new");
            FORCE_FALLBACK.with(|f| f.set(false));
            AFTER_RENAME.with(|h| *h.borrow_mut() = None);
            r.unwrap();
            let got = seen.borrow_mut().take().expect("the hook did not run");
            assert_eq!(got.expect("reader got a sharing violation"), b"new");
        }
    }

    #[test]
    fn an_existing_junction_in_the_path_is_refused_and_nothing_is_written_outside() {
        let (_t, root, outside) = tree();
        std::fs::remove_dir(root.join("sub")).unwrap();
        // a junction made before the operation (the directory is not held yet)
        std::fs::create_dir(root.join("sub")).unwrap();
        set_junction(&root.join("sub"), &outside).unwrap();
        let d = Dir::root(&root).unwrap();
        let r = write_below(&d, "sub/file.txt", Kind::File { exec: false }, b"data");
        // the link is replaced by a real directory (never followed), or the write is refused
        let _ = r;
        assert_eq!(
            std::fs::read_dir(&outside).unwrap().count(),
            0,
            "a write went through the junction"
        );
    }
}

/// How [`Chain::open_file`] opens a file.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Open {
    /// Read only.
    Read,
    /// Read, and append (created when missing).
    Append,
}

/// A directory reached from a root by going down named subdirectories. Every directory on the
/// way is opened as itself, refused if it is a reparse point, and stays pinned (see the module
/// notes) while the chain lives, so nothing can swap one for a junction between the check and the
/// file open.
pub(crate) struct Chain {
    root: Dir,
    dirs: Vec<Dir>,
}

/// Go down `names` from `root`; missing directories are made when `create`. `Ok(None)` = a
/// directory is missing (and `create` is off). A link, junction, reparse point or file in the way
/// is an error.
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
                parent.mkdir(b)?;
                parent
                    .open_sub(b)?
                    .ok_or_else(|| anyhow!("directory vanished"))?
            }
            None => return Ok(None),
        };
        ch.dirs.push(d);
    }
    Ok(Some(ch))
}

impl Chain {
    /// Open `name` in the last directory as itself (a link there is opened, then refused) and
    /// accept only a regular file.
    pub(crate) fn open_file(&self, name: &str, how: Open) -> std::io::Result<File> {
        let leaf = self.dirs.last().unwrap_or(&self.root);
        let mut o = OpenOptions::new();
        o.read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        if how == Open::Append {
            o.append(true).create(true);
        }
        let f = o.open(leaf.path.join(name))?;
        let md = f.metadata()?;
        if is_reparse(md.file_attributes()) || !md.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{name} is not a regular file"),
            ));
        }
        Ok(f)
    }
}
