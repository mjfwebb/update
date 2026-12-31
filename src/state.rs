//! The files update keeps between runs, all in `%LOCALAPPDATA%\update`. Each is written whole
//! or not at all. The disabled list is the user's own choice, so one that won't parse is never
//! written over; a cache that won't parse is rebuilt.

use anyhow::{Context, Result};
use serde::{Serialize, de::DeserializeOwned};
use std::path::{Path, PathBuf};

/// The rows turned off with the menu's d key.
pub fn disabled() -> PathBuf {
    crate::sys::local_dir().join("disabled.json")
}

/// The menu's last checks, shown while fresh ones run.
pub fn last_checks() -> PathBuf {
    crate::sys::local_dir().join(r"cache\last-checks.json")
}

/// `winget list`, shared by the checks for two minutes.
pub fn winget_list() -> PathBuf {
    crate::sys::local_dir().join(r"cache\winget-list.json")
}

/// The links update made for portable programs, and the old programs it moved aside.
pub fn links() -> PathBuf {
    crate::sys::local_dir().join("links.json")
}

/// The version lists behind `update --versions <name>`.
pub fn versions() -> PathBuf {
    crate::sys::local_dir().join("versions.json")
}

/// The most a state or cache file may hold. Real ones are kilobytes; a bigger one is not ours.
pub const MAX_STATE: u64 = 16 * 1024 * 1024;

/// A file as text, or an `InvalidData` error when it is longer than `max` bytes. It never reads
/// past `max`, so a huge file costs no memory.
pub fn read_capped(path: &Path, max: u64) -> std::io::Result<String> {
    use std::io::Read;
    let f = std::fs::File::open(path)?;
    if f.metadata()?.len() > max {
        return Err(too_big(max));
    }
    let mut text = String::new();
    // One byte more than the cap, so a file that grew since the length check is caught too.
    f.take(max + 1).read_to_string(&mut text)?;
    if text.len() as u64 > max {
        return Err(too_big(max));
    }
    Ok(text)
}

fn too_big(max: u64) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, format!("it is larger than {} MB", max / (1024 * 1024)))
}

/// A state file: None when it is missing, an error naming it when it won't parse or is too big.
pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let text = match read_capped(path, MAX_STATE) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("couldn't read {}", path.display())),
    };
    // Notepad and Windows PowerShell 5 save with a BOM.
    let value = serde_json::from_str(text.trim_start_matches('\u{feff}')).with_context(|| format!("{} doesn't parse", path.display()))?;
    Ok(Some(value))
}

/// Writes through a temp file and a rename, so a reader, or a crash halfway, never sees half a
/// file.
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    replace_file(path, serde_json::to_string_pretty(value)?.as_bytes(), |_| Ok(()))
}

/// Every write of a whole file: `bytes` go to a temp file beside it, `check` reads that file, and
/// only then a rename puts it in place. A failed write or check leaves the file as it was; a
/// file reached through a link is written where the link points, so the link stays.
pub fn replace_file(path: &Path, bytes: &[u8], check: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    if let Some(dir) = path.parent() {
        refuse_links(dir)?;
    }
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("couldn't make {}", dir.display()))?;
    }
    let (tmp, file) = create_temp(&path)?;
    let written = write_temp(file, bytes).with_context(|| format!("couldn't write {}", tmp.display())).and_then(|()| check(&tmp));
    let done = written.and_then(|()| std::fs::rename(&tmp, &path).with_context(|| format!("couldn't replace {}", path.display())));
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

fn write_temp(mut file: std::fs::File, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    file.write_all(bytes)
}

