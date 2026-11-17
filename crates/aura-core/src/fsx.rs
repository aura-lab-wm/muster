//! Private files and directories under aura's home.
//!
//! Unix: directories are created 0700 and files 0600 (and fixed up if they already exist with
//! wider bits). Windows has no mode bits; aura's home lives under the user's profile, whose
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

/// Open the regular file `root/<names...>` for reading by going down from `root` one directory
/// at a time, each opened relative to the one above and never through a link, junction or
/// reparse point (Unix: `openat` with `O_NOFOLLOW`; Windows: each directory opened as itself and
/// pinned): replacing a folder on the way after a check cannot redirect the open. The last name
/// must be a regular file (a FIFO is refused at once, never waited on).
pub fn open_read_beneath(root: &Path, names: &[&str]) -> io::Result<File> {
    let (dirs, file) = names
        .split_last()
        .map(|(f, d)| (d, *f))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
    if names
        .iter()
        .any(|n| n.is_empty() || *n == "." || *n == ".." || n.contains(['/', '\\']))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a plain name",
        ));
    }
    let chain = crate::snapshot::fsops::open_chain(root, dirs, false)
        .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e.to_string()))?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "a folder on the way is missing"))?;
    chain.open_file(file, crate::snapshot::fsops::Open::Read)
}

#[cfg(test)]
mod beneath_tests {
    use super::open_read_beneath;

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
            &mut open_read_beneath(&root, &["sub", "a.md"]).unwrap(),
            &mut s,
        )
        .unwrap();
        assert_eq!(s, "in");
        assert!(open_read_beneath(&root, &["..", "outside", "a.md"]).is_err());
        assert!(open_read_beneath(&root, &["sub/../..", "a.md"]).is_err());
        #[cfg(unix)]
        {
            // the folder is replaced by a link to elsewhere after it was checked
            std::fs::rename(root.join("sub"), d.path().join("moved")).unwrap();
            std::os::unix::fs::symlink(&outside, root.join("sub")).unwrap();
            assert!(
                open_read_beneath(&root, &["sub", "a.md"]).is_err(),
                "no link on the way"
            );
        }
    }
}
