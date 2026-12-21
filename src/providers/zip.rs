//! A program shipped as a zip at a fixed URL that carries no version (a nightly or rolling build).
//! The check compares the zip's ETag with the one saved at the last install; before the first,
//! the zip's date against the installed build's date. The install unpacks the zip beside the
//! program's folder and checks it there: every program file signed, every other file plain text or
//! named in the row. It stops what runs from the folder (and its scheduled task), swaps the
//! folder, and starts the task again.

use super::{Entry, Meta, Provider};
use crate::check::{Check, Found};
use crate::{step, sys, tool};
use anyhow::{Context, Result, anyhow, bail};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

pub struct Zip {
    meta: Meta,
    url: String,
    /// Under the program's folder; the folder it is in gets swapped.
    exe: PathBuf,
    signer: String,
    /// Files in the exe's folder that may be unsigned, as paths from it with `*` for any run of
    /// characters. Any file that is neither a program nor listed, or a plain .txt or .md, fails.
    unsigned: Vec<regex::Regex>,
    /// Reads `<exe> --version`: a `version` group, and an optional `built` group of Unix seconds.
    version_re: Option<regex::Regex>,
    /// Builds stop working this many days after their build date; the check warns from halfway.
    expires_days: Option<u64>,
    /// A scheduled task that runs the program, stopped before the swap and started after it.
    task: Option<String>,
}

impl Zip {
    pub fn new(e: &Entry) -> Result<Self> {
        let url = e.need("url", &e.url)?;
        if !url.starts_with("https://") {
            bail!("{}: url must start with https://, so the download can't be changed on the way", e.name);
        }
        let dir = PathBuf::from(crate::sys::expand_env(&e.need("dir", &e.dir)?));
        let exe = dir.join(e.need("exe", &e.exe)?);
        if exe.parent() == Some(dir.as_path()) {
            bail!("{}: exe must be in a folder under dir (such as bin\\{}), so the folder can be swapped", e.name, e.exe.as_deref().unwrap_or(""));
        }
        refuse_broad_dir(&dir).with_context(|| format!("{}: dir", e.name))?;
        let unsigned =
            e.unsigned_files.iter().map(|p| unsigned_pattern(p)).collect::<Result<Vec<_>>>().with_context(|| format!("{}: unsigned_files", e.name))?;
        let host = url.split('/').nth(2).unwrap_or("").to_string();
        Ok(Zip {
            meta: e.meta(
                Some(format!("{host} zip")),
                &format!(
                    "download, check the signature, {}swap the program's folder (the old one is kept as <folder>.prev){}",
                    if e.task.is_some() { "stop the scheduled task, " } else { "stop what runs from it, " },
                    if e.task.is_some() { ", start the task" } else { "" }
                ),
            ),
            signer: {
                let s = e.need("signer", &e.signer)?;
                sys::signer_pattern(&s).with_context(|| e.name.clone())?;
                s
            },
            unsigned,
            version_re: e.version_regex.as_deref().map(regex::Regex::new).transpose()?,
            expires_days: e.expires_days,
            task: e.task.clone(),
            url,
            exe,
        })
    }

    fn bin(&self) -> &Path {
        self.exe.parent().unwrap()
    }

    /// The version and build time `<exe> --version` prints.
    fn version_of(&self, exe: &Path) -> Option<(String, Option<SystemTime>)> {
        let re = self.version_re.as_ref()?;
        let out = tool::version_output(exe).ok()?.1.join(" ");
        parse_version(re, &out)
    }
}

/// The `version` and `built` (Unix seconds) groups of `re` in `text`. A `built` past what a
/// SystemTime holds (a 14-digit build stamp, not seconds) is left unknown.
pub fn parse_version(re: &regex::Regex, text: &str) -> Option<(String, Option<SystemTime>)> {
    let c = re.captures(text)?;
    let built = c.name("built").and_then(|b| b.as_str().parse().ok()).and_then(|s| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(s)));
    Some((c.name("version")?.as_str().to_string(), built))
}

