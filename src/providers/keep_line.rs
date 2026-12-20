//! Keeps one line of a program's config across an upgrade that writes a new config in a new
//! folder. A database server's installer can put each major version in a folder of its own,
//! with a fresh config whose data path is an empty folder, so after a major upgrade the server
//! runs on an empty database while the data stays in the old version's folder.
//!
//! Before the install, the matching line of every config the path pattern finds is read. After
//! it, a config that is new gets that line, and a service restarts to read it. Writing under
//! Program Files and restarting a service take admin rights, so that runs elevated.

use super::Entry;
use crate::{step, sys};
use anyhow::{Result, bail};
use std::path::{Path, PathBuf};

pub struct KeepLine {
    /// A path with `*` in any of its folder or file names.
    files: String,
    line: regex::Regex,
    service: Option<String>,
}

/// The configs found, and their matching line when they have one.
pub type Snapshot = Vec<(PathBuf, Option<String>)>;

impl KeepLine {
    pub fn new(e: &Entry) -> Result<Option<Self>> {
        let Some(files) = &e.keep_line_in else {
            if e.keep_line.is_some() || e.restart_service.is_some() {
                bail!("{}: keep_line and restart_service need keep_line_in", e.name);
            }
            return Ok(None);
        };
        let line = regex::Regex::new(&e.need("keep_line", &e.keep_line)?)?;
        Ok(Some(KeepLine { files: files.clone(), line, service: e.restart_service.clone() }))
    }

    pub fn snapshot(&self) -> Snapshot {
        self.scan().into_iter().map(|(p, l, _)| (p, l)).collect()
    }

    /// Each config found, its matching line, and the SHA-256 of the bytes that line came from.
    fn scan(&self) -> Vec<(PathBuf, Option<String>, Option<[u8; 32]>)> {
        glob(&self.files)
            .into_iter()
            .map(|p| {
                let bytes = std::fs::read(&p).ok();
                let l = bytes.as_ref().and_then(|b| String::from_utf8_lossy(b).lines().find(|l| self.line.is_match(l)).map(str::to_string));
                let h = bytes.as_ref().map(|b| sha256(b));
                (p, l, h)
            })
            .collect()
    }

    /// After a successful install: gives each new config the line the old ones had.
    pub fn apply(&self, before: &Snapshot) -> Result<()> {
        let scan = self.scan();
        let now: Snapshot = scan.iter().map(|(p, l, _)| (p.clone(), l.clone())).collect();
        let changes = match plan(before, &now) {
            Plan::Nothing => return Ok(()),
            Plan::Unsure(why) => {
                step::step("check the config carried over", || -> Result<()> { bail!("{why}; check it by hand") })?;
                return Ok(());
            }
            Plan::Change(c) => c,
        };
        let keep = changes[0].2.trim().to_string();
        let restart = self.service.as_deref().map(|s| format!(", restart {s}")).unwrap_or_default();
        step::step(&format!("keep `{keep}` in the new config{restart} (accept the UAC prompt)"), || {
            // The elevated script writes by path, so a link anywhere in it would send the write elsewhere.
            if let Some((p, ..)) = changes.iter().find(|(p, ..)| has_reparse_point(p)) {
                bail!("{} has a link in its path, so it isn't edited as administrator", p.display());
            }
            let hashes: Vec<String> = changes
                .iter()
                .map(|(p, ..)| {
                    scan.iter().find(|(q, ..)| q == p).and_then(|(.., h)| h.as_ref()).map(hex).ok_or_else(|| anyhow::anyhow!("couldn't read {}", p.display()))
                })
                .collect::<Result<_>>()?;
            let args = powershell_args(&ps_script(&changes, &hashes, self.service.as_deref()))?;
            let code = sys::run_elevated(&sys::windows_powershell(), &args);
            if code? != 0 {
                bail!("couldn't change the config: {}", changes.iter().map(|c| c.0.display().to_string()).collect::<Vec<_>>().join(", "));
            }
            let after = self.snapshot();
            for (p, _, want) in &changes {
                if !after.iter().any(|(q, l)| q == p && l.as_ref() == Some(want)) {
                    bail!("{} still doesn't have `{}`", p.display(), want.trim());
                }
            }
            step::note(changes.iter().map(|c| c.0.display().to_string()).collect::<Vec<_>>().join(", "));
            Ok(())
        })
    }
}

