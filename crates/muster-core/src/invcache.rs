//! The saved inventory: the slow half of [`crate::doctor::inventory`] kept under muster's home
//! (`cache/inventory.json`), so a start answers at once instead of waiting on ten processes.
//!
//! Saved: each agent's `--version` answer, keyed by a digest of the binary that answered (the
//! resolved path, the file it points at, that file's size and modification time, and what says
//! which file it is that its writer cannot set back: on unix its device, inode and status-change
//! time; on Windows its volume, file index and change time) and of the version arguments; and the
//! last `agent-patcher status`, keyed the same way by agent-patcher's own file. Only a regular file
//! is keyed, and it is opened without waiting (a FIFO or a device would block the read for ever).
//! Everything else (where a binary is, whether a build is present, the headless command) is read
//! again every time; it costs a few `stat` calls.
//!
//! The saved file is somebody's earlier word for each answer, never proof: whoever can write it
//! can plant a valid answer under a real key. So an answer is exact only once THIS process ran the
//! binary for it ([`PROBED`]). What a caller may take without running anything ([`Reuse`]):
//! - `Exact`: a version this process read from a native executable (the bytes that ran are the
//!   bytes that were keyed) whose key still matches, and that parsed. A script's own file says
//!   nothing about the program it starts (Codex's launcher stays the same when Codex updates), so
//!   a script, a failed read and the patch state are run again. The CLI (which therefore runs every
//!   binary) and the server's periodic re-read.
//! - `Provisional`: also every saved answer whose key still matches, and the last patch state:
//!   what the server shows the moment it starts, while it reads everything `Exact` again behind it
//!   (which then runs every binary once).
//! - `Nothing`: everything runs (Doctor's "Run the check again").
//!
//! The file holds only what `/agents` shows anyway (versions, version errors, patch states) and
//! digests, never a path. It is read without following a link, capped, its strings sanitized and
//! checked against the denylist; a file that fails any check is ignored and everything is read.

use crate::doctor::Inventory;
use crate::manifest::Manifest;
use crate::patcher::{self, PatchState, PatchStatus};
use crate::registry::{self, Registry, Resolved, VersionInfo};
use crate::{denylist, fsx, sanitize};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// 2: keys carry the file's identity (1 keyed on path, size and modification time only).
const FORMAT: u32 = 2;
/// The answers this process got by running a binary itself, by key: the only exact ones.
static PROBED: Mutex<BTreeMap<String, SavedVersion>> = Mutex::new(BTreeMap::new());
/// More keys than agents times updates in a long-running server; past it the map starts over.
const PROBED_CAP: usize = 256;
/// The file is a few kilobytes; anything bigger is not read.
const CAP: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reuse {
    Nothing,
    Exact,
    Provisional,
}