/// A new file beside `path`, named with a random part and made with `create_new`, so a file
/// another process planted under any name is never opened, and nothing is written through a link
/// left there.
fn create_temp(path: &Path) -> Result<(PathBuf, std::fs::File)> {
    use std::hash::{BuildHasher, Hasher};
    let mut last = None;
    for _ in 0..8 {
        // RandomState is seeded from the system's random source.
        let random = std::hash::RandomState::new().build_hasher().finish();
        let tmp = path.with_extension(format!("{}.{random:016x}.tmp", std::process::id()));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(f) => return Ok((tmp, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(e).with_context(|| format!("couldn't write {}", tmp.display())),
        }
    }
    Err(last.expect("the loop ran")).with_context(|| format!("couldn't make a temp file beside {}", path.display()))
}

/// When this program runs elevated, a state folder that is a link (a junction a non-admin
/// process made) would point the deletes and writes below it at a folder only an admin can
/// reach. So `dir`, and every folder from the state folder down to it, must be a plain folder.
pub fn refuse_links(dir: &Path) -> Result<()> {
    refuse_links_if(crate::sys::is_elevated(), &crate::sys::local_dir(), dir)
}

fn refuse_links_if(elevated: bool, root: &Path, dir: &Path) -> Result<()> {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    if !elevated {
        return Ok(());
    }
    let mut checked: Vec<&Path> = dir.ancestors().take_while(|a| a.starts_with(root)).collect();
    if checked.is_empty() {
        checked.push(dir);
    }
    for p in checked {
        if std::fs::symlink_metadata(p).is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0) {
            anyhow::bail!("{} is a link, and this run has admin rights, so it won't use it; delete the link", p.display());
        }
    }
    Ok(())
}

/// Reads, changes and writes a state file. A file that won't parse stays as it is, and the
/// error says which. A change that changes nothing writes nothing.
pub fn change_json<T: DeserializeOwned + Serialize + Default>(path: &Path, f: impl FnOnce(&mut T)) -> Result<()> {
    let _lock = lock(path)?;
    let mut value: T = read_json(path)?.unwrap_or_default();
    let before = serde_json::to_string(&value)?;
    f(&mut value);
    if before == serde_json::to_string(&value)? {
        return Ok(());
    }
    write_json(path, &value)
}

/// `change_json` for a cache: one that won't parse is rebuilt, but one that can't be read now
/// (locked by a virus scan, say) is left alone, so the other entries aren't lost.
pub fn change_cache<T: DeserializeOwned + Serialize + Default>(path: &Path, f: impl FnOnce(&mut T)) -> Result<()> {
    let _lock = lock(path)?;
    // None: the file won't parse, so it is written whatever the change.
    let (mut value, before) = match read_json::<T>(path) {
        Ok(v) => {
            let v = v.unwrap_or_default();
            let s = serde_json::to_string(&v)?;
            (v, Some(s))
        }
        // Too big counts as unusable: rebuilt, not kept for ever.
        Err(e)
            if e.chain()
                .any(|c| c.is::<serde_json::Error>() || c.downcast_ref::<std::io::Error>().is_some_and(|i| i.kind() == std::io::ErrorKind::InvalidData)) =>
        {
            (T::default(), None)
        }
        Err(e) => return Err(e),
    };
    f(&mut value);
    // A change that changes nothing writes nothing.
    if before.as_deref() == Some(serde_json::to_string(&value)?.as_str()) {
        return Ok(());
    }
    write_json(path, &value)
}

/// Holds `<path>.lock` open with no sharing, so one process or thread at a time reads, changes
/// and writes `path`. Windows deletes it when the handle closes, a crash included, so no lock is
/// ever left behind.
fn lock(path: &Path) -> Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
    // Another holds it (sharing violation), or it is being deleted (access denied).
    const BUSY: [i32; 2] = [32, 5];
    if let Some(dir) = path.parent() {
        refuse_links(dir)?;
        std::fs::create_dir_all(dir).with_context(|| format!("couldn't make {}", dir.display()))?;
    }
    let lock = path.with_extension("lock");
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match std::fs::OpenOptions::new().write(true).create(true).share_mode(0).custom_flags(FILE_FLAG_DELETE_ON_CLOSE).open(&lock) {
            Ok(f) => return Ok(f),
            Err(e) if e.raw_os_error().is_some_and(|c| BUSY.contains(&c)) && std::time::Instant::now() < end => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(e) => return Err(e).with_context(|| format!("couldn't lock {}", lock.display())),
        }
    }
}

