//! Portable winget packages whose command doesn't run under its own name. winget gives such a
//! program its command with a link. Without one it puts the program's folder on PATH instead, and
//! a file named "codex-x86_64-pc-windows-msvc.exe" is then no "codex".

use crate::{sqlite, sys, tool};
use std::path::{Path, PathBuf};
use winreg::RegKey;

/// A link as winget meant to make it. Its name is the command.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub link: PathBuf,
    pub target: PathBuf,
}

impl Link {
    pub fn command(&self) -> Option<String> {
        stem(&self.link)
    }

    /// The command, and the file beside the program that would be it.
    pub fn beside(&self) -> Option<(String, PathBuf)> {
        let command = self.command()?;
        let file = self.target.with_file_name(format!("{command}.{}", self.target.extension()?.to_str()?));
        Some((command, file))
    }
}

fn stem(p: &Path) -> Option<String> {
    p.file_stem().and_then(|s| s.to_str()).map(str::to_string)
}

/// What to say after an install of `id` that left a command under another name.
pub fn warning(id: &str) -> Option<String> {
    let links: Vec<Link> = keys(true).flat_map(|(k, key)| missing_links(&k, &key, id)).collect();
    if links.is_empty() {
        return None;
    }
    tool::refresh_path();
    let own: Vec<Link> = user_keys().iter().flat_map(|(k, key)| missing_links(k, key, id)).collect();
    text(&misnamed(&links, &tool::which), &|l| own.contains(l) && l.beside().is_some_and(|(_, file)| !file.exists()))
}

/// Every command that isn't found, with its package. Only of programs installed for this user,
/// whose folders this user can write to.
pub fn all_misnamed() -> Vec<(String, Link)> {
    tool::refresh_path();
    let of = |(k, key): &(RegKey, String)| {
        let id: String = k.get_value("WinGetPackageIdentifier").unwrap_or_default();
        let links = missing_links(k, key, &id);
        misnamed(&links, &tool::which).into_iter().map(|l| (id.clone(), l.clone())).collect::<Vec<_>>()
    };
    user_keys().iter().flat_map(of).collect()
}

/// The entries of this user's list of installed programs, each with its name.
pub fn user_keys() -> Vec<(RegKey, String)> {
    keys(false).collect()
}

/// The links winget recorded for the package `id`, made or not. None when none of `keys` is its own.
pub fn recorded(keys: &[(RegKey, String)], id: &str) -> Option<Vec<Link>> {
    let found: Vec<Vec<Link>> = keys.iter().filter_map(|(k, key)| links_of(k, key, id)).collect();
    (!found.is_empty()).then(|| found.concat())
}

/// The entries of this user, and with `machine` of the whole PC.
fn keys(machine: bool) -> impl Iterator<Item = (RegKey, String)> {
    sys::uninstall_entries(true, machine).into_iter().filter_map(|e| Some((sys::entry_key(&e.place)?, e.key)))
}

/// The links from `links_of`, when the entry says that winget put the folder on PATH.
fn missing_links(k: &RegKey, key: &str, id: &str) -> Vec<Link> {
    if !k.get_value::<u32, _>("InstallDirectoryAddedToPath").is_ok_and(|n| n == 1) {
        return Vec::new();
    }
    links_of(k, key, id).unwrap_or_default()
}

/// The links winget recorded for the package `id`, when the entry `k`, named `key`, is its own.
/// Empty when the record can't be read.
fn links_of(k: &RegKey, key: &str, id: &str) -> Option<Vec<Link>> {
    let value = |name: &str| k.get_value::<String, _>(name).unwrap_or_default();
    if value("WinGetInstallerType") != "portable" || !value("WinGetPackageIdentifier").eq_ignore_ascii_case(id) {
        return None;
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
    Some(own.into_iter().chain(rows).filter_map(link).collect())
}

/// The links whose command isn't found, though the program is, under another name.
fn misnamed<'a>(links: &'a [Link], which: &dyn Fn(&str) -> Option<PathBuf>) -> Vec<&'a Link> {
    let mut found: Vec<&Link> = Vec::new();
    for l in links {
        let (Some(command), Some(runs), Some(file)) = (l.command(), stem(&l.target), l.target.file_name().and_then(|f| f.to_str())) else { continue };
        // Such a command is found when its program is. A package can have hundreds, and each search
        // goes through all of PATH.
        if command.eq_ignore_ascii_case(&runs) {
            continue;
        }
        let is_target = |w: PathBuf| sys::normalize(&w) == sys::normalize(&l.target);
        // The same package can be there for this user and for the whole PC.
        let known = found.iter().any(|f| f.link.file_name() == l.link.file_name() && f.target.file_name() == l.target.file_name());
        if !known && which(&command).is_none() && which(file).is_some_and(is_target) {
            found.push(l);
        }
    }
    found
}

/// `can_add` says whether `update --add-command` can add a link's command.
fn text(found: &[&Link], can_add: &dyn Fn(&Link) -> bool) -> Option<String> {
    const NAMED: usize = 3;
    let one = |l: &&Link| {
        let (command, runs) = (l.command()?, stem(&l.target)?);
        let add = if can_add(l) && plain(&command) { format!(", or add it with: update --add-command {command}") } else { String::new() };
        Some(format!("\"{command}\" isn't found as a command: run \"{runs}\" in a new terminal{add}"))
    };
    let mut each: Vec<String> = found.iter().filter_map(one).take(NAMED).collect();
    if found.len() > NAMED {
        each.push(format!("and {} more", found.len() - NAMED));
    }
    (!each.is_empty()).then(|| each.join("; "))
}

/// Whether a shell takes `command` as one plain word. The name comes from the package, and a line
/// to copy must not hold a second command.
fn plain(command: &str) -> bool {
    !command.starts_with('-') && command.chars().all(|c| c.is_ascii_alphanumeric() || "._-+".contains(c))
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
        assert_eq!(found, [&links[0]]);
        assert_eq!(links[0].beside().unwrap(), ("codex".to_string(), PathBuf::from(r"C:\p\codex.exe")));
        let text = |found: &[&Link], can_add| super::text(found, &|_| can_add);
        let said = "\"codex\" isn't found as a command: run \"codex-x64\" in a new terminal";
        assert_eq!(text(&found, false).unwrap(), said);
        assert_eq!(text(&found, true).unwrap(), format!("{said}, or add it with: update --add-command codex"));
        for odd in ["a;b", "a b", "-a", "a&b", "a`b", "$a"] {
            assert!(!text(&[&link(odd, "x.exe")], true).unwrap().contains("--add-command"), "{odd}");
        }
        assert_eq!(text(&[], true), None);
        assert!(!text(&[found[0]; 3], false).unwrap().contains("more"));
        assert!(text(&[found[0]; 5], false).unwrap().ends_with("; and 2 more"));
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
        assert_eq!(links_of(&k, "key", "Acme.Tool").unwrap(), [link("one", "one-x64.exe")], "the links are known all the same");
        assert_eq!(links_of(&k, "key", "Acme.Other"), None);
    }
}
