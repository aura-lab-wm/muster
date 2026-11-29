//! Private files and directories under muster's home.
//!
//! Unix: directories are created 0700 and files 0600 (and fixed up if they already exist with
//! wider bits). Windows has no mode bits; muster's home lives under the user's profile, whose
//! default ACL already limits it to the user, SYSTEM and Administrators, so nothing is changed
//! there (this is the documented Windows behaviour, not an omission).

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

/// `mkdir -p` with mode 0700 on Unix.
pub fn create_private_dir_all(dir: &Path) -> io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

/// Make an existing directory 0700 (Unix); no-op elsewhere.
pub fn set_private_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

/// Open options that create files 0600 on Unix.
pub fn private_open_options() -> OpenOptions {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut o = OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o
}

/// Narrow an already-open file to 0600 when it has group/other bits (Unix); no-op elsewhere.
pub fn ensure_private_file(f: &File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if f.metadata()?.permissions().mode() & 0o077 != 0 {
            f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
    }
    #[cfg(not(unix))]
    let _ = f;
    Ok(())
}

/// Force a path to 0600 (Unix); no-op elsewhere.
pub fn set_private_file(p: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600))
    }
    #[cfg(not(unix))]
    {
        let _ = p;
        Ok(())
    }
}

/// The Unix mode bits of a path (`mode & 0o777`); `None` on platforms without them.
pub fn mode_bits(p: &Path) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p)
            .ok()
            .map(|m| m.permissions().mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        let _ = p;
        None
    }
}

/// Create a NEW private file: `O_CREAT|O_EXCL|O_NOFOLLOW`, mode 0600 on Unix. An existing file
/// (or a symlink in its place) is an error, never overwritten and never followed.
pub fn create_new_private_file(p: &Path) -> io::Result<File> {
    let mut o = private_open_options();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut o, libc::O_NOFOLLOW);
    o.open(p)
}

/// Write `bytes` to a new private file (see [`create_new_private_file`]), flush it, then make it
/// read-only (0400 on Unix) so nothing writes it again.
pub fn write_new_private_readonly(p: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut f = create_new_private_file(p)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        f.set_permissions(std::fs::Permissions::from_mode(0o400))?;
    }
    Ok(())
}

/// The directory must be a real directory (not a symlink) owned by the current user; looser
/// modes are tightened to 0700. Owned by someone else, a symlink, or not a directory is an error.
/// (A hostile process running as the same user is out of scope: it can do anything the user can.)
pub fn require_private_owned_dir(dir: &Path) -> io::Result<()> {
    let m = std::fs::symlink_metadata(dir)?;
    if m.file_type().is_symlink() || !m.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "not a plain directory (a symlink or a file)",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        // SAFETY: geteuid has no preconditions and cannot fail.
        if m.uid() != unsafe { libc::geteuid() } {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "owned by another user",
            ));
        }
        if m.permissions().mode() & 0o777 != 0o700 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_new_private_file_is_exclusive_readonly_and_never_follows_a_symlink() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.yml");
        write_new_private_readonly(&p, b"one").unwrap();
        assert_eq!(mode_bits(&p), Some(0o400));
        // Never rewritten: a second create fails and the content stays.
        assert!(write_new_private_readonly(&p, b"two").is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"one");
        // A symlink planted at the path (to a file that exists or not) is refused, not followed.
        let target = d.path().join("target");
        let l = d.path().join("l.yml");
        std::os::unix::fs::symlink(&target, &l).unwrap();
        assert!(write_new_private_readonly(&l, b"x").is_err());
        assert!(!target.exists());
        std::fs::write(&target, b"keep").unwrap();
        assert!(write_new_private_readonly(&l, b"x").is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"keep");
    }

    #[test]
    fn a_private_dir_must_be_a_real_directory_of_yours_and_is_tightened() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let ok = d.path().join("ok");
        std::fs::create_dir(&ok).unwrap();
        std::fs::set_permissions(&ok, std::fs::Permissions::from_mode(0o755)).unwrap();
        require_private_owned_dir(&ok).unwrap();
        assert_eq!(mode_bits(&ok), Some(0o700));
        let link = d.path().join("link");
        std::os::unix::fs::symlink(&ok, &link).unwrap();
        assert!(require_private_owned_dir(&link).is_err());
        let file = d.path().join("f");
        std::fs::write(&file, b"").unwrap();
        assert!(require_private_owned_dir(&file).is_err());
        assert!(require_private_owned_dir(&d.path().join("missing")).is_err());
        // Owned by someone else: `/` belongs to root (skipped when the tests run as root).
        if unsafe { libc::geteuid() } != 0 {
            assert!(require_private_owned_dir(Path::new("/")).is_err());
            assert_ne!(mode_bits(Path::new("/")), Some(0o700));
        }
    }
}

