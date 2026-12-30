//! Portable winget packages whose command doesn't run under its own name. winget gives such a
//! program its command with a link. Without one it puts the program's folder on PATH instead, and
//! a file named "codex-x86_64-pc-windows-msvc.exe" is then no "codex".

use crate::{sqlite, sys, tool};
use std::path::{Path, PathBuf};
use winreg::RegKey;

/// A link as winget meant to make it. Its name is the command.
#[derive(Debug, PartialEq)]
struct Link {
    link: PathBuf,
    target: PathBuf,
}

/// What to say after an install of `id` that left a command under another name.
pub fn warning(id: &str) -> Option<String> {
    let entries = sys::uninstall_entries(true, true);
    let links: Vec<Link> = entries.iter().filter_map(|e| Some(missing_links(&sys::entry_key(&e.place)?, &e.key, id))).flatten().collect();
    if links.is_empty() {
        return None;
    }
    tool::refresh_path();
    text(&misnamed(&links, &tool::which))
}

/// The links winget recorded for the package `id`, when the entry `k`, named `key`, is its own and
/// says that winget put the folder on PATH. Empty when the record can't be read.
fn missing_links(k: &RegKey, key: &str, id: &str) -> Vec<Link> {
    let value = |name: &str| k.get_value::<String, _>(name).unwrap_or_default();
    let on_path = k.get_value::<u32, _>("InstallDirectoryAddedToPath").is_ok_and(|n| n == 1);
    if !on_path || value("WinGetInstallerType") != "portable" || !value("WinGetPackageIdentifier").eq_ignore_ascii_case(id) {
        return Vec::new();
    }
    // A package that is one .exe has its link in the entry, and one from an archive has a file.
    let own = vec![vec![value("SymlinkFullPath"), value("TargetFullPath")]];
    let folder = value("InstallLocation");
    let file = (!folder.is_empty()).then(|| Path::new(&folder).join(format!("{key}.db")));
    let rows = file.and_then(|f| sqlite::rows(&f, "portable", "SELECT filepath, symlinktarget FROM portable WHERE filetype = 3").ok()).unwrap_or_default();
    let link = |r: Vec<String>| match &r[..] {
        [link, target] if !link.is_empty() && !target.is_empty() => Some(Link { link: link.into(), target: target.into() }),
        _ => None,
    };
    own.into_iter().chain(rows).filter_map(link).collect()
}

/// The commands that aren't found, each with the name its program does run by.
fn misnamed(links: &[Link], which: &dyn Fn(&str) -> Option<PathBuf>) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for l in links {
        let name = |p: &Path| p.file_stem().and_then(|s| s.to_str()).map(str::to_string);
        let (Some(command), Some(runs), Some(file)) = (name(&l.link), name(&l.target), l.target.file_name().and_then(|f| f.to_str())) else { continue };
        // Such a command is found when its program is. A package can have hundreds, and each search
        // goes through all of PATH.
        if command.eq_ignore_ascii_case(&runs) {
            continue;
        }
        let is_target = |w: PathBuf| sys::normalize(&w) == sys::normalize(&l.target);
        let pair = (command, runs);
        // The same package can be there for this user and for the whole PC.
        if which(&pair.0).is_none() && which(file).is_some_and(is_target) && !found.contains(&pair) {
            found.push(pair);
        }
    }
    found
}