/// What [`read`] did.
pub struct Outcome {
    pub inventory: Inventory,
    /// Something was taken on trust ([`Reuse::Provisional`]): read it again (`Exact`) soon.
    pub provisional: bool,
    /// The agents whose `--version` ran, in registry order.
    pub ran: Vec<String>,
    /// `agent-patcher status` ran.
    pub patch_ran: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Saved {
    v: u32,
    versions: BTreeMap<String, SavedVersion>,
    patch: Option<SavedPatch>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct SavedVersion {
    key: String,
    native: bool,
    parsed: Option<String>,
    error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct SavedPatch {
    key: String,
    error: Option<String>,
    agents: Vec<SavedPatchState>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct SavedPatchState {
    agent: String,
    state: String,
    detail: String,
    drift: Option<String>,
}

/// `<muster home>/cache/inventory.json`.
pub fn path(muster_home: &Path) -> PathBuf {
    muster_home.join("cache").join("inventory.json")
}

/// The inventory, taking from the saved one what `reuse` allows, and saving what was read.
/// `muster_home: None` reads everything and saves nothing (the same as `doctor::inventory`).
pub fn read(reg: &Registry, muster_home: Option<&Path>, reuse: Reuse) -> Outcome {
    let file = muster_home.map(path);
    let saved = match (&file, reuse) {
        (Some(f), Reuse::Exact | Reuse::Provisional) => load(f).unwrap_or_default(),
        _ => Saved::default(),
    };
    let known: Vec<&str> = reg.agents.iter().map(|m| m.name.as_str()).collect();
    let (agents, patch) = std::thread::scope(|s| {
        let handles: Vec<_> = reg
            .agents
            .iter()
            .map(|m| {
                let prior = saved.versions.get(&m.name);
                s.spawn(move || one_agent(m, prior, reuse))
            })
            .collect();
        let patch = s.spawn(|| patch_state(&known, saved.patch.as_ref(), reuse));
        (
            handles
                .into_iter()
                .map(|h| h.join().expect("inspect thread"))
                .collect::<Vec<_>>(),
            patch.join().expect("patcher thread"),
        )
    });
    let mut next = Saved {
        v: FORMAT,
        ..Saved::default()
    };
    let mut ran = Vec::new();
    let mut provisional = false;
    let mut infos = Vec::new();
    for (m, a) in reg.agents.iter().zip(agents) {
        if a.ran {
            ran.push(m.name.clone());
        }
        provisional |= a.provisional;
        if let Some(e) = a.entry {
            next.versions.insert(m.name.clone(), e);
        }
        infos.push(a.info);
    }
    provisional |= patch.provisional;
    next.patch = patch.entry;
    if let Some(f) = &file {
        if next != saved {
            save(f, &next);
        }
    }
    Outcome {
        inventory: Inventory {
            infos,
            patch: patch.status,
        },
        provisional,
        ran,
        patch_ran: patch.ran,
    }
}

struct AgentRead {
    info: registry::AgentInfo,
    entry: Option<SavedVersion>,
    ran: bool,
    provisional: bool,
}

fn one_agent(m: &Manifest, prior: Option<&SavedVersion>, reuse: Reuse) -> AgentRead {
    let mut entry = None;
    let mut ran = false;
    let mut provisional = false;
    let info = registry::inspect_with(m, |r| {
        let key = version_key(m, r);
        if let Some((k, native)) = key.as_ref().filter(|_| reuse != Reuse::Nothing) {
            // exact: what this process read itself from the same native binary. Unix only: there the
            // key holds the inode and the ctime, which no program can set back; Windows' ChangeTime can
            // be rewritten by a program with write-attributes access, so there every read probes.
            let exact =
                probed(k).filter(|p| cfg!(unix) && *native && p.native && p.parsed.is_some());
            let taken = match (&exact, reuse) {
                (Some(p), _) => Some(p.clone()),
                // provisional: the saved file's word for it
                (None, Reuse::Provisional) => prior.filter(|p| &p.key == k).cloned(),
                _ => None,
            };
            if let Some(p) = taken {
                provisional = exact.is_none();
                let v = VersionInfo {
                    parsed: p.parsed.clone(),
                    raw: None,
                    error: p.error.clone(),
                };
                entry = Some(p);
                return v;
            }
        }
        ran = true;
        let v = registry::version_of(m, r);
        entry = key.map(|(key, native)| SavedVersion {
            key,
            native,
            parsed: v.parsed.clone(),
            error: v.error.clone(),
        });
        if let Some(e) = entry.as_ref().filter(|e| e.native && e.parsed.is_some()) {
            remember(e);
        }
        v
    });
    AgentRead {
        info,
        entry,
        ran,
        provisional,
    }
}

struct PatchRead {
    status: PatchStatus,
    entry: Option<SavedPatch>,
    ran: bool,
    provisional: bool,
}

fn patch_state(known: &[&str], prior: Option<&SavedPatch>, reuse: Reuse) -> PatchRead {
    let bin = patcher::locate();
    let key = bin
        .as_deref()
        .and_then(|b| file_key("agent-patcher", b, &[]));
    if let (Some(b), Some((k, _)), Some(p), Reuse::Provisional) = (&bin, &key, prior, reuse) {
        if &p.key == k {
            return PatchRead {
                status: PatchStatus {
                    binary: Some(b.clone()),
                    by_agent: p
                        .agents
                        .iter()
                        .filter(|a| known.contains(&a.agent.as_str()))
                        .map(|a| {
                            (
                                a.agent.clone(),
                                PatchState {
                                    agent: a.agent.clone(),
                                    state: a.state.clone(),
                                    detail: a.detail.clone(),
                                    drift: a.drift.clone(),
                                },
                            )
                        })
                        .collect(),
                    error: p.error.clone(),
                },
                entry: Some(p.clone()),
                ran: false,
                provisional: true,
            };
        }
    }
    let status = patcher::status(known);
    let entry = key.map(|(key, _)| SavedPatch {
        key,
        error: status.error.clone(),
        agents: status
            .by_agent
            .values()
            .map(|p| SavedPatchState {
                agent: p.agent.clone(),
                state: p.state.clone(),
                detail: p.detail.clone(),
                drift: p.drift.clone(),
            })
            .collect(),
    });
    PatchRead {
        status,
        entry,
        ran: true,
        provisional: false,
    }
}

fn version_key(m: &Manifest, r: &Resolved) -> Option<(String, bool)> {
    file_key(&m.name, &r.path, &m.version_args)
}

/// The answer this process read for `key` itself from a native binary, when it parsed.
fn probed(key: &str) -> Option<SavedVersion> {
    PROBED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
        .cloned()
}

/// Remember an answer this process just read by running a native binary (one that parsed).
fn remember(e: &SavedVersion) {
    let mut m = PROBED.lock().unwrap_or_else(|e| e.into_inner());
    if m.len() >= PROBED_CAP {
        m.clear();
    }
    m.insert(e.key.clone(), e.clone());
}

/// A digest of a binary's identity, and whether it is a native executable. `None` when the file
/// cannot be read or is not a regular file (nothing is saved for it then).
fn file_key(name: &str, p: &Path, args: &[String]) -> Option<(String, bool)> {
    use sha2::{Digest, Sha256};
    let target = std::fs::canonicalize(p).ok()?;
    let (mut f, meta) = open_regular(&target)?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    let mut h = Sha256::new();
    for part in [
        format!("v{FORMAT}"),
        name.to_string(),
        p.to_string_lossy().into_owned(),
        target.to_string_lossy().into_owned(),
        meta.len().to_string(),
        format!("{}.{:09}", mtime.as_secs(), mtime.subsec_nanos()),
    ]
    .into_iter()
    .chain(identity(&f, &meta)?)
    .chain(args.iter().cloned())
    {
        h.update(part.as_bytes());
        h.update([0]);
    }
    let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Some((hex, native_header(&mut f)))
}

/// `p` opened to read, when it is a regular file: anything else (a FIFO, a socket, a device, a
/// directory) is refused by its metadata before it is opened, the open never waits (unix:
/// `O_NONBLOCK`, so a FIFO swapped in after that check opens at once), and the opened file itself
/// must be a regular file again (unix: `fstat`; Windows: a disk file, not a pipe or a console).
fn open_regular(p: &Path) -> Option<(std::fs::File, std::fs::Metadata)> {
    if !std::fs::metadata(p).ok()?.is_file() {
        return None;
    }
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut o, libc::O_NONBLOCK | libc::O_NOCTTY);
    let f = o.open(p).ok()?;
    let m = f.metadata().ok()?;
    if !m.is_file() {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_DISK};
        // SAFETY: GetFileType on a handle this File owns and keeps open for the call.
        if unsafe { GetFileType(f.as_raw_handle() as _) } != FILE_TYPE_DISK {
            return None;
        }
    }
    Some((f, m))
}

/// Which file this is, beyond its size and modification time (anyone who can write a file can
/// set those back): unix its device, inode and status-change time, which the kernel sets on every
/// write, rename and `utimes` and no call sets back.
#[cfg(unix)]
fn identity(_f: &std::fs::File, m: &std::fs::Metadata) -> Option<Vec<String>> {
    use std::os::unix::fs::MetadataExt;
    Some(vec![
        m.dev().to_string(),
        m.ino().to_string(),
        format!("{}.{:09}", m.ctime(), m.ctime_nsec()),
    ])
}

/// Windows: the volume serial number, the file index and the change time (updated on every write
/// and attribute change, and not settable through the usual time-setting calls).
#[cfg(windows)]
fn identity(f: &std::fs::File, _m: &std::fs::Metadata) -> Option<Vec<String>> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileBasicInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
        BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO,
    };
    let h = f.as_raw_handle() as _;
    // SAFETY: both calls only write into the zeroed plain-data structs passed with their sizes,
    // on a handle this File owns and keeps open for the calls.
    let (by, basic) = unsafe {
        let mut by: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        let mut basic: FILE_BASIC_INFO = std::mem::zeroed();
        if GetFileInformationByHandle(h, &mut by) == 0
            || GetFileInformationByHandleEx(
                h,
                FileBasicInfo,
                (&mut basic as *mut FILE_BASIC_INFO).cast(),
                std::mem::size_of::<FILE_BASIC_INFO>() as u32,
            ) == 0
        {
            return None;
        }
        (by, basic)
    };
    Some(vec![
        by.dwVolumeSerialNumber.to_string(),
        ((u64::from(by.nFileIndexHigh) << 32) | u64::from(by.nFileIndexLow)).to_string(),
        basic.ChangeTime.to_string(),
    ])
}