/// The identity of a directory (Unix: device and inode), to check that the folder opened is the
/// one that was examined.
#[cfg(unix)]
pub fn dir_identity(p: &Path) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::symlink_metadata(p)?;
    if !m.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a folder (or a link)",
        ));
    }
    Ok((m.dev(), m.ino()))
}

fn plain_names(names: &[&str]) -> io::Result<()> {
    if names.is_empty()
        || names
            .iter()
            .any(|n| n.is_empty() || *n == "." || *n == ".." || n.contains(['/', '\\', '\0']))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a plain name",
        ));
    }
    Ok(())
}

/// Open the regular file `root/<names...>` for reading, anchored to the ROOT'S HANDLE: the root
/// is opened first, never through a link (Unix `O_NOFOLLOW|O_DIRECTORY`; Windows: opened as
/// itself, a reparse point refused, and held without delete sharing so it cannot be renamed or
/// replaced while in use), and must be the folder `expect` names when given (Unix device and
/// inode, taken when the root was examined: a folder swapped in since is refused). Then each name
/// is opened relative to the folder above it, never through a link, and the last must be a
/// regular file (a FIFO is refused at once, never waited on).
pub fn open_read_beneath(
    root: &Path,
    expect: Option<(u64, u64)>,
    names: &[&str],
) -> io::Result<File> {
    plain_names(names)?;
    imp_beneath::open(root, expect, names)
}

#[cfg(unix)]
mod imp_beneath {
    use std::ffi::CString;
    use std::fs::File;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::path::Path;

    fn cstr(s: &[u8]) -> io::Result<CString> {
        CString::new(s).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a NUL in a name"))
    }

    fn fd(r: libc::c_int) -> io::Result<OwnedFd> {
        if r < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a fresh descriptor we own.
        Ok(unsafe { OwnedFd::from_raw_fd(r) })
    }

    pub fn open(root: &Path, expect: Option<(u64, u64)>, names: &[&str]) -> io::Result<File> {
        use std::os::unix::ffi::OsStrExt;
        let dir_flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        let c = cstr(root.as_os_str().as_bytes())?;
        // SAFETY: open with a valid C string.
        let mut cur = fd(unsafe { libc::open(c.as_ptr(), dir_flags) })?;
        if let Some((dev, ino)) = expect {
            use std::os::unix::fs::MetadataExt;
            // SAFETY: the descriptor stays owned by `cur`; the File is forgotten, not closed.
            let f = std::mem::ManuallyDrop::new(unsafe { File::from_raw_fd(cur.as_raw_fd()) });
            let m = f.metadata()?;
            if (m.dev(), m.ino()) != (dev, ino) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "the folder was replaced since it was examined",
                ));
            }
        }
        let (last, dirs) = names.split_last().expect("checked");
        for n in dirs {
            let c = cstr(n.as_bytes())?;
            // SAFETY: openat relative to a descriptor we hold.
            cur = fd(unsafe { libc::openat(cur.as_raw_fd(), c.as_ptr(), dir_flags) })?;
        }
        let c = cstr(last.as_bytes())?;
        let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
        // SAFETY: openat relative to a descriptor we hold.
        let f = File::from(fd(unsafe {
            libc::openat(cur.as_raw_fd(), c.as_ptr(), flags)
        })?);
        if !f.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a regular file",
            ));
        }
        Ok(f)
    }
}