#[derive(Debug, PartialEq)]
pub enum Plan {
    Nothing,
    Unsure(String),
    /// (file, its line now, the line it gets)
    Change(Vec<(PathBuf, String, String)>),
}

/// Configs in `after` that weren't in `before` get the line the old configs agree on. A new
/// config without such a line is reported: its program may start on an empty data folder.
pub fn plan(before: &Snapshot, after: &Snapshot) -> Plan {
    let new: Vec<&(PathBuf, Option<String>)> = after.iter().filter(|(p, _)| !before.iter().any(|(q, _)| q == p)).collect();
    let mut old: Vec<&String> = before.iter().filter_map(|(_, l)| l.as_ref()).collect();
    if new.is_empty() || old.is_empty() {
        return Plan::Nothing;
    }
    if let Some((p, _)) = new.iter().find(|(_, l)| l.is_none()) {
        return Plan::Unsure(format!("{} has no line like `{}`", p.display(), old[0].trim()));
    }
    old.sort();
    old.dedup();
    if old.len() > 1 {
        return Plan::Unsure(format!(
            "the old configs differ ({}), so none was copied",
            old.iter().map(|l| format!("`{}`", l.trim())).collect::<Vec<_>>().join(", ")
        ));
    }
    let keep = old[0];
    let c: Vec<_> =
        new.into_iter().filter_map(|(p, l)| Some((p, l.as_ref()?))).filter(|(_, l)| *l != keep).map(|(p, l)| (p.clone(), l.clone(), keep.clone())).collect();
    if c.is_empty() { Plan::Nothing } else { Plan::Change(c) }
}

/// A string as PowerShell code that builds it from character codes, so the script is plain ASCII
/// and no quote or code page in the data can end a string early.
fn ps_quote(s: &str) -> String {
    let codes: Vec<String> = s.encode_utf16().map(|c| c.to_string()).collect();
    format!("([string]::new([char[]]@({})))", codes.join(","))
}

/// The elevated script: it refuses a file with a link in its path or whose bytes hash differently
/// from the ones the plan was made from. In each file, the first whole line that reads `from`
/// becomes `to` (the line the check found; a comment holding the same text stays), and the file
/// keeps its encoding, a byte order mark or none.
fn ps_script(changes: &[(PathBuf, String, String)], hashes: &[String], service: Option<&str>) -> String {
    let mut s = String::from(
        "$ErrorActionPreference = 'Stop'\ntry {\n  function Test-Link($f) { $q = $f; while ($q) { if ((Get-Item -LiteralPath $q -Force).Attributes -band 1024) { return $true }; $q = Split-Path -Parent $q }; return $false }\n",
    );
    for ((p, from, to), hash) in changes.iter().zip(hashes) {
        let p = ps_quote(&p.to_string_lossy());
        s += &format!(
            "  if (Test-Link {p}) {{ exit 1 }}
  $b = [IO.File]::ReadAllBytes({p})
  if (([BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash($b)) -replace '-', '') -ne '{hash}') {{ exit 1 }}
  $r = [IO.StreamReader]::new([IO.MemoryStream]::new($b), [Text.UTF8Encoding]::new($false), $true)
  $t = $r.ReadToEnd(); $e = $r.CurrentEncoding; $r.Close()
  $m = [regex]::Match($t, '(?m)^' + [regex]::Escape({from}) + '(?=\\r?$)')
  if (-not $m.Success) {{ exit 1 }}
  [IO.File]::WriteAllText({p}, $t.Substring(0, $m.Index) + {to} + $t.Substring($m.Index + $m.Length), $e)
",
            from = ps_quote(from),
            to = ps_quote(to)
        );
    }
    if let Some(svc) = service {
        s += &format!("  Restart-Service -Name {} -Force\n", ps_quote(svc));
    }
    s + "} catch { exit 1 }\n"
}

/// The most characters CreateProcess takes for a whole command line.
const COMMAND_LINE_MAX: usize = 32767;

/// The arguments that run `script` in Windows PowerShell with no file: a file in a user-writable
/// folder can be replaced while the UAC prompt waits. Fails when the command line would be longer
/// than ShellExecuteEx passes on.
fn powershell_args(script: &str) -> Result<String> {
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let args = format!("-NoProfile -NonInteractive -EncodedCommand {}", base64(&bytes));
    let total = sys::windows_powershell().to_string_lossy().len() + 3 + args.len();
    if total > COMMAND_LINE_MAX {
        bail!("the script to edit these configs is {total} characters as a command line, over the {COMMAND_LINE_MAX} Windows allows; match fewer configs");
    }
    Ok(args)
}

