//! Portable winget packages whose command doesn't run under its own name. winget gives such a
//! program its command name with a link. When it can't make the link, it puts the program's folder
//! on PATH instead, and a file named "codex-x86_64-pc-windows-msvc.exe" is then no "codex".

use crate::{sys, tool};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// What to say after an install of `id` that left a command under another name.
pub fn warning(id: &str) -> Option<String> {
    let folders = sys::unlinked_portables(id);
    if folders.is_empty() {
        return None;
    }
    tool::refresh_path();
    let files: Vec<PathBuf> = folders.iter().flat_map(|f| sys::files_under(Path::new(f))).map(|(f, _)| f).collect();
    text(&misnamed(&files, &tool::which))
}

/// The commands that aren't found, each with the name that is: programs named for a platform.
fn misnamed(files: &[PathBuf], which: &dyn Fn(&str) -> Option<PathBuf>) -> Vec<(String, String)> {
    let one = |f: &PathBuf| {
        let full = f.file_stem()?.to_str().filter(|_| f.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe")))?;
        let plain = without_platform(full)?;
        // A program in a folder that isn't on PATH is a part of the package, not its command.
        let runs = which(&format!("{full}.exe")).is_some_and(|w| sys::normalize(&w) == sys::normalize(f));
        (runs && which(plain).is_none()).then(|| (plain.to_string(), full.to_string()))
    };
    files.iter().filter_map(one).collect()
}

/// "codex" for "codex-x86_64-pc-windows-msvc". None when the name doesn't end in a platform with
/// an architecture: "setup-windows" can be the name that is meant.
fn without_platform(name: &str) -> Option<&str> {
    static PLATFORM: LazyLock<regex::Regex> = LazyLock::new(|| {
        let system = "pc|windows|win|msvc|gnu|gnullvm";
        let arch = "x86_64|x86|x64|amd64|i386|i686|aarch64|arm64|win32|win64";
        regex::Regex::new(&format!(r"(?i)^(.+?)([-_.]v?\d+(\.\d+)+)?([-_.]({system}))*[-_.]({arch})([-_.]({system}))*$")).unwrap()
    });
    Some(PLATFORM.captures(name)?.get(1)?.as_str())
}

fn text(found: &[(String, String)]) -> Option<String> {
    let each: Vec<String> = found.iter().map(|(plain, full)| format!("\"{plain}\" isn't a command yet: run it as \"{full}\"")).collect();
    (!each.is_empty()).then(|| format!("winget couldn't make its link, so {}", each.join(", and ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_platform_at_the_end_of_a_name_goes() {
        for (name, plain) in [
            ("codex-x86_64-pc-windows-msvc", "codex"),
            ("yq_windows_amd64", "yq"),
            ("tool-v1.2.3-win-ARM64", "tool"),
            ("my-tool.x64", "my-tool"),
            ("app-win64", "app"),
        ] {
            assert_eq!(without_platform(name), Some(plain), "{name}");
        }
        for name in ["rg", "handle64", "codex-windows-sandbox-setup", "setup-windows", "aarch64-w64-mingw32-clang", "x64", "tool-1.2.3"] {
            assert_eq!(without_platform(name), None, "{name}");
        }
    }

    #[test]
    fn only_a_command_on_path_with_no_plain_name_is_told() {
        let file = |f: &str| PathBuf::from(format!(r"C:\p\{f}"));
        let files = [file("codex-x64.EXE"), file("codex-setup.exe"), file(r"parts\helper-x64.exe"), file("jq-x64.exe"), file("notes-x64.txt")];
        // The folder itself is on PATH, and jq has a command from elsewhere.
        let which = |name: &str| match name {
            "jq" => Some(PathBuf::from(r"C:\bin\jq.cmd")),
            "helper-x64.exe" => Some(PathBuf::from(r"C:\other\helper-x64.exe")),
            n if n.ends_with(".exe") => Some(file(n)),
            _ => None,
        };
        let found = misnamed(&files, &which);
        assert_eq!(found, [("codex".to_string(), "codex-x64".to_string())]);
        assert_eq!(text(&found).unwrap(), "winget couldn't make its link, so \"codex\" isn't a command yet: run it as \"codex-x64\"");
        assert_eq!(text(&[]), None);
    }

    /// A package's entry in this user's list of programs, removed after the test.
    struct Entry(String);
    impl Drop for Entry {
        fn drop(&mut self) {
            let _ = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).delete_subkey_all(&self.0);
        }
    }

    #[test]
    #[ignore = "adds a pretend program to Windows' list"]
    fn only_a_portable_package_whose_folder_is_on_path_has_no_link() {
        let id = format!("update-test.portable-{}", std::process::id());
        let entry = Entry(format!(r"{}\{id}", sys::UNINSTALL));
        let (k, _) = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).create_subkey(&entry.0).unwrap();
        for (name, value) in [("DisplayName", "Pretend"), ("InstallLocation", r"C:\p"), ("WinGetPackageIdentifier", &id), ("WinGetInstallerType", "portable")] {
            k.set_value(name, &value).unwrap();
        }
        assert!(sys::unlinked_portables(&id).is_empty(), "winget made the link");
        k.set_value("InstallDirectoryAddedToPath", &1u32).unwrap();
        assert_eq!(sys::unlinked_portables(&id.to_uppercase()), [r"C:\p"]);
        assert!(sys::unlinked_portables("update-test.other").is_empty());
        k.set_value("WinGetInstallerType", &"zip").unwrap();
        assert!(sys::unlinked_portables(&id).is_empty());
    }
}