fn text(found: &[(String, String)]) -> Option<String> {
    const NAMED: usize = 3;
    let mut each: Vec<String> =
        found.iter().take(NAMED).map(|(command, runs)| format!("\"{command}\" isn't found as a command: run \"{runs}\" in a new terminal")).collect();
    if found.len() > NAMED {
        each.push(format!("and {} more", found.len() - NAMED));
    }
    (!each.is_empty()).then(|| each.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(command: &str, target: &str) -> Link {
        Link { link: format!(r"C:\Links\{command}.exe").into(), target: format!(r"C:\p\{target}").into() }
    }

    #[test]
    fn only_a_command_that_isnt_found_is_told() {
        let links = [
            link("codex", "codex-x64.exe"),
            link("setup", "Setup.exe"),
            link("jq", "jq-x64.exe"),
            link("part", r"in\part-x64.exe"),
            link("gone", r"gone.txt"),
            link("codex", "codex-x64.exe"),
        ];
        // C:\p is on PATH, jq has a command from elsewhere, another part-x64 is found first, and gone
        // is no longer there. codex is recorded twice.
        let which = |name: &str| match name {
            "jq" => Some(PathBuf::from(r"C:\bin\jq.cmd")),
            "part-x64.exe" => Some(PathBuf::from(r"C:\other\part-x64.exe")),
            "setup" | "Setup.exe" => panic!("no search is needed"),
            n if n.ends_with(".exe") => Some(Path::new(r"C:\p").join(n)),
            _ => None,
        };
        let found = misnamed(&links, &which);
        assert_eq!(found, [("codex".to_string(), "codex-x64".to_string())]);
        assert_eq!(text(&found).unwrap(), "\"codex\" isn't found as a command: run \"codex-x64\" in a new terminal");
        assert_eq!(text(&[]), None);
        assert!(!text(&vec![found[0].clone(); 3]).unwrap().contains("more"));
        assert!(text(&vec![found[0].clone(); 5]).unwrap().ends_with("; and 2 more"));
    }

    /// A registry key of the test's own, removed after it.
    struct Key(String);
    impl Drop for Key {
        fn drop(&mut self) {
            let _ = RegKey::predef(winreg::enums::HKEY_CURRENT_USER).delete_subkey_all(&self.0);
        }
    }

    #[test]
    fn the_links_come_from_wingets_records_when_the_folder_is_on_path() {
        let t = sys::TempDir::new("portable").unwrap();
        let own = Key(format!(r"Software\update-test-portable-{}", std::process::id()));
        let (k, _) = RegKey::predef(winreg::enums::HKEY_CURRENT_USER).create_subkey(&own.0).unwrap();
        let set = |name: &str, value: &str| k.set_value(name, &value).unwrap();
        let links = |id: &str| missing_links(&k, "key", id);
        set("InstallLocation", &t.path().to_string_lossy());
        set("WinGetPackageIdentifier", "Acme.Tool");
        set("WinGetInstallerType", "portable");
        k.set_value("InstallDirectoryAddedToPath", &1u32).unwrap();
        assert_eq!(links("acme.tool"), [], "no records");

        // As winget makes it: 1 is a file, 2 a folder, 3 a link.
        let db = t.join("key.db");
        sqlite::write(
            &db,
            "CREATE TABLE [portable]([filepath] TEXT NOT NULL UNIQUE COLLATE NOCASE, [filetype] INT64 NOT NULL, [sha256] BLOB, [symlinktarget] TEXT)",
        );
        sqlite::write(&db, r"INSERT INTO portable VALUES ('C:\p\tool-x64.exe', 1, x'00', 'no link'), ('C:\Links\tool.exe', 3, NULL, 'C:\p\tool-x64.exe')");
        assert_eq!(links("acme.tool"), [link("tool", "tool-x64.exe")]);
        assert_eq!(links("Acme.Other"), []);

        set("SymlinkFullPath", r"C:\Links\one.exe");
        set("TargetFullPath", r"C:\p\one-x64.exe");
        assert_eq!(links("Acme.Tool"), [link("one", "one-x64.exe"), link("tool", "tool-x64.exe")]);

        // Without a folder, the file would be looked for where update runs. A key that is a full path
        // shows whether it is looked for at all.
        let full = t.join("key").to_string_lossy().into_owned();
        assert_eq!(missing_links(&k, &full, "Acme.Tool").len(), 2);
        set("InstallLocation", "");
        assert_eq!(missing_links(&k, &full, "Acme.Tool"), [link("one", "one-x64.exe")]);

        set("WinGetInstallerType", "zip");
        assert_eq!(links("Acme.Tool"), []);
        set("WinGetInstallerType", "portable");
        k.set_value("InstallDirectoryAddedToPath", &0u32).unwrap();
        assert_eq!(links("Acme.Tool"), [], "the folder isn't on PATH");
    }
}