#[cfg(windows)]
mod imp_beneath {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};
    use std::path::Path;
    use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
    use windows_sys::Wdk::Storage::FileSystem::{
        NtCreateFile, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN,
        FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT,
    };
    use windows_sys::Win32::Foundation::{RtlNtStatusToDosError, HANDLE, UNICODE_STRING};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_GENERIC_READ, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

    // Test hook: runs once the root handle is validated, before anything below it is opened.
    #[cfg(test)]
    thread_local! {
        pub static AFTER_ROOT: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
            const { std::cell::RefCell::new(None) };
    }

    fn denied(what: &str) -> io::Error {
        io::Error::new(io::ErrorKind::PermissionDenied, what.to_string())
    }

    /// Open `name` (one component) relative to the directory handle `dir`, never following a
    /// reparse point: the name is resolved from that handle, not from a path, so nothing done to
    /// the directory's own name or attributes since it was opened can redirect it.
    fn open_at(dir: &File, name: &str, want_dir: bool) -> io::Result<File> {
        if name.is_empty() || name == "." || name == ".." || name.contains(['\\', '/', ':']) {
            return Err(denied("not a plain name"));
        }
        let mut wide: Vec<u16> = name.encode_utf16().collect();
        let bytes = (wide.len() * 2) as u16;
        let us = UNICODE_STRING {
            Length: bytes,
            MaximumLength: bytes,
            Buffer: wide.as_mut_ptr(),
        };
        let oa = OBJECT_ATTRIBUTES {
            Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: dir.as_raw_handle() as HANDLE,
            ObjectName: &us,
            Attributes: 0x40, // OBJ_CASE_INSENSITIVE
            SecurityDescriptor: std::ptr::null(),
            SecurityQualityOfService: std::ptr::null(),
        };
        let mut h: HANDLE = std::ptr::null_mut();
        // SAFETY: an all-zero IO_STATUS_BLOCK is valid; NtCreateFile only writes it.
        let mut iosb: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
        let kind = if want_dir {
            FILE_DIRECTORY_FILE
        } else {
            FILE_NON_DIRECTORY_FILE
        };
        // a folder on the way is held without write or delete sharing; the file is read
        let share = if want_dir {
            FILE_SHARE_READ
        } else {
            FILE_SHARE_READ | FILE_SHARE_WRITE
        };
        // SAFETY: every pointer is to a live local; `h` is ours to close (moved into the File).
        let st = unsafe {
            NtCreateFile(
                &mut h,
                FILE_GENERIC_READ,
                &oa,
                &mut iosb,
                std::ptr::null(),
                0,
                share,
                FILE_OPEN,
                FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT | kind,
                std::ptr::null(),
                0,
            )
        };
        if st < 0 {
            // SAFETY: a plain status conversion
            let code = unsafe { RtlNtStatusToDosError(st) };
            return Err(io::Error::from_raw_os_error(code as i32));
        }
        // SAFETY: a handle NtCreateFile just opened for us
        let f = unsafe { File::from_raw_handle(h as RawHandle) };
        let m = f.metadata()?;
        if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || m.is_dir() != want_dir {
            return Err(denied(
                "a link, a reparse point, or the wrong kind of entry",
            ));
        }
        Ok(f)
    }

    pub fn open(root: &Path, _expect: Option<(u64, u64)>, names: &[&str]) -> io::Result<File> {
        // ONE handle on the root, validated and then traversed from: held without write or
        // delete sharing (nobody can open it to change it meanwhile), opened as itself (never
        // through a reparse point) and refused if it is one
        let pin = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(root)?;
        let m = pin.metadata()?;
        if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !m.is_dir() {
            return Err(denied("the folder is a link or a reparse point"));
        }
        #[cfg(test)]
        AFTER_ROOT.with(|h| {
            if let Some(f) = h.borrow_mut().as_mut() {
                f();
            }
        });
        let (last, dirs) = names.split_last().expect("checked");
        let mut held = Vec::with_capacity(dirs.len());
        for d in dirs {
            let next = open_at(held.last().unwrap_or(&pin), d, true)?;
            held.push(next);
        }
        open_at(held.last().unwrap_or(&pin), last, false)
    }
}