/// The providers turned off with the menu's d key, by name. The menu, `update --list` and a menu
/// run skip them; `update <name>` still runs one by name. An error when the file won't parse.
pub fn read_disabled(path: Option<&Path>) -> anyhow::Result<Vec<String>> {
    Ok(match path {
        Some(p) => crate::state::read_json(p)?.unwrap_or_default(),
        None => Vec::new(),
    })
}

/// Turns one provider off or on in the saved list, under its lock, so another menu's change
/// stays. A file that won't parse stays for the user, and the error says so.
pub fn set_disabled(path: Option<&Path>, name: &str, off: bool) -> anyhow::Result<()> {
    let Some(p) = path else { return Ok(()) };
    change_json::<Vec<String>>(p, |v| {
        v.retain(|n| n != name);
        if off {
            v.push(name.to_string());
        }
        v.sort();
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("update-state-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn a_file_over_the_cap_is_refused_unread_and_a_cache_is_rebuilt() {
        let d = dir("big");
        let f = d.join("x.json");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(&f, "0123456789").unwrap();
        assert_eq!(read_capped(&f, 10).unwrap(), "0123456789");
        assert_eq!(read_capped(&f, 9).unwrap_err().kind(), std::io::ErrorKind::InvalidData);
        let e = read_capped(&d.join("none"), 9).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
        // A real 17 MB file: set_len makes it without writing it.
        std::fs::File::create(&f).unwrap().set_len(MAX_STATE + 1).unwrap();
        let e = read_json::<Vec<String>>(&f).unwrap_err();
        assert!(format!("{e:#}").contains("larger than 16 MB"), "{e:#}");
        change_cache::<Vec<String>>(&f, |v| v.push("a".into())).unwrap();
        assert_eq!(read_json::<Vec<String>>(&f).unwrap().unwrap(), ["a"]);
        // The disabled list is the user's own: too big is an error, never written over.
        std::fs::File::create(&f).unwrap().set_len(MAX_STATE + 1).unwrap();
        assert!(change_json::<Vec<String>>(&f, |_| {}).is_err());
        assert_eq!(std::fs::metadata(&f).unwrap().len(), MAX_STATE + 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_planted_temp_file_is_left_alone_and_temp_names_differ() {
        let d = dir("tmp");
        let f = d.join("x.json");
        std::fs::create_dir_all(&d).unwrap();
        let planted = d.join(format!("x.{}.tmp", std::process::id()));
        std::fs::write(&planted, "planted").unwrap();
        write_json(&f, &BTreeMap::from([("a", 1)])).unwrap();
        assert_eq!(std::fs::read_to_string(&planted).unwrap(), "planted");
        let (a, _fa) = create_temp(&f).unwrap();
        let (b, _fb) = create_temp(&f).unwrap();
        assert_ne!(a, b);
        assert!(a.exists() && b.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_elevated_run_refuses_a_linked_state_folder() {
        let d = dir("links");
        let root = d.join("update");
        let target = d.join("admin-only");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(target.join("old.log"), "x").unwrap();
        let logs = root.join("logs");
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&logs).arg(&target).output().unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stdout));
        let e = refuse_links_if(true, &root, &logs).unwrap_err();
        assert!(format!("{e:#}").contains("is a link"), "{e:#}");
        // Below a linked folder too.
        assert!(refuse_links_if(true, &root, &logs.join("sub")).is_err());
        // Not elevated, or a plain folder, or a folder outside the state folder: allowed.
        refuse_links_if(false, &root, &logs).unwrap();
        refuse_links_if(true, &root, &root).unwrap();
        refuse_links_if(true, &root, &root.join("cache")).unwrap();
        refuse_links_if(true, &root, &target).unwrap();
        let _ = std::process::Command::new("cmd").args(["/c", "rmdir"]).arg(&logs).output();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_file_that_wont_parse_is_never_written_over() {
        let d = dir("broken");
        let f = d.join("x.json");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(&f, r#"{"a": 1, "b": "#).unwrap();
        let e = change_json::<BTreeMap<String, i32>>(&f, |m| {
            m.insert("c".into(), 3);
        })
        .unwrap_err();
        assert!(format!("{e:#}").contains("doesn't parse"), "{e:#}");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), r#"{"a": 1, "b": "#);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_bom_is_read_and_a_change_keeps_every_entry() {
        let d = dir("bom");
        let f = d.join("sub").join("x.json");
        assert!(read_json::<Vec<String>>(&f).unwrap().is_none());
        write_json(&f, &BTreeMap::from([("a", 1)])).unwrap();
        let text = std::fs::read_to_string(&f).unwrap();
        std::fs::write(&f, format!("\u{feff}{text}")).unwrap();
        change_json::<BTreeMap<String, i32>>(&f, |m| {
            m.insert("b".into(), 2);
        })
        .unwrap();
        let m: BTreeMap<String, i32> = read_json(&f).unwrap().unwrap();
        assert_eq!(m, BTreeMap::from([("a".into(), 1), ("b".into(), 2)]));
        assert_eq!(std::fs::read_dir(f.parent().unwrap()).unwrap().count(), 1, "no temp or lock file is left");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn changes_from_two_threads_at_once_keep_both() {
        let d = dir("race");
        let f = d.join("x.json");
        std::thread::scope(|s| {
            for t in 0..2 {
                let f = &f;
                s.spawn(move || {
                    for i in 0..40 {
                        change_cache::<BTreeMap<String, i32>>(f, |m| {
                            m.insert(format!("{t}-{i}"), i);
                        })
                        .unwrap();
                    }
                });
            }
        });
        let m: BTreeMap<String, i32> = read_json(&f).unwrap().unwrap();
        assert_eq!(m.len(), 80);
        // A cache that won't parse is rebuilt.
        std::fs::write(&f, "{").unwrap();
        change_cache::<BTreeMap<String, i32>>(&f, |m| {
            m.insert("a".into(), 1);
        })
        .unwrap();
        assert_eq!(read_json::<BTreeMap<String, i32>>(&f).unwrap().unwrap().len(), 1);
        // A change that changes nothing writes nothing.
        let before = std::fs::metadata(&f).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        change_cache::<BTreeMap<String, i32>>(&f, |m| {
            m.insert("a".into(), 1);
        })
        .unwrap();
        assert_eq!(std::fs::metadata(&f).unwrap().modified().unwrap(), before);
        let none = d.join("none.json");
        change_cache::<BTreeMap<String, i32>>(&none, |_| {}).unwrap();
        assert!(!none.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_cache_that_cant_be_read_now_keeps_its_entries() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = dir("held");
        let f = d.join("x.json");
        write_json(&f, &BTreeMap::from([("a", 1)])).unwrap();
        // As a virus scan can: open with no sharing.
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&f).unwrap();
        assert!(change_cache::<BTreeMap<String, i32>>(&f, |m| m.clear()).is_err());
        drop(held);
        assert_eq!(read_json::<BTreeMap<String, i32>>(&f).unwrap().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_change_waits_for_the_lock_rather_than_failing() {
        let d = dir("wait");
        let f = d.join("x.json");
        let start = std::time::Instant::now();
        std::thread::scope(|s| {
            let held = lock(&f).unwrap();
            s.spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(200));
                drop(held);
            });
            change_cache::<BTreeMap<String, i32>>(&f, |m| {
                m.insert("a".into(), 1);
            })
            .unwrap();
        });
        assert!(start.elapsed() >= std::time::Duration::from_millis(200));
        assert_eq!(read_json::<BTreeMap<String, i32>>(&f).unwrap().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn two_menus_turning_rows_off_keep_both() {
        let d = dir("disabled");
        let f = d.join("disabled.json");
        // Each menu read an empty list; both changes stay.
        set_disabled(Some(&f), "b", true).unwrap();
        set_disabled(Some(&f), "a", true).unwrap();
        assert_eq!(read_disabled(Some(&f)).unwrap(), ["a", "b"]);
        set_disabled(Some(&f), "b", false).unwrap();
        assert_eq!(read_disabled(Some(&f)).unwrap(), ["a"]);
        std::fs::write(&f, "[").unwrap();
        assert!(set_disabled(Some(&f), "c", true).is_err());
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "[");
        let _ = std::fs::remove_dir_all(&d);
    }
}