/// The warning for a build that stops working `days` after `built`: expired, or how many days
/// are left once half of them have gone. An end past what a date holds is no end to warn of.
fn expiry_warning(built: SystemTime, days: u64, now: SystemTime) -> Option<String> {
    match built.checked_add(Duration::from_secs(days.saturating_mul(86400)))?.duration_since(now) {
        Err(_) => Some("expired".to_string()),
        Ok(left) if left.as_secs() / 86400 <= days / 2 => Some(format!("expires in {} days", left.as_secs() / 86400)),
        _ => None,
    }
}

/// Whether the zip is newer than what is installed. `installed` is None when nothing is, else
/// the installed build's date when known. The ETags decide when both are known; a server that
/// sends none falls back to the dates (the zip more than a day after the build).
pub fn needs_update(installed: Option<Option<SystemTime>>, saved: Option<&str>, etag: &str, modified: SystemTime) -> bool {
    let Some(built) = installed else { return true };
    match saved.map(str::trim) {
        Some(saved) if !saved.is_empty() && !etag.is_empty() => saved != etag,
        // A build date too near the end of time for a day more is never older than the zip.
        _ => built.is_none_or(|b| b.checked_add(Duration::from_secs(86400)).is_some_and(|day_after| modified > day_after)),
    }
}

/// Unpacks `zip` into `to`. Refuses entries that would land outside `to`, links, and more than
/// `limit` bytes in all, so a broken or hostile zip can't write elsewhere or fill the disk.
pub fn unzip(zip: &Path, to: &Path, limit: u64) -> Result<()> {
    let mut a = zip::ZipArchive::new(std::fs::File::open(zip)?).context("not a zip file")?;
    if a.len() > UNZIP_ENTRIES {
        bail!("the zip has {} entries, more than {UNZIP_ENTRIES}", a.len());
    }
    let mut total = 0u64;
    for i in 0..a.len() {
        let mut f = a.by_index(i)?;
        let name = f.name().map(|n| n.to_string()).unwrap_or_default();
        let Some(rel) = f.enclosed_name() else { bail!("the zip has an entry outside its folder: {name}") };
        if f.is_symlink() {
            bail!("the zip has a link: {name}");
        }
        let out = to.join(rel);
        if f.is_dir() {
            std::fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p)?;
        }
        let mut w = std::fs::File::create(&out)?;
        // Counted as written, not as the zip claims.
        let n = std::io::copy(&mut std::io::Read::take(&mut f, limit - total + 1), &mut w)?;
        total += n;
        if total > limit {
            bail!("the zip unpacks to more than {} MB", limit >> 20);
        }
    }
    Ok(())
}

/// Every file under `dir`: program files (starting with "MZ", whatever the name: .exe, .dll,
/// .node, .pyd, or none) in `code`, the rest in `other`. Each program file must be signed,
/// because Windows loads a DLL from the program's own folder before the system's.
fn sort_files(dir: &Path, code: &mut Vec<PathBuf>, other: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            sort_files(&p, code, other);
        } else if starts_with_mz(&p) {
            code.push(p);
        } else {
            other.push(p);
        }
    }
}

/// A `*` pattern for a path from the exe's folder, as a regex over the lower-case path.
fn unsigned_pattern(p: &str) -> Result<regex::Regex> {
    let p = p.replace('/', "\\").to_lowercase();
    if p.trim().is_empty() {
        bail!("an empty pattern");
    }
    Ok(regex::Regex::new(&format!("^{}$", regex::escape(&p).replace(r"\*", ".*")))?)
}

/// Whether a file that isn't a program may be in the folder unsigned: plain text, or listed.
fn unsigned_allowed(rel: &str, unsigned: &[regex::Regex]) -> bool {
    let rel = rel.replace('/', "\\").to_lowercase();
    rel.ends_with(".txt") || rel.ends_with(".md") || unsigned.iter().any(|r| r.is_match(&rel))
}