#[cfg(not(any(unix, windows)))]
fn identity(_f: &std::fs::File, _m: &std::fs::Metadata) -> Option<Vec<String>> {
    Some(Vec::new())
}

/// A Mach-O, ELF or PE file (by its first bytes), as opposed to a script. Only a regular file,
/// opened without waiting (see [`open_regular`]).
#[cfg(test)]
fn is_native(p: &Path) -> bool {
    open_regular(p).is_some_and(|(mut f, _)| native_header(&mut f))
}

/// The first bytes of an opened regular file: a Mach-O, ELF or PE header.
fn native_header(f: &mut std::fs::File) -> bool {
    let mut b = [0u8; 4];
    if f.read_exact(&mut b).is_err() {
        return false;
    }
    matches!(
        b,
        [0x7f, b'E', b'L', b'F']
            | [0xfe, 0xed, 0xfa, 0xce | 0xcf]
            | [0xce | 0xcf, 0xfa, 0xed, 0xfe]
            | [0xca, 0xfe, 0xba, 0xbe]
            | [0xbe, 0xba, 0xfe, 0xca]
    ) || b[..2] == *b"MZ"
}

fn load(p: &Path) -> Option<Saved> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut o, libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(&mut o, 0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    let f = o.open(p).ok()?;
    let m = f.metadata().ok()?;
    #[cfg(windows)]
    if std::os::windows::fs::MetadataExt::file_attributes(&m) & 0x400 != 0 {
        return None; // a link
    }
    if !m.is_file() || m.len() > CAP {
        return None;
    }
    let mut text = String::new();
    f.take(CAP + 1).read_to_string(&mut text).ok()?;
    if text.len() as u64 > CAP || denylist::is_banned(&text) {
        return None;
    }
    let s: Saved = serde_json::from_str(&text).ok()?;
    if s.v != FORMAT {
        return None;
    }
    checked(s)
}

