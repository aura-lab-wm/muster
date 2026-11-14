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