/// Checks that every program file in `bin` is signed by `signer`, and that every other file is a
/// plain .txt or .md or matches `unsigned`: a signed exe loads an `app.asar`, a script or an
/// `.exe.config` beside it without checking it. The error names the first file that fails.
/// Gives the number of program files checked and `exe`'s signer.
fn verify_bin(bin: &Path, exe: &Path, signer: &str, unsigned: &[regex::Regex]) -> Result<(usize, String)> {
    let (mut code, mut other) = (Vec::new(), Vec::new());
    sort_files(bin, &mut code, &mut other);
    for f in &other {
        let rel = f.strip_prefix(bin).unwrap_or(f).to_string_lossy().into_owned();
        if !unsigned_allowed(&rel, unsigned) {
            bail!("{rel} is not a program and not in unsigned_files, so it can't be checked");
        }
    }
    let mut exe_signer = String::new();
    for f in &code {
        let s = sys::check_signature(f, signer).with_context(|| format!("{}", f.strip_prefix(bin).unwrap_or(f).display()))?;
        if f == exe {
            exe_signer = s;
        }
    }
    Ok((code.len(), exe_signer))
}

/// Refuses a `dir` that is a drive root or a known folder (or holds one), since the program's
/// folder inside it gets swapped and its programs stopped.
fn refuse_broad_dir(dir: &Path) -> Result<()> {
    let d = sys::normalize(dir);
    let root = d.trim_end_matches(':').chars().count() <= 1 || !d.contains('\\'); // allowed: a path's length, not text on screen
    let known = [
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "ProgramData",
        "SystemRoot",
        "SystemDrive",
        "PUBLIC",
        "TEMP",
        "TMP",
    ];
    let hit = known.iter().filter_map(|k| std::env::var(k).ok()).find(|v| {
        let v = sys::normalize(Path::new(v));
        !v.is_empty() && (v == d || v.starts_with(&format!("{d}\\")))
    });
    if root || hit.is_some() {
        bail!("{} is a drive root or a system or profile folder (or holds one); name a folder of the program's own", dir.display());
    }
    Ok(())
}

fn starts_with_mz(p: &Path) -> bool {
    let mut head = [0u8; 2];
    std::fs::File::open(p).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head)).is_ok() && head == *b"MZ"
}

/// The most entries a zip may have: a program's zip has thousands at most, and empty entries
/// don't count toward the size limit.
const UNZIP_ENTRIES: usize = 100_000;

/// yyyy-mm-dd in UTC, from days since 1970 (civil from days).
pub fn day(t: SystemTime) -> String {
    let days = t.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs() / 86400).unwrap_or(0) as i64;
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

impl Provider for Zip {
    fn meta(&self) -> &Meta {
        &self.meta
    }

    fn check(&self) -> Result<Found> {
        let installed = if self.exe.exists() {
            Some(match &self.version_re {
                Some(_) => self.version_of(&self.exe).ok_or_else(|| anyhow!("can't read the version from {} --version", self.exe.display()))?,
                None => ("installed".to_string(), std::fs::metadata(&self.exe).and_then(|m| m.modified()).ok()),
            })
        } else {
            None
        };
        let head = tool::head(&self.url)?;
        let get = |k: &str| head.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap_or_default();
        let etag = get("etag");
        let modified = httpdate::parse_http_date(&get("last-modified")).map_err(|_| anyhow!("{} sent no Last-Modified date", self.url))?;
        let saved = std::fs::read_to_string(self.bin().join(".update-etag")).ok();
        let update = needs_update(installed.as_ref().map(|(_, b)| *b), saved.as_deref(), &etag, modified);
        let mut warning = None;
        if let (Some((_, Some(built))), Some(days)) = (&installed, self.expires_days) {
            warning = expiry_warning(*built, days, SystemTime::now());
        }
        Ok(Found {
            installed: installed.map(|(v, b)| match b {
                Some(b) => format!("{v} ({})", day(b)),
                None => v,
            }),
            latest: Some(format!("build {}", day(modified))),
            update,
            warning,
            data: serde_json::json!({ "etag": etag }),
            ..Default::default()
        })
    }

    fn install(&self, c: &Check) -> Result<()> {
        let dir = sys::TempDir::new(&self.meta.name)?;
        // Unpacked beside the target, so the new files inherit the target's folder permissions and
        // not the user-writable temp folder's, and nothing can change them between check and swap.
        let stage = stage_dir(self.bin());
        let _ = std::fs::remove_dir_all(&stage);
        let done = self.swap(c, &stage, &dir.join("download.zip"));
        let _ = std::fs::remove_dir_all(&stage);
        done
    }
}

