//! `update --install <tool>:<package>`: installs one package with a tool whose packages are all
//! one row of the list (`scoop:ripgrep`, `cargo:bat`), and adds that row when the list lacks it.
//! The tool's own command does the install, at the latest version or the one the word asks for.

use crate::providers::{self, npm};
use crate::{discover, term, tool};
use anyhow::{Result, bail};
use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;

/// A tool that installs packages, and the kind of the row that updates them all.
pub struct Tool {
    /// What a word begins with, colon included.
    pub prefix: &'static str,
    pub kind: &'static str,
    exe: &'static str,
    args: &'static [&'static str],
    /// Whether a word is a package name of the tool. Anything else could be a flag, a file, a
    /// folder or a URL that the tool would install from.
    named: fn(&str) -> bool,
    /// What ends the tool's command: the package, at the version when one is asked for.
    spec: fn(&str, Option<&str>) -> Vec<String>,
    /// What a run that exited with one of `ok` did with the package, from what it printed.
    done: fn(&str, &[String]) -> Did,
    /// The exit codes of a run that worked. Chocolatey passes on 1641 and 3010, with which an
    /// installer asks for a restart.
    ok: &'static [i32],
}

#[derive(Debug, PartialEq)]
enum Did {
    Installed,
    /// The tool said the package was there already.
    WasThere,
    /// The package is there now: installed, or there already, which the exit code doesn't tell.
    There,
    Nothing,
}

/// The exit code says it.
fn by_code(_: &str, _: &[String]) -> Did {
    Did::There
}

/// scoop exits with 0 whatever happened (measured with 0.5.3: "Couldn't find manifest for
/// 'x'." exits with 0), so its own words decide. Only a line that names the app counts: scoop
/// installs the helpers an app needs first, and says the same of each.
fn scoop_done(pkg: &str, output: &[String]) -> Did {
    let app = format!("'{}' (", pkg.rsplit('/').next().unwrap_or(pkg).to_ascii_lowercase());
    let said = |phrase: &str| output.iter().any(|l| l.to_ascii_lowercase().contains(&app) && l.contains(phrase));
    if said("was installed successfully") {
        Did::Installed
    } else if said("is already installed") {
        Did::WasThere
    } else {
        Did::Nothing
    }
}

fn matches(re: &LazyLock<Regex>, name: &str) -> bool {
    name.len() <= 214 && re.is_match(name)
}

/// A crate or a Python project: a name with no dot, so it can't be read as a file (`x.whl`,
/// `x.zip`). PyPI takes `-` for the dot of a name that has one (`zope-interface`).
fn plain(name: &str) -> bool {
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9_-]*$").unwrap());
    matches(&NAME, name)
}

/// A Chocolatey package id, which may hold dots (`git.install`). Chocolatey reads a word that
/// ends in .config as a list of packages, and one in .nupkg or .nuspec as a file.
fn choco_id(name: &str) -> bool {
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9]([A-Za-z0-9._-]*[A-Za-z0-9])?$").unwrap());
    let lower = name.to_ascii_lowercase();
    matches(&NAME, name) && ![".config", ".nupkg", ".nuspec"].iter().any(|end| lower.ends_with(end))
}

/// A scoop app, with or without its bucket (`extras/vlc`). For a name that no bucket has, scoop
/// looks for a manifest file of that name in the folder it runs in, which is the system folder.
fn scoop_app(name: &str) -> bool {
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([A-Za-z0-9][A-Za-z0-9._-]*/)?[A-Za-z0-9][A-Za-z0-9._-]*$").unwrap());
    matches(&NAME, name) && !name.to_ascii_lowercase().ends_with(".json")
}

/// A Go package path, which begins with a host (`golang.org/x/tools/cmd/stringer`). Two dots
/// in a row are refused: `...` is a pattern that installs every package it matches.
fn go_package(name: &str) -> bool {
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9-]*(\.[A-Za-z0-9-]+)+(/[A-Za-z0-9_~-][A-Za-z0-9._~-]*)+$").unwrap());
    matches(&NAME, name) && !name.contains("..")
}