fn base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { T[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

fn hex(h: &[u8; 32]) -> String {
    h.iter().map(|b| format!("{b:02X}")).collect()
}

/// SHA-256 from Windows' CNG, the same hash the elevated script takes with .NET.
fn sha256(data: &[u8]) -> [u8; 32] {
    use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
    let mut out = [0u8; 32];
    // SAFETY: a built-in algorithm handle, no key, the input slice and a 32-byte output buffer.
    let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, std::ptr::null(), 0, data.as_ptr(), data.len() as u32, out.as_mut_ptr(), 32) };
    assert_eq!(status, 0, "BCryptHash failed");
    out
}

/// Whether `p`, or any folder above it, is a link (a junction or symlink).
pub fn has_reparse_point(p: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    p.ancestors().any(|a| !a.as_os_str().is_empty() && std::fs::symlink_metadata(a).is_ok_and(|m| m.file_attributes() & 0x400 != 0))
}

/// The files a path with `*` in its names matches, in name order.
pub fn glob(pattern: &str) -> Vec<PathBuf> {
    let mut found = vec![PathBuf::new()];
    for part in Path::new(pattern).components() {
        let name = part.as_os_str().to_string_lossy();
        if !name.contains('*') {
            for f in &mut found {
                f.push(part);
            }
            continue;
        }
        let re = regex::Regex::new(&format!("(?i)^{}$", regex::escape(&name).replace(r"\*", ".*"))).unwrap();
        let mut next = Vec::new();
        for f in &found {
            let Ok(dir) = std::fs::read_dir(f) else { continue };
            let mut names: Vec<_> = dir.flatten().map(|e| e.file_name()).filter(|n| re.is_match(&n.to_string_lossy())).collect();
            names.sort();
            next.extend(names.into_iter().map(|n| f.join(n)));
        }
        found = next;
    }
    found.into_iter().filter(|p| p.is_file()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(rows: &[(&str, &str)]) -> Snapshot {
        rows.iter().map(|(p, l)| (PathBuf::from(p), Some(l.to_string()))).collect()
    }

    #[test]
    fn a_new_config_gets_the_old_line() {
        let before = snap(&[(r"S\8.0\acme.cfg", r"  dataPath: S\8.0\data")]);
        let after = snap(&[(r"S\9.0\acme.cfg", r"  dataPath: S\9.0\data")]);
        assert_eq!(
            plan(&before, &after),
            Plan::Change(vec![(PathBuf::from(r"S\9.0\acme.cfg"), r"  dataPath: S\9.0\data".into(), r"  dataPath: S\8.0\data".into())])
        );
        assert_eq!(plan(&before, &before), Plan::Nothing, "a minor upgrade keeps its config");
        assert_eq!(plan(&snap(&[]), &after), Plan::Nothing, "a first install has nothing to keep");
        let same = snap(&[(r"S\9.0\acme.cfg", r"  dataPath: S\8.0\data")]);
        assert_eq!(plan(&before, &same), Plan::Nothing);
        let two = snap(&[(r"S\7.0\acme.cfg", "dataPath: a"), (r"S\8.0\acme.cfg", "dataPath: b")]);
        assert!(matches!(plan(&two, &after), Plan::Unsure(_)));
        // A new config without the line at all: said, not passed over.
        let bare: Snapshot = vec![(PathBuf::from(r"S\9.0\acme.cfg"), None)];
        assert_eq!(plan(&before, &bare), Plan::Unsure(r"S\9.0\acme.cfg has no line like `dataPath: S\8.0\data`".into()));
    }

    #[test]
    fn glob_matches_stars_in_folder_names() {
        let root = std::env::temp_dir().join(format!("update-test-glob-{}", std::process::id()));
        for v in ["8.0", "9.0", "x"] {
            std::fs::create_dir_all(root.join(v).join("bin")).unwrap();
        }
        std::fs::write(root.join(r"8.0\bin\acme.cfg"), "a").unwrap();
        std::fs::write(root.join(r"9.0\bin\acme.cfg"), "b").unwrap();
        let found = glob(&format!(r"{}\*.0\bin\acme.cfg", root.display()));
        assert_eq!(found, [root.join(r"8.0\bin\acme.cfg"), root.join(r"9.0\bin\acme.cfg")]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_script_quotes_its_strings() {
        let s = ps_script(&[(PathBuf::from("C:\\it's\u{2019}\\Jos\u{e9}.cfg"), "a".into(), "b".into())], &["AB".into()], Some("Acme"));
        assert!(s.is_ascii());
        assert!(s.contains("ReadAllBytes(([string]::new([char[]]@(67,58,92,105,116,39,115,8217,92,74,111,115,233,46,99,102,103))))"));
        assert!(s.contains("Restart-Service -Name ([string]::new([char[]]@(65,99,109,101))) -Force"));
    }

    #[test]
    fn sha256_and_base64_match_known_values() {
        assert_eq!(hex(&sha256(b"abc")), "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD");
        assert_eq!(hex(&sha256(b"")), "E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855");
        // Two blocks: the padding spills into a second one.
        assert_eq!(hex(&sha256(&[b'a'; 64])), "FFE054FE7AE0CB6DC65C3AF9B61D5209F439851DB43D0BA5997337DF154668EB");
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
    }

    #[test]
    fn the_script_goes_on_the_command_line_and_a_script_too_long_for_it_fails() {
        let a = powershell_args("exit 0").unwrap();
        assert!(a.starts_with("-NoProfile -NonInteractive -EncodedCommand "), "{a}");
        assert!(!a.contains("-File"));
        let long = "x".repeat(COMMAND_LINE_MAX);
        let e = format!("{:#}", powershell_args(&long).unwrap_err());
        assert!(e.contains("over the 32767"), "{e}");
    }

    #[test]
    fn a_link_anywhere_in_the_path_is_found() {
        let root = std::env::temp_dir().join(format!("update-test-link-{}", std::process::id()));
        let real = root.join("real");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("a.cfg"), "x").unwrap();
        let link = root.join("link");
        let made = std::process::Command::new(sys::system_exe("cmd.exe")).args(["/c", "mklink", "/J"]).arg(&link).arg(&real).output().unwrap().status.success();
        let (plain, linked) = (has_reparse_point(&real.join("a.cfg")), has_reparse_point(&link.join("a.cfg")));
        let _ = std::fs::remove_dir(&link);
        std::fs::remove_dir_all(&root).unwrap();
        assert!(made, "mklink /J failed");
        assert!(!plain);
        assert!(linked);
    }

    /// Runs `script` in Windows PowerShell as `apply` does, minus the UAC prompt.
    fn run_encoded(script: &str) -> Option<i32> {
        let args = powershell_args(script).unwrap();
        let mut c = std::process::Command::new(sys::windows_powershell());
        for a in args.split(' ') {
            c.arg(a);
        }
        c.stderr(std::process::Stdio::null()).status().unwrap().code()
    }

    fn test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("update-keep-line-test-{tag}-{}\\Jos\u{e9}'\u{2019}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn windows_powershell_runs_the_script_on_a_path_with_accents_and_quotes() {
        let dir = test_dir("ok");
        let cfg = dir.join("a.cfg");
        // A BOM, CRLF, and the same text in a comment first: only the line itself changes.
        let before = "\u{feff}# was: dbPath: X\r\nport: 1\r\ndbPath: X\r\n";
        std::fs::write(&cfg, before).unwrap();
        let script = ps_script(&[(cfg.clone(), "dbPath: X".into(), "dbPath: 'Y\u{2019}' $(exit 3)".into())], &[hex(&sha256(before.as_bytes()))], None);
        let st = run_encoded(&script);
        let got = std::fs::read_to_string(&cfg).unwrap();
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
        assert_eq!(st, Some(0));
        assert_eq!(got, "\u{feff}# was: dbPath: X\r\nport: 1\r\ndbPath: 'Y\u{2019}' $(exit 3)\r\n");
    }

    #[test]
    fn the_script_leaves_a_file_alone_whose_bytes_changed_since_the_plan() {
        let dir = test_dir("hash");
        let cfg = dir.join("a.cfg");
        std::fs::write(&cfg, "dbPath: X\r\n").unwrap();
        let planned = hex(&sha256(b"dbPath: X\r\n# another line\r\n"));
        let st = run_encoded(&ps_script(&[(cfg.clone(), "dbPath: X".into(), "dbPath: Y".into())], &[planned], None));
        let got = std::fs::read_to_string(&cfg).unwrap();
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
        assert_eq!(st, Some(1));
        assert_eq!(got, "dbPath: X\r\n");
    }
}