impl Zip {
    fn swap(&self, c: &Check, work: &Path, zip: &Path) -> Result<()> {
        let exe_name = self.exe.file_name().unwrap().to_string_lossy().into_owned();
        step::step("download", || tool::download(&self.url, zip))?;
        let new_bin = step::step("unpack and verify signatures", || {
            std::fs::create_dir_all(work)?;
            unzip(zip, work, UNZIP_LIMIT)?;
            let exe = find_file(work, &exe_name).ok_or_else(|| anyhow!("no {exe_name} in the zip"))?;
            let bin = exe.parent().unwrap().to_path_buf();
            let (n, signer) = verify_bin(&bin, &exe, &self.signer, &self.unsigned)?;
            let v = self.version_of(&exe).map(|(v, _)| format!(" · {v}")).unwrap_or_default();
            step::note(format!("{} signed by {signer}{v}", if n == 1 { "exe".to_string() } else { format!("{n} files") }));
            Ok(bin)
        })?;
        let mut stopped = false;
        let swapped = (|| -> Result<()> {
            step::step("stop the program", || {
                if let Some(t) = &self.task {
                    let _ = tool::with_limit(tool::TASK_LIMIT, || {
                        tool::capture({
                            let mut c = std::process::Command::new(sys::system_exe("schtasks.exe"));
                            c.args(["/End", "/TN", t]);
                            c
                        })
                    });
                }
                for p in sys::processes_under(self.bin()) {
                    sys::kill(&p);
                }
                stopped = true;
                Ok(())
            })?;
            let folder = self.bin().file_name().unwrap().to_string_lossy().into_owned();
            step::step(&format!("swap {folder}\\"), || {
                swap_folder(&new_bin, self.bin())?;
                std::fs::write(self.bin().join(".update-etag"), c.data["etag"].as_str().unwrap_or(""))?; // allowed: a marker in the program's folder, rewritten each install
                step::note(format!("old build kept in {folder}.prev\\"));
                Ok(())
            })
        })();
        if stopped && let Some(task) = &self.task {
            step::step("start the scheduled task", || {
                let _ = tool::with_limit(tool::TASK_LIMIT, || {
                    tool::capture({
                        let mut c = std::process::Command::new(sys::system_exe("schtasks.exe"));
                        c.args(["/Run", "/TN", task]);
                        c
                    })
                });
                let exe = sys::normalize(&self.exe);
                let deadline = Instant::now() + Duration::from_secs(20);
                loop {
                    std::thread::sleep(Duration::from_millis(500));
                    step::show("");
                    if sys::processes().iter().any(|p| !p.path.is_empty() && sys::normalize(Path::new(&p.path)) == exe) {
                        break;
                    }
                    if Instant::now() > deadline {
                        bail!("{} did not start within 20 s of starting the task {task}", self.exe.display());
                    }
                }
                if let Some((v, b)) = self.version_of(&self.exe) {
                    step::note(format!("running {v}{}", b.map(|b| format!(", built {}", day(b))).unwrap_or_default()));
                }
                Ok(())
            })?;
        }
        swapped
    }
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.is_dir() {
            if let Some(f) = find_file(&p, name) {
                return Some(f);
            }
        } else if p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(name)) {
            return Some(p);
        }
    }
    None
}

/// Where a zip is unpacked and checked: `<bin>.new`, beside the folder it replaces.
fn stage_dir(bin: &Path) -> PathBuf {
    bin.with_file_name(format!("{}.new", bin.file_name().unwrap_or_default().to_string_lossy()))
}

/// The most a zip may unpack to.
const UNZIP_LIMIT: u64 = 4 << 30;

/// Puts `new` where `bin` is, keeping the old one as `<bin>.prev`. If the new one can't be moved
/// in, the old one goes back, so the program is never left without its folder.
pub fn swap_folder(new: &Path, bin: &Path) -> Result<()> {
    let folder = bin.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let prev = bin.with_file_name(format!("{folder}.prev"));
    let _ = std::fs::remove_dir_all(&prev);
    let had = bin.exists();
    if had {
        std::fs::rename(bin, &prev).with_context(|| format!("couldn't move {folder}\\ aside"))?;
    }
    if let Err(e) = move_dir(new, bin) {
        let _ = std::fs::remove_dir_all(bin);
        if had {
            std::fs::rename(&prev, bin).with_context(|| format!("{e:#}; and couldn't put the old {folder}\\ back from {folder}.prev"))?;
        }
        return Err(e.context(format!("couldn't move the new {folder}\\ in; the old one is back")));
    }
    Ok(())
}