/// A saved file is used only when every string in it is one a fresh read could have produced:
/// already clean (no control or bidi character, no banned id), short, and a version that parses
/// as itself. Anything else and the whole file is ignored.
fn checked(s: Saved) -> Option<Saved> {
    let ok = |t: &str, max: usize| t.chars().count() <= max && sanitize::clean(t) == t;
    let versions_ok = s.versions.iter().all(|(name, v)| {
        ok(name, 64)
            && v.key.len() == 64
            && v.key.bytes().all(|b| b.is_ascii_hexdigit())
            && v.parsed
                .as_deref()
                .is_none_or(|p| ok(p, 64) && registry::parse_version(p).as_deref() == Some(p))
            && v.error.as_deref().is_none_or(|e| ok(e, 121))
    });
    let patch_ok = s.patch.as_ref().is_none_or(|p| {
        p.key.len() == 64
            && p.error.as_deref().is_none_or(|e| ok(e, 200))
            && p.agents.iter().all(|a| {
                ok(&a.agent, 64)
                    && ok(&a.state, 64)
                    && ok(&a.detail, 4000)
                    && a.drift.as_deref().is_none_or(|d| ok(d, 4000))
            })
    });
    (versions_ok && patch_ok).then_some(s)
}

/// Write the file whole: a new private temporary file beside it (never following a link), then a
/// rename over the old one. A failure leaves the old file (or none); nothing is ever half written.
fn save(p: &Path, s: &Saved) {
    let Ok(text) = serde_json::to_string_pretty(s) else {
        return;
    };
    if denylist::is_banned(&text) {
        return;
    }
    let Some(dir) = p.parent() else { return };
    if fsx::create_private_dir_all(dir).is_err() {
        return;
    }
    let tmp = dir.join(format!(
        ".inventory.{}.{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let wrote = fsx::create_new_private_file(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()).and_then(|()| f.sync_all()));
    if wrote.is_err() || std::fs::rename(&tmp, p).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(name: &str, bin: &Path) -> Manifest {
        Manifest::parse(&format!(
            "name=\"{name}\"\ndisplay=\"{name}\"\ndriver=\"acp\"\nversion_args=[\"--version\"]\nheadless_args=[\"acp\"]\n[binary]\nname=\"definitely-not-on-path-{name}\"\ncandidates=['{}']\n",
            bin.display()
        ))
        .unwrap()
    }

    #[cfg(unix)]
    fn script(dir: &Path, name: &str, version: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\necho '{name} {version}'\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    /// Rewrite the saved version of `agent` (keeping its key), as if an earlier read had said so.
    #[cfg(unix)]
    fn pretend_saved(home: &Path, agent: &str, version: &str) {
        let mut s = load(&path(home)).unwrap();
        s.versions.get_mut(agent).unwrap().parsed = Some(version.into());
        save(&path(home), &s);
    }

    #[cfg(unix)]
    #[test]
    fn a_script_is_read_again_unless_provisional_and_a_changed_one_always() {
        let bins = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let bin = script(bins.path(), "fa", "1.2.3");
        let reg = Registry::from_manifests(vec![manifest("fa", &bin)]);
        let first = read(&reg, Some(home.path()), Reuse::Exact);
        assert_eq!(first.ran, ["fa"]);
        assert_eq!(first.inventory.infos[0].version.as_deref(), Some("1.2.3"));
        assert!(!first.provisional);
        pretend_saved(home.path(), "fa", "9.9.9");
        // a script: Exact runs it again; Provisional takes the saved answer and says so
        let exact = read(&reg, Some(home.path()), Reuse::Exact);
        assert_eq!(exact.inventory.infos[0].version.as_deref(), Some("1.2.3"));
        assert_eq!(exact.ran, ["fa"]);
        pretend_saved(home.path(), "fa", "9.9.9");
        let prov = read(&reg, Some(home.path()), Reuse::Provisional);
        assert_eq!(prov.inventory.infos[0].version.as_deref(), Some("9.9.9"));
        assert!(prov.ran.is_empty() && prov.provisional);
        // the binary changes (an update): its key no longer matches, so it runs whatever `reuse` says
        std::thread::sleep(std::time::Duration::from_millis(20));
        script(bins.path(), "fa", "1.2.4");
        let after = read(&reg, Some(home.path()), Reuse::Provisional);
        assert_eq!(after.inventory.infos[0].version.as_deref(), Some("1.2.4"));
        assert_eq!(after.ran, ["fa"]);
        // Nothing runs it whatever was saved
        assert_eq!(read(&reg, Some(home.path()), Reuse::Nothing).ran, ["fa"]);
    }

    /// Save `version` as the answer of `m`'s binary as it is now, under its real key: what an
    /// earlier read would have saved, or what anyone who can write the file can plant.
    fn plant(home: &Path, m: &Manifest, version: &str) {
        let r = registry::resolve(m).unwrap();
        let (key, native) = version_key(m, &r).unwrap();
        let mut s = load(&path(home)).unwrap_or_else(|| Saved {
            v: FORMAT,
            ..Saved::default()
        });
        s.versions.insert(
            m.name.clone(),
            SavedVersion {
                key,
                native,
                parsed: Some(version.into()),
                error: None,
            },
        );
        save(&path(home), &s);
    }

    /// `cat <file>` stands in for a native agent answering `--version`: the binary (and so
    /// everything its saved answer is keyed on) stays the same while the test sets the answer.
    #[cfg(unix)]
    fn cat_agent(dir: &Path, name: &str, version: &str) -> (Manifest, PathBuf) {
        let answer = dir.join(format!("{name}-answer"));
        std::fs::write(&answer, format!("Cat {version}\n")).unwrap();
        let m = Manifest::parse(&format!(
            "name=\"{name}\"\ndisplay=\"{name}\"\ndriver=\"acp\"\nversion_args=['{}']\nheadless_args=[\"acp\"]\n[binary]\nname=\"definitely-not-on-path-{name}\"\ncandidates=['/bin/cat']\n",
            answer.display()
        ))
        .unwrap();
        (m, answer)
    }

    #[cfg(unix)]
    #[test]
    fn a_saved_native_answer_is_exact_only_once_this_process_has_run_the_binary() {
        let dir = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        assert!(is_native(Path::new("/bin/cat")));
        let (m, answer) = cat_agent(dir.path(), "cat1", "1.2.3");
        // a valid answer under the binary's real key, that no run of this process gave
        plant(home.path(), &m, "9.9.9");
        let reg = Registry::from_manifests(vec![m]);
        let exact = read(&reg, Some(home.path()), Reuse::Exact);
        assert_eq!(exact.ran, ["cat1"], "a saved answer was taken as exact");
        assert_eq!(exact.inventory.infos[0].version.as_deref(), Some("1.2.3"));
        // run once here, it is exact: the periodic re-read does not run the unchanged binary again
        std::fs::write(&answer, "Cat 1.2.4\n").unwrap();
        let again = read(&reg, Some(home.path()), Reuse::Exact);
        assert!(
            again.ran.is_empty() && !again.provisional,
            "{:?}",
            again.ran
        );
        assert_eq!(again.inventory.infos[0].version.as_deref(), Some("1.2.3"));
        // an explicit re-read (Doctor's "Run the check again") runs every binary
        let fresh = read(&reg, Some(home.path()), Reuse::Nothing);
        assert_eq!(fresh.ran, ["cat1"]);
        assert_eq!(fresh.inventory.infos[0].version.as_deref(), Some("1.2.4"));
    }

    #[test]
    fn a_saved_answer_is_served_at_once_as_provisional() {
        // The test binary itself is a native executable. It is never run here: Provisional takes
        // the saved answer under its real key, and says it must be read again.
        let exe = std::env::current_exe().unwrap();
        assert!(is_native(&exe));
        let home = tempfile::tempdir().unwrap();
        let m = manifest("nat", &exe);
        plant(home.path(), &m, "9.9.9");
        let reg = Registry::from_manifests(vec![m]);
        let first = read(&reg, Some(home.path()), Reuse::Provisional);
        assert!(first.ran.is_empty());
        assert!(
            first.provisional,
            "a saved answer must be read again behind the start"
        );
        assert_eq!(first.inventory.infos[0].version.as_deref(), Some("9.9.9"));
    }

    /// A file with an ELF header that is no program: running it fails at once (exec format
    /// error), so a test sees whether it ran without anything running.
    #[cfg(unix)]
    fn not_a_program(p: &Path, fill: u8) {
        use std::os::unix::fs::PermissionsExt;
        let mut bytes = b"\x7fELF".to_vec();
        bytes.extend([fill; 60]);
        std::fs::write(p, bytes).unwrap();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_binary_rewritten_with_the_same_size_and_times_is_read_again() {
        let bins = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let bin = bins.path().join("nb");
        not_a_program(&bin, b'A');
        let m = manifest("nb", &bin);
        plant(home.path(), &m, "1.0.0");
        let reg = Registry::from_manifests(vec![m]);
        let before = read(&reg, Some(home.path()), Reuse::Provisional);
        assert!(before.ran.is_empty());
        assert_eq!(before.inventory.infos[0].version.as_deref(), Some("1.0.0"));
        // other bytes in the same file: same path, same size, modification time set back
        let meta = std::fs::metadata(&bin).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        not_a_program(&bin, b'B');
        std::fs::File::options()
            .write(true)
            .open(&bin)
            .unwrap()
            .set_modified(meta.modified().unwrap())
            .unwrap();
        let now = std::fs::metadata(&bin).unwrap();
        assert_eq!(now.len(), meta.len());
        assert_eq!(now.modified().unwrap(), meta.modified().unwrap());
        let after = read(&reg, Some(home.path()), Reuse::Provisional);
        assert_eq!(
            after.ran,
            ["nb"],
            "the replaced binary's saved version was taken"
        );
        assert_eq!(after.inventory.infos[0].version, None);
        // a new file renamed over it, size and time set back, the same
        let tmp = bins.path().join("nb.new");
        not_a_program(&tmp, b'C');
        std::fs::File::options()
            .write(true)
            .open(&tmp)
            .unwrap()
            .set_modified(meta.modified().unwrap())
            .unwrap();
        plant(home.path(), &reg.agents[0], "1.0.0");
        std::fs::rename(&tmp, &bin).unwrap();
        let renamed = read(&reg, Some(home.path()), Reuse::Provisional);
        assert_eq!(
            renamed.ran,
            ["nb"],
            "the renamed-over binary's saved version was taken"
        );
    }

    /// A FIFO nobody writes to: opening it to read waits for a writer, unless the open does not.
    #[cfg(unix)]
    fn fifo(p: &Path) {
        let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: mkfifo on a NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o755) }, 0);
    }

    /// `f`'s answer, or `None` when it has not returned within `secs`. A reader stuck on `fifo`
    /// is then let go (writers open it until it is gone), so the test fails instead of hanging.
    #[cfg(unix)]
    fn within<T: Send + 'static>(
        secs: u64,
        fifo: &Path,
        f: impl FnOnce() -> T + Send + 'static,
    ) -> Option<T> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        let got = rx.recv_timeout(std::time::Duration::from_secs(secs)).ok();
        if got.is_none() {
            let p = fifo.to_path_buf();
            std::thread::spawn(
                move || {
                    while std::fs::OpenOptions::new().write(true).open(&p).is_ok() {}
                },
            );
        }
        got
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_never_waited_on_nor_keyed() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("agent-patcher");
        fifo(&p);
        let q = p.clone();
        let key = within(5, &p, move || file_key("agent-patcher", &q, &[]));
        assert!(key.is_some(), "fingerprinting a FIFO waited for a writer");
        assert_eq!(
            key.unwrap(),
            None,
            "a FIFO is no binary: nothing is saved for it"
        );
        let q = p.clone();
        assert_eq!(within(5, &p, move || is_native(&q)), Some(false));
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_private_holds_no_path_and_a_bad_one_is_ignored() {
        use std::os::unix::fs::PermissionsExt;
        let bins = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let bin = script(bins.path(), "fa", "1.2.3");
        let reg = Registry::from_manifests(vec![manifest("fa", &bin)]);
        read(&reg, Some(home.path()), Reuse::Exact);
        let p = path(home.path());
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(!text.contains(&*bins.path().to_string_lossy()), "{text}");
        let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        // garbage, a wrong format and a link are all ignored: everything is read
        for bad in ["not json", "{\"v\": 99, \"versions\": {}, \"patch\": null}"] {
            std::fs::write(&p, bad).unwrap();
            let o = read(&reg, Some(home.path()), Reuse::Provisional);
            assert_eq!(o.ran, ["fa"], "{bad}");
        }
        let real = home.path().join("elsewhere.json");
        std::fs::rename(&p, &real).unwrap();
        std::os::unix::fs::symlink(&real, &p).unwrap();
        assert!(load(&p).is_none());
    }

    #[test]
    fn a_file_with_any_string_a_read_could_not_produce_is_ignored() {
        let good = || {
            let mut s = Saved {
                v: FORMAT,
                ..Saved::default()
            };
            s.versions.insert(
                "a".into(),
                SavedVersion {
                    key: "0".repeat(64),
                    native: true,
                    parsed: Some("1.2.3".into()),
                    error: None,
                },
            );
            s
        };
        assert!(checked(good()).is_some());
        let mut bad = good();
        bad.versions.get_mut("a").unwrap().parsed = Some("not a version".into());
        assert!(checked(bad).is_none());
        let mut bad = good();
        bad.versions.get_mut("a").unwrap().error = Some("x\u{1b}[31m".into());
        assert!(checked(bad).is_none());
        let mut bad = good();
        bad.versions.get_mut("a").unwrap().key = "short".into();
        assert!(checked(bad).is_none());
        let mut bad = good();
        bad.patch = Some(SavedPatch {
            key: "0".repeat(64),
            error: None,
            agents: vec![SavedPatchState {
                agent: "a".into(),
                state: "stock".into(),
                detail: "line\nbreak".into(),
                drift: None,
            }],
        });
        assert!(checked(bad).is_none());
    }
}