/// A GitHub repository, as `owner/repo`. gh takes an extension only from a repository whose
/// name begins with `gh-`.
fn gh_repo(name: &str) -> bool {
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9-]*/gh-[A-Za-z0-9._-]+$").unwrap());
    matches(&NAME, name)
}

/// `name@version`, as scoop and pnpm take it.
fn joined_at(pkg: &str, version: Option<&str>) -> Vec<String> {
    vec![version.map_or(pkg.to_string(), |v| format!("{pkg}@{v}"))]
}

/// go takes no package without a version.
fn go_at(pkg: &str, version: Option<&str>) -> Vec<String> {
    vec![format!("{pkg}@{}", version.unwrap_or("latest"))]
}

/// `name==version`, a Python requirement.
fn pinned(pkg: &str, version: Option<&str>) -> Vec<String> {
    vec![version.map_or(pkg.to_string(), |v| format!("{pkg}=={v}"))]
}

/// `name --version <version>`, as cargo and Chocolatey take it.
fn version_flag(pkg: &str, version: Option<&str>) -> Vec<String> {
    let mut args = vec![pkg.to_string()];
    args.extend(version.iter().flat_map(|v| ["--version".to_string(), v.to_string()]));
    args
}

/// gh keeps an extension at a tag or commit with `--pin`.
fn gh_pin(pkg: &str, version: Option<&str>) -> Vec<String> {
    let mut args = vec![pkg.to_string()];
    args.extend(version.iter().flat_map(|v| ["--pin".to_string(), v.to_string()]));
    args
}

/// What an update of the tool's row does with a package that was installed at a version.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Later {
    /// The row asks for the newest version itself (cargo binstall, `go install x@latest`,
    /// `pnpm add -g x@latest`), or the tool's upgrade moves past the version (pipx).
    Moves,
    /// The tool's upgrade leaves the package at the version it was asked for (uv), or pinned
    /// at (gh).
    Holds,
    /// The tool's upgrade moves it or not by a rule of its own: scoop holds a version it built
    /// a manifest for and not one that was the bucket's newest; Chocolatey is not measured.
    Decides,
}

/// What an update of the row of `kind` does with a package installed at a version.
fn later(kind: &str) -> Later {
    match kind {
        "cargo-tools" | "pipx" | "pnpm" | "go-tools" => Later::Moves,
        "uv-tools" | "gh-extensions" => Later::Holds,
        _ => Later::Decides,
    }
}

/// Whether `version` is one a tool takes as a version or a tag: it begins with a letter or a
/// digit, so it is no flag, and holds nothing a tool reads as a path or a second requirement.
fn is_version(version: &str) -> bool {
    static VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._+-]*$").unwrap());
    version.len() <= 64 && VERSION.is_match(version) && !version.contains("..")
}

pub const TOOLS: [Tool; 8] = [
    Tool { prefix: "scoop:", kind: "scoop", exe: "scoop.cmd", args: &["install"], named: scoop_app, spec: joined_at, done: scoop_done, ok: &[0] },
    Tool { prefix: "cargo:", kind: "cargo-tools", exe: "cargo", args: &["install", "--locked"], named: plain, spec: version_flag, done: by_code, ok: &[0] },
    Tool { prefix: "pipx:", kind: "pipx", exe: "pipx", args: &["install"], named: plain, spec: pinned, done: by_code, ok: &[0] },
    Tool { prefix: "uv:", kind: "uv-tools", exe: "uv", args: &["tool", "install"], named: plain, spec: pinned, done: by_code, ok: &[0] },
    Tool { prefix: "pnpm:", kind: "pnpm", exe: "pnpm", args: &["add", "-g"], named: npm::is_package_name, spec: joined_at, done: by_code, ok: &[0] },
    Tool { prefix: "choco:", kind: "choco", exe: "choco", args: &["install", "-y"], named: choco_id, spec: version_flag, done: by_code, ok: &[0, 1641, 3010] },
    Tool { prefix: "go:", kind: "go-tools", exe: "go", args: &["install"], named: go_package, spec: go_at, done: by_code, ok: &[0] },
    Tool { prefix: "gh:", kind: "gh-extensions", exe: "gh", args: &["extension", "install"], named: gh_repo, spec: gh_pin, done: by_code, ok: &[0] },
];