/// Moves a folder, copying when it is on another drive.
fn move_dir(from: &Path, to: &Path) -> Result<()> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_dir(from, to)?;
    let _ = std::fs::remove_dir_all(from);
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)?.flatten() {
        let p = e.path();
        let t = to.join(e.file_name());
        if p.is_dir() { copy_dir(&p, &t)? } else { std::fs::copy(&p, &t).map(|_| ())? }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_and_build_day_come_from_the_regex() {
        let re = regex::Regex::new(r"app (?<version>\d+\.\d+\.\d+)\S* build (?<built>\d+)").unwrap();
        let (v, b) = parse_version(&re, "app 1.3.10.24 build 1793210468 (20261028)").unwrap();
        assert_eq!(v, "1.3.10");
        assert_eq!(day(b.unwrap()), "2026-10-28");
        assert_eq!(day(SystemTime::UNIX_EPOCH), "1970-01-01");
        let plain = regex::Regex::new(r"v(?<version>\S+)").unwrap();
        assert_eq!(parse_version(&plain, "tool v2.1").unwrap(), ("2.1".to_string(), None));
        // A date stamp where seconds were expected: no crash, the version without a date.
        let (v, b) = parse_version(&re, "app 1.3.10 build 20261215093000").unwrap();
        assert_eq!((v.as_str(), b), ("1.3.10", None));
    }

    #[test]
    fn a_build_warns_once_half_its_days_are_gone() {
        let day = Duration::from_secs(86400);
        let built = SystemTime::UNIX_EPOCH + 1000 * day;
        assert_eq!(expiry_warning(built, 30, built + 10 * day), None);
        assert_eq!(expiry_warning(built, 30, built + 20 * day).as_deref(), Some("expires in 10 days"));
        assert_eq!(expiry_warning(built, 30, built + 31 * day).as_deref(), Some("expired"));
        // Days past what a date holds: no end, no crash.
        assert_eq!(expiry_warning(built, u64::MAX, built), None);
    }

    /// A test's own folder, removed when it ends.
    struct Tmp(PathBuf);
    impl Tmp {
        fn new(tag: &str) -> Tmp {
            let d = std::env::temp_dir().join(format!("update-zip-test-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Tmp(d)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn make_zip(path: &Path, files: &[(&str, &[u8])]) {
        let mut w = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, data) in files {
            w.start_file(*name, zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)).unwrap();
            std::io::Write::write_all(&mut w, data).unwrap();
        }
        w.finish().unwrap();
    }

    #[test]
    fn every_program_file_beside_the_exe_must_be_signed() {
        let Some(git) = sys::signed_exe() else { return };
        let t = Tmp::new("verify");
        let bin = t.0.join("bin");
        std::fs::create_dir_all(bin.join("plugins")).unwrap();
        let exe = bin.join("app.exe");
        std::fs::copy(&git, &exe).unwrap();
        std::fs::write(bin.join("readme.txt"), "not a program").unwrap();
        let (n, signer) = verify_bin(&bin, &exe, "Johannes Schindelin", &[]).unwrap();
        assert_eq!(n, 1);
        assert!(signer.contains("Johannes Schindelin"), "{signer}");
        // This unsigned test program, as a DLL and as a Node addon with a name no list would hold.
        let unsigned = std::env::current_exe().unwrap();
        std::fs::copy(&unsigned, bin.join(r"plugins\addon.node")).unwrap();
        let e = format!("{:#}", verify_bin(&bin, &exe, "Johannes Schindelin", &[]).unwrap_err());
        assert!(e.contains(r"plugins\addon.node"), "{e}");
        std::fs::remove_file(bin.join(r"plugins\addon.node")).unwrap();
        std::fs::copy(&unsigned, bin.join(r"plugins\version.dll")).unwrap();
        let e = format!("{:#}", verify_bin(&bin, &exe, "Johannes Schindelin", &[]).unwrap_err());
        assert!(e.contains(r"plugins\version.dll"), "{e}");
    }

    #[test]
    fn a_file_that_is_not_a_program_must_be_plain_text_or_listed() {
        let t = Tmp::new("unsigned");
        let bin = t.0.join("bin");
        std::fs::create_dir_all(bin.join("res")).unwrap();
        let exe = bin.join("app.exe");
        std::fs::write(bin.join("CHANGELOG.md"), "notes").unwrap();
        std::fs::write(bin.join(r"res\LICENSES.TXT"), "text").unwrap();
        assert_eq!(verify_bin(&bin, &exe, "x", &[]).unwrap().0, 0);
        for (name, listed) in [("x.ps1", r"res\*.js"), (r"res\app.asar", "app.js"), ("app.exe.config", "other.config")] {
            let f = bin.join(name);
            std::fs::write(&f, "payload").unwrap();
            let e = format!("{:#}", verify_bin(&bin, &exe, "x", &[unsigned_pattern(listed).unwrap()]).unwrap_err());
            assert!(e.contains(name) && e.contains("unsigned_files"), "{e}");
            // Listed by exact name, or by a pattern, it passes.
            let ok = [unsigned_pattern(&name.to_uppercase().replace('\\', "/")).unwrap()];
            assert!(verify_bin(&bin, &exe, "x", &ok).is_ok(), "{name}");
            let ok = [unsigned_pattern("*.ps1").unwrap(), unsigned_pattern("res/*").unwrap(), unsigned_pattern("*.config").unwrap()];
            assert!(verify_bin(&bin, &exe, "x", &ok).is_ok(), "{name}");
            std::fs::remove_file(f).unwrap();
        }
    }

    #[test]
    fn a_drive_root_or_a_known_folder_is_not_a_program_folder() {
        for bad in [r"C:\", "C:", r"C:\Users"] {
            assert!(refuse_broad_dir(Path::new(bad)).is_err(), "{bad}");
        }
        for var in ["USERPROFILE", "LOCALAPPDATA", "APPDATA", "ProgramFiles"] {
            let v = std::env::var(var).unwrap();
            assert!(refuse_broad_dir(Path::new(&v)).is_err(), "{var}");
        }
        assert!(refuse_broad_dir(Path::new(&sys::expand_env(r"%LOCALAPPDATA%\soloist"))).is_ok());
        assert!(refuse_broad_dir(Path::new(r"C:\Program Files\Acme")).is_ok());
        let mut e = Entry {
            name: "x".into(),
            kind: "zip".into(),
            url: Some("https://h/x.zip".into()),
            dir: Some("%USERPROFILE%".into()),
            exe: Some(r"bin\x.exe".into()),
            signer: Some("x".into()),
            ..Default::default()
        };
        assert!(format!("{:#}", Zip::new(&e).err().unwrap()).contains("x: dir"));
        e.dir = Some(r"%LOCALAPPDATA%\x".into());
        assert!(Zip::new(&e).is_ok());
    }

    #[test]
    fn the_zip_is_checked_beside_the_folder_it_replaces() {
        assert_eq!(stage_dir(Path::new(r"C:\Program Files\Acme\bin")), Path::new(r"C:\Program Files\Acme\bin.new"));
    }

    #[test]
    fn a_zip_unpacks_inside_its_folder_and_within_the_limit() {
        let t = Tmp::new("unzip");
        let good = t.0.join("good.zip");
        make_zip(&good, &[("app/bin/app.exe", b"exe"), ("app/readme.txt", b"hi")]);
        unzip(&good, &t.0.join("out"), 1 << 20).unwrap();
        assert_eq!(std::fs::read(t.0.join(r"out\app\bin\app.exe")).unwrap(), b"exe");

        let evil = t.0.join("evil.zip");
        make_zip(&evil, &[("../evil.txt", b"x")]);
        let e = format!("{:#}", unzip(&evil, &t.0.join("out2"), 1 << 20).unwrap_err());
        assert!(e.contains("outside its folder"), "{e}");
        assert!(!t.0.join("evil.txt").exists());

        let big = t.0.join("big.zip");
        make_zip(&big, &[("a.bin", &[0u8; 2048]), ("b.bin", &[0u8; 2048])]);
        let e = format!("{:#}", unzip(&big, &t.0.join("out3"), 3000).unwrap_err());
        assert!(e.contains("more than"), "{e}");
    }

    #[test]
    fn a_failed_folder_swap_puts_the_old_folder_back() {
        let t = Tmp::new("swap");
        let bin = t.0.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("app.exe"), "old").unwrap();
        // The new folder doesn't exist, so moving it in fails.
        assert!(swap_folder(&t.0.join("missing"), &bin).is_err());
        assert_eq!(std::fs::read_to_string(bin.join("app.exe")).unwrap(), "old");
        assert!(!t.0.join("bin.prev").exists());

        let new = t.0.join("new");
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(new.join("app.exe"), "new").unwrap();
        swap_folder(&new, &bin).unwrap();
        assert_eq!(std::fs::read_to_string(bin.join("app.exe")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(t.0.join(r"bin.prev\app.exe")).unwrap(), "old");
    }

    #[test]
    fn a_copy_that_fails_halfway_puts_the_old_folder_back() {
        use std::os::windows::fs::OpenOptionsExt;
        let t = Tmp::new("swap-copy");
        let bin = t.0.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("app.exe"), "old").unwrap();
        let new = t.0.join("new");
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(new.join("a.dll"), "copied first").unwrap();
        std::fs::write(new.join("z.dll"), "held").unwrap();
        // Open with no sharing: the folder can't be renamed, so it is copied, and this file
        // can't be read, so the copy fails after a.dll.
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(new.join("z.dll")).unwrap();
        let e = format!("{:#}", swap_folder(&new, &bin).unwrap_err());
        drop(held);
        assert!(new.join("z.dll").exists(), "the rename went through, so the copy wasn't tested");
        assert!(e.contains("the old one is back"), "{e}");
        let left: Vec<_> = std::fs::read_dir(&bin).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["app.exe"]);
        assert_eq!(std::fs::read_to_string(bin.join("app.exe")).unwrap(), "old");
        assert!(!t.0.join("bin.prev").exists());
    }

    #[test]
    fn etags_decide_and_a_server_without_one_falls_back_to_dates() {
        let day = Duration::from_secs(86400);
        let built = SystemTime::UNIX_EPOCH + 1000 * day;
        assert!(needs_update(None, None, "a", built));
        assert!(!needs_update(Some(Some(built)), Some("a"), "a", built + 5 * day));
        assert!(needs_update(Some(Some(built)), Some("a"), "b", built));
        // No ETag from the server, or none saved: the dates decide.
        assert!(needs_update(Some(Some(built)), Some(""), "", built + 2 * day));
        assert!(!needs_update(Some(Some(built)), Some(""), "", built));
        assert!(needs_update(Some(Some(built)), None, "a", built + 2 * day));
        // A build date a day from the end of what a date holds: not older, and no crash.
        let last = (1..64).rev().map(|b| Duration::from_secs(1 << b)).fold(SystemTime::UNIX_EPOCH, |t, d| t.checked_add(d).unwrap_or(t));
        assert!(!needs_update(Some(Some(last)), None, "", last));
    }

    #[test]
    fn the_zip_url_must_be_https() {
        let e = Entry {
            name: "x".into(),
            kind: "zip".into(),
            url: Some("http://h/x.zip".into()),
            dir: Some(r"C:\x".into()),
            exe: Some(r"bin\x.exe".into()),
            signer: Some("^X$".into()),
            ..Default::default()
        };
        assert!(format!("{:#}", Zip::new(&e).err().unwrap()).contains("https://"));
    }

    #[test]
    fn exe_must_sit_in_a_folder_that_can_be_swapped() {
        let mut e = Entry {
            name: "x".into(),
            kind: "zip".into(),
            url: Some("https://h/x.zip".into()),
            dir: Some(r"C:\x".into()),
            signer: Some("^X$".into()),
            ..Default::default()
        };
        e.exe = Some("x.exe".into());
        assert!(Zip::new(&e).is_err());
        e.exe = Some(r"bin\x.exe".into());
        let z = Zip::new(&e).unwrap();
        assert_eq!(z.bin(), Path::new(r"C:\x\bin"));
        assert_eq!(z.meta.source.as_deref(), Some("h zip"));
    }
}