#[cfg(test)]
mod beneath_tests {
    use super::open_read_beneath;

    /// Windows: between the root's validation and the traversal below it, nobody can open the
    /// root to change it (its one handle denies write and delete sharing), and what is read
    /// comes from below that same handle.
    #[cfg(windows)]
    #[test]
    fn the_validated_root_cannot_be_changed_before_its_traversal() {
        let d = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(d.path()).unwrap();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub").join("a.md"), "in").unwrap();
        let tried = std::sync::Arc::new(std::sync::Mutex::new(None));
        let (r2, t2) = (root.clone(), tried.clone());
        super::imp_beneath::AFTER_ROOT.with(|h| {
            *h.borrow_mut() = Some(Box::new(move || {
                use std::os::windows::fs::OpenOptionsExt;
                // a writer that would set a reparse point on the root (needs a write handle)
                let w = std::fs::OpenOptions::new()
                    .write(true)
                    .share_mode(7)
                    .custom_flags(0x0200_0000 | 0x0020_0000)
                    .open(&r2);
                *t2.lock().unwrap() = Some(w.is_ok());
            }))
        });
        let mut s = String::new();
        std::io::Read::read_to_string(
            &mut open_read_beneath(&root, None, &["sub", "a.md"]).unwrap(),
            &mut s,
        )
        .unwrap();
        super::imp_beneath::AFTER_ROOT.with(|h| *h.borrow_mut() = None);
        assert_eq!(s, "in");
        assert_eq!(
            *tried.lock().unwrap(),
            Some(false),
            "nobody can open the validated root for writing before the traversal"
        );
    }

    #[test]
    fn a_folder_on_the_way_that_is_a_link_is_never_followed() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("root");
        let outside = d.path().join("outside");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(root.join("sub").join("a.md"), "in").unwrap();
        std::fs::write(outside.join("a.md"), "out").unwrap();
        let root = std::fs::canonicalize(&root).unwrap();
        let mut s = String::new();
        std::io::Read::read_to_string(
            &mut open_read_beneath(&root, None, &["sub", "a.md"]).unwrap(),
            &mut s,
        )
        .unwrap();
        assert_eq!(s, "in");
        assert!(open_read_beneath(&root, None, &["..", "outside", "a.md"]).is_err());
        assert!(open_read_beneath(&root, None, &["sub/../..", "a.md"]).is_err());
        #[cfg(unix)]
        {
            // the folder is replaced by a link to elsewhere after it was checked
            std::fs::rename(root.join("sub"), d.path().join("moved")).unwrap();
            std::os::unix::fs::symlink(&outside, root.join("sub")).unwrap();
            assert!(
                open_read_beneath(&root, None, &["sub", "a.md"]).is_err(),
                "no link on the way"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_root_itself_is_opened_first_and_must_be_the_folder_examined() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("repo");
        let outside = d.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(root.join("a.md"), "in").unwrap();
        std::fs::write(outside.join("a.md"), "out").unwrap();
        let id = super::dir_identity(&root).unwrap();
        assert!(open_read_beneath(&root, Some(id), &["a.md"]).is_ok());
        // the root is replaced by a link after it was examined: refused
        std::fs::rename(&root, d.path().join("was")).unwrap();
        std::os::unix::fs::symlink(&outside, &root).unwrap();
        assert!(
            open_read_beneath(&root, Some(id), &["a.md"]).is_err(),
            "a link as the root"
        );
        // ... or by another real folder: refused by its identity
        std::fs::remove_file(&root).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.md"), "swapped").unwrap();
        assert!(
            open_read_beneath(&root, Some(id), &["a.md"]).is_err(),
            "a folder swapped in"
        );
    }
}