/// The tool a word names by its prefix, and the rest of the word.
pub fn of(word: &str) -> Option<(&'static Tool, &str)> {
    TOOLS.iter().find_map(|t| word.strip_prefix(t.prefix).map(|rest| (t, rest)))
}

/// Runs a program with arguments: its exit code and what it printed.
pub type Run<'a> = &'a dyn Fn(&str, &[String]) -> Result<(i32, Vec<String>)>;

/// The real `Run`.
pub fn run_tool(exe: &str, args: &[String]) -> Result<(i32, Vec<String>)> {
    tool::run_code(exe, &args.iter().map(String::as_str).collect::<Vec<_>>())
}

/// Installs `pkg` with `tool`, at `version` when one is asked for, then adds the tool's row to
/// the list at `config` when no row there has its kind. Returns the exit code. A word that
/// is no package name of the tool, a version that is none, and a list that doesn't load are
/// errors, and run nothing.
pub fn install(config: &Path, tool: &Tool, pkg: &str, version: Option<&str>, elevated: bool, run: Run, say: &mut dyn FnMut(String)) -> Result<i32> {
    let name = tool.prefix.trim_end_matches(':');
    if !(tool.named)(pkg) {
        bail!("{} is no {name} package name", term::sanitize(pkg));
    }
    if let Some(v) = version.filter(|v| !is_version(v)) {
        bail!("{} is no version {name} can be asked for", term::sanitize(v));
    }
    let entries = providers::entries(config)?;
    let mut args: Vec<String> = tool.args.iter().map(|a| a.to_string()).collect();
    args.extend((tool.spec)(pkg, version));
    let command = format!("{name} {}", args.join(" "));
    say(format!("Running {command}..."));
    let (code, output) = run(tool.exe, &args)?;
    if !tool.ok.contains(&code) {
        let admin = if tool.kind == "choco" && !elevated {
            " (a Chocolatey installed for the whole machine needs admin rights, so run update as administrator)"
        } else {
            ""
        };
        let said = tool::ToolError { exe: name.to_string(), code, output: output.clone() }.to_string();
        bail!("{}{admin}", term::sanitize(&said));
    }
    let done = (tool.done)(pkg, &output);
    // With a version, the lines say what the row does with it later, which differs by tool,
    // and claim the version only for a tool that said it installed the package: pipx and gh
    // leave one they already have as it is, and exit with 0.
    let told = version.map(|v| {
        let tells = match later(tool.kind) {
            Later::Moves => "updates it to the newest version, whatever version was asked for here".to_string(),
            Later::Holds => format!("is the one for {name}, which keeps a package at the version it was asked for"),
            Later::Decides => format!("is the one for {name}, which decides whether an update moves a package on from a version it was asked for"),
        };
        let had = if done == Did::Installed { String::new() } else { format!("If {name} had {pkg} already, it may not be at {v} now.") };
        (tells, had)
    });
    let did = match done {
        Did::Installed => format!("Installed {pkg} with {name}"),
        Did::WasThere => format!("{name} had {pkg} installed already"),
        Did::There if code != 0 => format!("{pkg} is installed with {name}, which asks for a restart (exit code {code})"),
        Did::There => format!("{pkg} is installed with {name}"),
        Did::Nothing => {
            // The reason is rarely the last line: scoop ends a failed download with a link.
            let said: Vec<&str> = output.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
            let last = if said.is_empty() { "it printed nothing".to_string() } else { said[said.len().saturating_sub(4)..].join(" | ") };
            bail!("{name} didn't install {pkg}: {}", term::sanitize(&last));
        }
    };
    if let Some(row) = entries.iter().find(|e| e.kind == tool.kind) {
        say(match &told {
            None => format!("{did}. Your row {} updates it.", row.name),
            Some((tells, had)) => format!("{did}. Your row {} {tells}. {had}", row.name).trim_end().to_string(),
        });
        return Ok(0);
    }
    let row = discover::tool_row(&discover::taken_names(&entries), tool.kind);
    match discover::append(config, &[&row]) {
        Ok(()) => {
            say(match &told {
                None => format!("{did}. Added the row {} to {}, which updates it.", row.name, config.display()),
                Some((tells, had)) => format!("{did}. Added the row {} to {}. That row {tells}. {had}", row.name, config.display()).trim_end().to_string(),
            });
            Ok(0)
        }
        Err(e) => {
            let the_row = if told.is_some() { format!("the row for {name}") } else { "the row that updates it".to_string() };
            say(format!("{did}, but {the_row} couldn't be added to your list: {}", crate::step::reason(&e)));
            say(format!("The row:\n{}", row.toml.trim_end()));
            if let Some((_, had)) = told.filter(|(_, had)| !had.is_empty()) {
                say(had);
            }
            Ok(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn list(name: &str, text: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("update-install-tool-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("providers.toml");
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn a_word_names_its_tool_by_its_prefix() {
        let found = |w: &str| of(w).map(|(t, rest)| (t.kind, rest.to_string()));
        assert_eq!(found("scoop:ripgrep"), Some(("scoop", "ripgrep".into())));
        assert_eq!(found("cargo:bat"), Some(("cargo-tools", "bat".into())));
        assert_eq!(found("uv:ruff"), Some(("uv-tools", "ruff".into())));
        assert_eq!(found("go:golang.org/x/tools/cmd/stringer"), Some(("go-tools", "golang.org/x/tools/cmd/stringer".into())));
        assert_eq!(found("gh:dlvhdr/gh-dash"), Some(("gh-extensions", "dlvhdr/gh-dash".into())));
        assert_eq!(found("pnpm:"), Some(("pnpm", String::new())));
        // Not a tool's: npm has rows of its own, and a prefix is in small letters.
        for word in ["npm:tool", "Scoop:ripgrep", "ripgrep", "brew:x", "scoop"] {
            assert_eq!(found(word), None, "{word}");
        }
        // Every kind is one that discovery has a row for, with a title of its own.
        for t in &TOOLS {
            let row = discover::tool_row(&[], t.kind);
            assert!(row.name == t.kind && row.title != t.kind && row.toml.ends_with(&format!("kind = \"{}\"\n", t.kind)), "{}: {}", t.kind, row.toml);
        }
    }

    #[test]
    fn only_a_package_name_reaches_the_tool() {
        let ok = [
            ("scoop:", vec!["ripgrep", "extras/vlc", "7zip", "python311", "my.bucket/vlc"]),
            ("cargo:", vec!["bat", "cargo-binstall", "fd_find", "a_"]),
            ("pipx:", vec!["ruff", "pre-commit", "zope-interface"]),
            ("uv:", vec!["ruff"]),
            ("pnpm:", vec!["typescript", "@acme/tool"]),
            ("choco:", vec!["git", "git.install", "7zip"]),
            ("go:", vec!["golang.org/x/tools/cmd/stringer", "github.com/a/b", "example.com/x/v2"]),
            ("gh:", vec!["dlvhdr/gh-dash", "a/gh-b.c"]),
        ];
        // A flag, a path, a URL, a file, a version or several words would each be read by the
        // tool as something else than a name.
        let bad = [
            "",
            "-g",
            "--version",
            ".",
            "..",
            "../x",
            "./x",
            "C:/x",
            "C:\\x",
            "\\\\host\\x",
            "https://example.com/x",
            "git+https://a/b",
            "x y",
            "x;y",
            "x&y",
            "x|y",
            "x@1.0",
            "x==1.0",
            "x\u{1b}[2J",
            "x\ny",
            "x/",
            "/x",
            "a/../b",
        ];
        for (prefix, names) in ok {
            let tool = TOOLS.iter().find(|t| t.prefix == prefix).unwrap();
            for n in names {
                assert!((tool.named)(n), "{prefix}{n}");
            }
            for n in bad {
                assert!(!(tool.named)(n), "{prefix}{n:?}");
            }
        }
        let named = |prefix: &str, n: &str| (TOOLS.iter().find(|t| t.prefix == prefix).unwrap().named)(n);
        // A scoop manifest file, a go path with no host, and a folder that gh would install from.
        assert!(!named("scoop:", "app.json") && !named("scoop:", "a/b/c"));
        assert!(!named("go:", "stringer") && !named("go:", "tools/cmd") && !named("go:", "golang.org"));
        assert!(!named("gh:", "gh-dash") && !named("gh:", "a/gh-b/c") && !named("gh:", "a/dash") && !named("gh:", "a/gh-"));
        assert!(!named("cargo:", &"a".repeat(215)));
        // A word a tool would read as a file, a list of packages, or a pattern for several.
        for word in ["x.whl", "x.zip", "x.tar.gz", "zope.interface"] {
            assert!(!named("uv:", word) && !named("pipx:", word) && !named("cargo:", word), "{word}");
        }
        for word in ["packages.config", "Packages.Config", "x.nupkg", "x.NUSPEC"] {
            assert!(!named("choco:", word), "{word}");
        }
        for word in ["golang.org/x/tools/cmd/g...", "example.com/a..b", "example.com/x/..."] {
            assert!(!named("go:", word), "{word}");
        }
    }

    #[test]
    fn a_package_is_installed_and_the_tools_row_added_once() {
        let config = list("adds", "self_update = false\n");
        let ran = RefCell::new(Vec::new());
        let ok = |exe: &str, args: &[String]| {
            ran.borrow_mut().push(format!("{exe} {}", args.join(" ")));
            Ok((
                0,
                vec![
                    if args.iter().any(|a| a.starts_with("ripgrep")) {
                        "WARN  'ripgrep' (14.1.0) is already installed."
                    } else {
                        "'vlc' (3.0.21) was installed successfully!"
                    }
                    .to_string(),
                ],
            ))
        };
        let go = |word: &str, run: Run| {
            let (tool, pkg) = of(word).unwrap();
            let mut said = Vec::new();
            install(&config, tool, pkg, None, false, run, &mut |l| said.push(l)).map(|code| (code, said.join("\n")))
        };
        let (code, said) = go("scoop:extras/vlc", &ok).unwrap();
        let at = config.display();
        assert_eq!(
            (code, said),
            (0, format!("Running scoop install extras/vlc...\nInstalled extras/vlc with scoop. Added the row scoop to {at}, which updates it."))
        );
        let after = std::fs::read_to_string(&config).unwrap();
        assert!(after.ends_with("[[provider]]\nname = \"scoop\"\ntitle = \"Scoop apps\"\nkind = \"scoop\"\n"), "{after}");
        // The row is there now: a second package adds none.
        let (code, said) = go("scoop:ripgrep", &ok).unwrap();
        assert_eq!((code, said.as_str()), (0, "Running scoop install ripgrep...\nscoop had ripgrep installed already. Your row scoop updates it."));
        assert_eq!(std::fs::read_to_string(&config).unwrap(), after);
        // A tool that only exits with 0 doesn't say whether the package was there already.
        let (code, said) = go("cargo:bat", &ok).unwrap();
        assert_eq!(
            (code, said),
            (0, format!("Running cargo install --locked bat...\nbat is installed with cargo. Added the row cargo-tools to {at}, which updates it."))
        );
        // Each tool's own command, with the name last.
        for word in ["pipx:ruff", "uv:ruff", "pnpm:@acme/tool", "choco:git", "go:golang.org/x/tools/cmd/stringer", "gh:dlvhdr/gh-dash"] {
            assert_eq!(go(word, &ok).unwrap().0, 0, "{word}");
        }
        assert_eq!(
            *ran.borrow(),
            [
                "scoop.cmd install extras/vlc",
                "scoop.cmd install ripgrep",
                "cargo install --locked bat",
                "pipx install ruff",
                "uv tool install ruff",
                "pnpm add -g @acme/tool",
                "choco install -y git",
                "go install golang.org/x/tools/cmd/stringer@latest",
                "gh extension install dlvhdr/gh-dash",
            ]
        );
        let kinds: Vec<_> = providers::entries(&config).unwrap().into_iter().map(|e| e.kind).collect();
        assert_eq!(kinds, ["scoop", "cargo-tools", "pipx", "uv-tools", "pnpm", "choco", "go-tools", "gh-extensions"]);
        // Each tool's own way to ask for a version.
        let said = RefCell::new(Vec::new());
        let at = |word: &str, version: &str| {
            let (tool, pkg) = of(word).unwrap();
            install(&config, tool, pkg, Some(version), false, &ok, &mut |l| said.borrow_mut().push(l)).unwrap();
            ran.borrow_mut().pop().unwrap()
        };
        assert_eq!(at("scoop:extras/vlc", "3.0.20"), "scoop.cmd install extras/vlc@3.0.20");
        assert_eq!(at("cargo:bat", "0.24.0"), "cargo install --locked bat --version 0.24.0");
        assert_eq!(at("pipx:ruff", "0.6.0"), "pipx install ruff==0.6.0");
        assert_eq!(at("uv:ruff", "0.6.0+local"), "uv tool install ruff==0.6.0+local");
        assert_eq!(at("pnpm:@acme/tool", "1.2.3-beta.1"), "pnpm add -g @acme/tool@1.2.3-beta.1");
        assert_eq!(at("choco:git", "2.47.0"), "choco install -y git --version 2.47.0");
        assert_eq!(at("go:golang.org/x/tools/cmd/stringer", "v0.1.0"), "go install golang.org/x/tools/cmd/stringer@v0.1.0");
        assert_eq!(at("gh:dlvhdr/gh-dash", "v4.0.0"), "gh extension install dlvhdr/gh-dash --pin v4.0.0");
        // Only scoop's own word says the version asked for is the one installed. A tool that
        // just exits with 0, or says the package was there, may have left another version.
        assert_eq!(at("scoop:ripgrep", "14.0.0"), "scoop.cmd install ripgrep@14.0.0");
        let said = said.borrow();
        let lines: Vec<&str> = said.iter().filter(|l| !l.starts_with("Running ")).map(String::as_str).collect();
        assert_eq!(
            lines[0],
            "Installed extras/vlc with scoop. Your row scoop is the one for scoop, which decides whether an update moves a package on from a version it was asked for."
        );
        assert_eq!(
            lines[1],
            "bat is installed with cargo. Your row cargo-tools updates it to the newest version, whatever version was asked for here. If cargo had bat already, it may not be at 0.24.0 now."
        );
        assert_eq!(
            lines[8],
            "scoop had ripgrep installed already. Your row scoop is the one for scoop, which decides whether an update moves a package on from a version it was asked for. If scoop had ripgrep already, it may not be at 14.0.0 now."
        );
        // What the row does later is said by tool, in the order of the calls above: the row of
        // cargo, pipx, pnpm and go moves the package on, uv and gh keep it, scoop and choco decide.
        let later = |at: &[usize], words: &str| at.iter().all(|&i| lines[i].contains(words));
        assert!(later(&[1, 2, 4, 6], " updates it to the newest version, whatever version was asked for here. If "), "{lines:?}");
        assert!(later(&[3, 7], ", which keeps a package at the version it was asked for. If "), "{lines:?}");
        assert!(later(&[0, 5, 8], ", which decides whether an update moves a package on from a version it was asked for."), "{lines:?}");
        // The same when the row is added with it.
        let fresh = list("fresh", "self_update = false\n");
        let mut one = Vec::new();
        let (tool, pkg) = of("gh:dlvhdr/gh-dash").unwrap();
        install(&fresh, tool, pkg, Some("v4.0.0"), false, &ok, &mut |l| one.push(l)).unwrap();
        assert_eq!(
            one[1],
            format!(
                "dlvhdr/gh-dash is installed with gh. Added the row gh-extensions to {}. That row is the one for gh, which keeps a package at the version it was asked for. If gh had dlvhdr/gh-dash already, it may not be at v4.0.0 now.",
                fresh.display()
            )
        );
        // A tool that said it installed the package gets no second sentence, and no space
        // where it would be.
        let (tool, pkg) = of("scoop:extras/vlc").unwrap();
        install(&fresh, tool, pkg, Some("3.0.20"), false, &ok, &mut |l| one.push(l)).unwrap();
        assert_eq!(
            one[3],
            format!(
                "Installed extras/vlc with scoop. Added the row scoop to {}. That row is the one for scoop, which decides whether an update moves a package on from a version it was asked for.",
                fresh.display()
            )
        );
        let _ = std::fs::remove_dir_all(fresh.parent().unwrap());
        assert!(
            lines[1..].iter().all(|l| l.contains(" already, it may not be at ") && l.ends_with(" now.")) && !lines[0].contains(" may not ") && lines.len() == 9,
            "{lines:?}"
        );
        let _ = std::fs::remove_dir_all(config.parent().unwrap());
    }

    #[test]
    fn a_tool_that_fails_or_a_word_it_cant_take_leaves_the_list_as_it_was() {
        let text = "self_update = false\n";
        let config = list("fails", text);
        let ran = RefCell::new(0);
        let fails = |_: &str, _: &[String]| {
            *ran.borrow_mut() += 1;
            Ok((1, vec!["Couldn't find manifest for 'nothing'.\u{1b}[2J".to_string()]))
        };
        let go = |config: &Path, word: &str, version: Option<&str>, elevated: bool, run: Run| {
            let (tool, pkg) = of(word).unwrap();
            let mut said = Vec::new();
            install(config, tool, pkg, version, elevated, run, &mut |l| said.push(l)).map(|code| (code, said.join("\n"))).map_err(|e| e.to_string())
        };
        assert_eq!(go(&config, "scoop:nothing", None, false, &fails), Err("scoop exited with code 1: Couldn't find manifest for 'nothing'.".into()));
        // scoop exits with 0 when it installed nothing: what it printed says so.
        let quiet = |_: &str, _: &[String]| Ok((0, vec!["Couldn't find manifest for 'nothing'.".to_string(), String::new()]));
        assert_eq!(go(&config, "scoop:nothing", None, false, &quiet), Err("scoop didn't install nothing: Couldn't find manifest for 'nothing'.".into()));
        assert_eq!(go(&config, "scoop:nothing", None, false, &|_, _| Ok((0, vec![]))), Err("scoop didn't install nothing: it printed nothing".into()));
        // A helper that scoop installed first is not the app, whose own install then stopped.
        let helper = |_: &str, _: &[String]| {
            Ok((
                0,
                [
                    "'7zip' (24.09) was installed successfully!",
                    "WARN  'dark' (3.14) is already installed.",
                    "ERROR Hash check failed!",
                    "App:         extras/vlc",
                    "Expected:    abc",
                    "Actual:      def",
                    "",
                    "Please try again or create a new issue by using the following link and paste your console output:",
                    "https://github.com/ScoopInstaller/Extras/issues/new?title=vlc",
                ]
                .map(String::from)
                .to_vec(),
            ))
        };
        assert_eq!(go(&config, "scoop:extras/vlc", None, false, &helper), Err("scoop didn't install extras/vlc: Expected:    abc | Actual:      def | Please try again or create a new issue by using the following link and paste your console output: | https://github.com/ScoopInstaller/Extras/issues/new?title=vlc".into()));
        // Chocolatey passes on an installer's wish for a restart: the package is installed. No
        // other tool has such a code.
        let restart = |_: &str, _: &[String]| Ok((3010, vec![]));
        let listed = list("restart", "self_update = false\n\n[[provider]]\nname = \"choco\"\nkind = \"choco\"\n");
        assert_eq!(
            go(&listed, "choco:git", None, false, &restart),
            Ok((
                0,
                "Running choco install -y git...\ngit is installed with choco, which asks for a restart (exit code 3010). Your row choco updates it.".into()
            ))
        );
        assert_eq!(go(&listed, "choco:git", None, true, &|_, _| Ok((1641, vec![]))).map(|r| r.0), Ok(0));
        assert_eq!(go(&listed, "uv:ruff", None, false, &restart), Err("uv exited with code 3010: ".into()));
        let _ = std::fs::remove_dir_all(listed.parent().unwrap());
        // Chocolatey says how to get admin rights, to a run that has none.
        let said = go(&config, "choco:git", None, false, &fails).unwrap_err();
        assert!(said.starts_with("choco exited with code 1: ") && said.ends_with("so run update as administrator)"), "{said}");
        assert!(!go(&config, "choco:git", None, true, &fails).unwrap_err().contains("administrator"));
        assert_eq!(*ran.borrow(), 3);
        // Refused before the tool runs: no package name, a version that is none, and a list that
        // doesn't load.
        assert_eq!(go(&config, "scoop:../x\u{1b}[2J", None, false, &fails), Err("../x is no scoop package name".into()));
        for version in ["", "-g", "--global", "1.0 x", "1.0;x", ">=1.0", "1.0,<2", "../x", "1..2", "a/b", "1.0\u{1b}[2J", &"1".repeat(65)] {
            let said = go(&config, "uv:ruff", Some(version), false, &fails).unwrap_err();
            assert!(said.ends_with(" is no version uv can be asked for") && !said.contains('\u{1b}'), "{version:?}: {said}");
        }
        let broken = list("broken", "[[provider]\n");
        assert!(go(&broken, "scoop:ripgrep", None, false, &fails).is_err());
        assert_eq!(*ran.borrow(), 3);
        // A tool that isn't there is the runner's error.
        let missing = |exe: &str, _: &[String]| Err(anyhow::anyhow!("{exe} isn't installed (not found on PATH)"));
        assert_eq!(go(&config, "pipx:ruff", None, false, &missing), Err("pipx isn't installed (not found on PATH)".into()));
        assert_eq!(std::fs::read_to_string(&config).unwrap(), text);
        // The package is installed and the row can't be added: said, with the row, and exit 1.
        // The list stops loading while the tool runs, so the append is refused.
        let breaks = |_: &str, _: &[String]| {
            std::fs::write(&broken, "[[provider]\n").unwrap();
            Ok((0, vec!["'ripgrep' (14.1.0) was installed successfully!".to_string()]))
        };
        std::fs::write(&broken, text).unwrap();
        let (code, said) = go(&broken, "scoop:ripgrep", None, false, &breaks).unwrap();
        assert!(code == 1 && said.contains("Installed ripgrep with scoop, but the row that updates it couldn't be added to your list: "), "{said}");
        assert!(said.ends_with("The row:\n[[provider]]\nname = \"scoop\"\ntitle = \"Scoop apps\"\nkind = \"scoop\""), "{said}");
        // With a version, that line too says only what is known.
        std::fs::write(&broken, text).unwrap();
        let (code, said) = go(&broken, "pipx:ruff", Some("0.6.0"), false, &breaks).unwrap();
        assert!(code == 1 && said.contains("ruff is installed with pipx, but the row for pipx couldn't be added to your list: "), "{said}");
        assert!(said.ends_with("kind = \"pipx\"\nIf pipx had ruff already, it may not be at 0.6.0 now."), "{said}");
        // And nothing after the row when the tool said it installed the package.
        std::fs::write(&broken, text).unwrap();
        let (code, said) = go(&broken, "scoop:ripgrep", Some("14.1.0"), false, &breaks).unwrap();
        assert!(code == 1 && said.contains("Installed ripgrep with scoop, but the row for scoop couldn't be added to your list: "), "{said}");
        assert!(said.ends_with("title = \"Scoop apps\"\nkind = \"scoop\""), "{said}");
        for path in [&config, &broken] {
            let _ = std::fs::remove_dir_all(path.parent().unwrap());
        }
    }
}
