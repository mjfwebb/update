//! A program updated by running its own installer: the newest one from a GitHub release, or the
//! newest linked from a download page. The installed version comes from Windows' list of
//! programs.

use super::{Entry, Meta, Provider};
use crate::check::{self, Check, Found};
use crate::{step, sys, tool};
use anyhow::{Context, Result, anyhow, bail};

pub struct Installer {
    meta: Meta,
    from: From,
    /// A regex for the program's name in Windows' list of programs.
    registry_name: regex::Regex,
    signer: String,
    args: String,
    /// Processes stopped before the installer runs (a name ending in * matches as a prefix).
    stop_processes: Vec<String>,
    /// Make the node version that was active before active again afterwards (an installer that
    /// moves node, as NVM for Windows' does).
    keep_node_version: bool,
    notes_url: Option<String>,
    /// A new major version is selected like any other update.
    any_major: bool,
}

enum From {
    /// The latest release of a GitHub repo, and a regex for the installer asset's name.
    GitHub { repo: String, asset: regex::Regex },
    /// A page, and a regex for the installer links on it, with a `version` group.
    Page { page: String, link: regex::Regex },
}

impl Installer {
    pub fn new(e: &Entry) -> Result<Self> {
        let from = match (&e.repo, &e.page) {
            (Some(repo), None) => From::GitHub { repo: repo.clone(), asset: regex::Regex::new(&e.need("asset", &e.asset)?)? },
            (None, Some(page)) => {
                if !page.starts_with("https://") {
                    bail!("{}: page must be an https URL", e.name);
                }
                let link = regex::Regex::new(&e.need("link_regex", &e.link_regex)?)?;
                if !link.capture_names().any(|n| n == Some("version")) {
                    bail!("{}: link_regex needs a (?<version>...) group", e.name);
                }
                From::Page { page: page.clone(), link }
            }
            _ => bail!("{}: kind installer needs repo or page, not both", e.name),
        };
        let source = match &from {
            From::GitHub { repo, .. } => format!("github.com/{repo}, latest release"),
            From::Page { page, .. } => format!("{page}, newest installer link"),
        };
        let notes_url = e.notes_url.clone().or_else(|| match &from {
            From::GitHub { repo, .. } => Some(format!("https://github.com/{repo}/releases/latest")),
            From::Page { .. } => None,
        });
        sys::check_process_names(&e.stop_processes).with_context(|| e.name.clone())?;
        let signer = e.need("signer", &e.signer)?;
        sys::signer_pattern(&signer).with_context(|| e.name.clone())?;
        Ok(Installer {
            meta: e.meta(Some(source), "download, check the signature, run the installer (UAC)"),
            registry_name: regex::Regex::new(&e.need("registry_name", &e.registry_name)?)?,
            signer,
            args: e.extra.join(" "),
            stop_processes: e.stop_processes.clone(),
            keep_node_version: e.keep_node_version,
            notes_url,
            any_major: e.any_major,
            from,
        })
    }

    /// The newest installer: (version, url).
    fn latest(&self) -> Result<(String, String)> {
        match &self.from {
            From::GitHub { repo, asset } => release_asset(&tool::get_json(&format!("https://api.github.com/repos/{repo}/releases/latest"))?, repo, asset),
            From::Page { page, link } => {
                newest_link(&tool::get_text(page)?, link, page).ok_or_else(|| anyhow!("no installer link on {page}; the page layout may have changed"))
            }
        }
    }
}

/// A GitHub release's version and the url of its asset that `asset` matches.
pub(super) fn release_asset(rel: &serde_json::Value, repo: &str, asset: &regex::Regex) -> Result<(String, String)> {
    let tag = rel["tag_name"].as_str().ok_or_else(|| anyhow!("GitHub returned no release of {repo}"))?;
    let url = rel["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|a| a["name"].as_str().is_some_and(|n| asset.is_match(n)))
        .and_then(|a| a["browser_download_url"].as_str())
        .ok_or_else(|| anyhow!("release {tag} has no asset matching {}", asset.as_str()))?;
    Ok((tag.trim_start_matches('v').to_string(), url.to_string()))
}

/// The link on the page with the highest `version`: (version, url). A link is read as a browser
/// would: its HTML entities decoded and a relative one joined to the page's address. One that
/// doesn't end up https is left out.
pub fn newest_link(html: &str, link: &regex::Regex, page: &str) -> Option<(String, String)> {
    let mut best: Option<(String, String)> = None;
    for c in link.captures_iter(html) {
        let v = c["version"].to_string();
        if best.as_ref().is_none_or(|(b, _)| check::newer(&v, b))
            && let Some(url) = join_link(page, &decode_entities(&c[0]))
        {
            best = Some((v, url));
        }
    }
    best
}

/// The five basic HTML entities. `&amp;` goes last, so "&amp;lt;" stays "&lt;".
pub(super) fn decode_entities(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&")
}

/// `href` as an https URL, joined to `page` when it is relative; None when it is another scheme.
pub(super) fn join_link(page: &str, href: &str) -> Option<String> {
    let href = href.trim();
    let rest = page.strip_prefix("https://")?;
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let origin = &page[..8 + host_end];
    let url = if href.starts_with("https://") {
        href.to_string()
    } else if let Some(r) = href.strip_prefix("//") {
        format!("https://{r}")
    } else if href.starts_with('/') {
        format!("{origin}{href}")
    } else if href.contains("://") || href.split(['/', '?', '#']).next().is_some_and(|s| s.contains(':')) {
        return None;
    } else {
        // Relative to the page's folder.
        let path = &page[8 + host_end..];
        let path = path.split(['?', '#']).next().unwrap_or("");
        let dir = &path[..path.rfind('/').map_or(0, |i| i + 1)];
        format!("{origin}{}{href}", if dir.is_empty() { "/" } else { dir })
    };
    url.starts_with("https://").then_some(url)
}

/// The file name for the installer at `url`: the name at its end, kept to letters, digits and
/// . _ - so it can't name a path, without trailing dots and spaces (Windows drops them, so
/// "CON.exe." would be a device), and prefixed `update-` so it is never a name Windows reserves.
/// Only .exe and .msi: any other signed file type would run through its file association.
fn installer_name(url: &str) -> Result<String> {
    let name = url.split(['?', '#']).next().unwrap_or("").rsplit('/').next().unwrap_or("");
    let name = name.trim_end_matches(['.', ' ']);
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect();
    let safe = safe.trim_start_matches('.');
    let ext = safe.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    if !matches!(ext.as_deref(), Some("exe" | "msi")) {
        bail!("the download {safe:?} isn't an .exe or .msi installer");
    }
    Ok(format!("update-{safe}"))
}

/// `file` open for reading, with no one else allowed to write, rename or delete it.
fn hold_open(file: &std::path::Path) -> Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ)
        .open(file)
        .with_context(|| format!("couldn't open {}", file.display()))
}

/// Runs the installer `file` elevated: an .msi through msiexec, anything else as itself.
fn run_installer(file: &std::path::Path, args: &str) -> Result<i32> {
    if file.extension().is_some_and(|e| e.eq_ignore_ascii_case("msi")) {
        let quoted = sys::quote_arg(&file.to_string_lossy());
        return sys::run_elevated(&sys::system_exe("msiexec.exe"), &format!("/i {quoted} {args}"));
    }
    sys::run_elevated(file, args)
}

/// Under a limit, since it runs inside a step, where nothing shows while it waits.
fn node_version() -> Option<String> {
    tool::with_limit(tool::VERSION_LIMIT, || tool::run_stdout("node", &["--version"], &[0])).ok()?.first().map(|v| v.trim().trim_start_matches('v').to_string())
}

impl Provider for Installer {
    fn meta(&self) -> &Meta {
        &self.meta
    }

    fn check(&self) -> Result<Found> {
        let app = sys::installed_programs(&self.registry_name, true, true).into_iter().reduce(|a, b| if check::newer(&b.version, &a.version) { b } else { a });
        let (latest, url) = self.latest()?;
        let mut f = Found {
            // Not installed: offered by name only (`update <name> --force`), never by the a key.
            update: app.as_ref().is_some_and(|a| check::newer(&latest, &a.version)),
            installed: app.as_ref().map(|a| a.version.clone()),
            latest: Some(latest.clone()),
            data: serde_json::json!({ "url": url }),
            ..Default::default()
        };
        f.hold_major(self.any_major);
        Ok(f)
    }

    /// Downloads, checks the signature, stops what must not run, and runs the installer elevated.
    /// Removes the file after a success; a failed run keeps it for a look.
    fn install(&self, c: &Check) -> Result<()> {
        let url = c.data["url"].as_str().ok_or_else(|| anyhow!("the check found no download"))?;
        if !url.starts_with("https://") {
            bail!("the installer link isn't https: {url}");
        }
        let before = if self.keep_node_version { node_version() } else { None };
        // A folder of this run's own: a file from another row or an earlier run is never used.
        let dir = sys::TempDir::new(&self.meta.name)?;
        // Named before the download, so a file type that can't run stops here.
        let file = dir.join(installer_name(url)?);
        step::step("download", || tool::download(url, &file))?;
        // Held open for reading from before the check to after the run, so no one can rewrite or
        // rename the checked file in between.
        let held = hold_open(&file)?;
        step::step("verify signature", || {
            let name = sys::check_signature(&file, &self.signer)?;
            step::note(format!("signed by {name}"));
            Ok(())
        })?;
        if !self.stop_processes.is_empty() {
            step::step("close the running app", || {
                let procs = sys::processes_named(&self.stop_processes);
                for p in &procs {
                    sys::kill(p);
                }
                step::note(if procs.is_empty() { "was not running".to_string() } else { format!("stopped {}", sys::count_names(&procs)) });
                Ok(())
            })?;
        }
        // Declared after `dir`, so it closes first: a folder with an open file can't be removed.
        let mut dir = Some(dir);
        let mut held = Some(held);
        step::step("run the installer (accept the UAC prompt)", || {
            let code = run_installer(&file, &self.args)?;
            held.take();
            if code != 0 {
                // Kept, so it can be run by hand.
                if let Some(d) = dir.take() {
                    d.keep();
                }
                bail!("the installer exited with code {code}; kept {}", file.display());
            }
            step::note(format!("installed {}", c.latest.as_deref().unwrap_or("")));
            Ok(())
        })?;
        if let Some(before) = before {
            step::step(&format!("keep node {before} active"), || {
                tool::refresh_path();
                if node_version().as_deref() == Some(&before) {
                    step::note("still active");
                    return Ok(());
                }
                tool::run("nvm", &["use", &before])?;
                tool::refresh_path();
                let now = node_version().unwrap_or_default();
                if now != before {
                    bail!("nvm use {before} didn't take: node is '{now}'");
                }
                step::note(format!("nvm use {before}"));
                Ok(())
            })?;
        }
        Ok(())
    }

    fn has_notes(&self) -> bool {
        self.notes_url.is_some()
    }
    fn notes_url(&self, _c: &Check) -> Result<Option<String>> {
        Ok(self.notes_url.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(f: impl FnOnce(&mut Entry)) -> Entry {
        let mut e =
            Entry { name: "x".into(), kind: "installer".into(), registry_name: Some("^X".into()), signer: Some("^X Inc$".into()), ..Default::default() };
        f(&mut e);
        e
    }

    #[test]
    fn a_release_gives_its_version_and_the_matching_asset() {
        let rel = serde_json::json!({
            "tag_name": "v1.2.3",
            "assets": [
                { "name": "app-1.2.3-arm64-setup.exe", "browser_download_url": "https://h/arm" },
                { "name": "app-1.2.3-x64-setup.exe", "browser_download_url": "https://h/x64" },
            ]
        });
        let asset = regex::Regex::new(r"^app-.*-x64-setup\.exe$").unwrap();
        assert_eq!(release_asset(&rel, "o/app", &asset).unwrap(), ("1.2.3".to_string(), "https://h/x64".to_string()));
        let none = regex::Regex::new(r"\.msi$").unwrap();
        assert!(release_asset(&rel, "o/app", &none).unwrap_err().to_string().contains("release v1.2.3 has no asset matching"));
        assert!(release_asset(&serde_json::json!({}), "o/app", &asset).unwrap_err().to_string().contains("no release of o/app"));
    }

    #[test]
    fn the_newest_link_on_a_page_wins() {
        let re = regex::Regex::new(r#"https://[^"'\s]+/App_v(?<version>\d+(?:\.\d+)+)\.\d+\.exe"#).unwrap();
        let html = r#"<a href="https://x.example/a/App_v2.0.1.31115.exe">old</a>
<a href='https://x.example/b/App_v2.1.0.32000.exe'>new</a>"#;
        let (v, url) = newest_link(html, &re, "https://x.example/page").unwrap();
        assert_eq!(v, "2.1.0");
        assert!(url.ends_with("v2.1.0.32000.exe"));
    }

    #[test]
    fn a_link_is_read_as_a_browser_reads_it() {
        let re = regex::Regex::new(r#"[^"'\s]+/App_v(?<version>\d+(?:\.\d+)+)\.exe(?:\?[^"'\s]*)?"#).unwrap();
        let page = "https://x.example/dl/index.html?lang=en";
        let one = |html: &str| newest_link(html, &re, page).map(|(_, u)| u);
        assert_eq!(one(r#"<a href="https://x/a/App_v1.0.exe?b=1&amp;c=2">"#).as_deref(), Some("https://x/a/App_v1.0.exe?b=1&c=2"));
        assert_eq!(one(r#"<a href="/files/App_v1.0.exe">"#).as_deref(), Some("https://x.example/files/App_v1.0.exe"));
        assert_eq!(one(r#"<a href="files/App_v1.0.exe">"#).as_deref(), Some("https://x.example/dl/files/App_v1.0.exe"));
        assert_eq!(one(r#"<a href="//cdn.example/App_v1.0.exe">"#).as_deref(), Some("https://cdn.example/App_v1.0.exe"));
        // The text of the link is decoded once: &amp;lt; is "&lt;", not "<".
        assert_eq!(one(r#"<a href="https://x/App_v1.0.exe?a=&amp;lt;">"#).as_deref(), Some("https://x/App_v1.0.exe?a=&lt;"));
        // Another scheme is not a download of this program.
        assert_eq!(one(r#"<a href="http://x/App_v1.0.exe">"#), None);
        assert_eq!(one(r#"<a href="ftp://x/App_v1.0.exe">"#), None);
        // An unusable newer link doesn't hide an older usable one.
        let both = r#"<a href="http://x/App_v2.0.exe"><a href="/f/App_v1.0.exe">"#;
        assert_eq!(one(both).as_deref(), Some("https://x.example/f/App_v1.0.exe"));
    }

    #[test]
    fn a_download_name_never_names_a_path() {
        let name = |u: &str| installer_name(u).unwrap();
        assert_eq!(name("https://h/a/setup-1.2.exe?x=1"), "update-setup-1.2.exe");
        assert_eq!(name(r"https://x/a\..\..\Startup\x.exe"), "update-a_.._.._Startup_x.exe");
        assert_eq!(name("https://h/a/x.MSI#frag"), "update-x.MSI");
        // Windows drops trailing dots and spaces, so "CON.exe." would be the device CON.
        assert_eq!(name("https://h/a/CON.exe."), "update-CON.exe");
        assert_eq!(name("https://h/a/CON.exe.. ."), "update-CON.exe");
        assert!(installer_name("https://h/..").is_err());
        assert!(installer_name("https://h/").is_err());
    }

    #[test]
    fn only_exe_and_msi_installers_are_run() {
        for bad in ["x.ps1", "x.js", "x.bat", "x.cmd", "x.vbs", "x.zip", "x.exe.ps1", "x", "x.exe.txt", "x.ps1."] {
            let e = installer_name(&format!("https://h/{bad}")).unwrap_err().to_string();
            assert!(e.contains("isn't an .exe or .msi"), "{bad}: {e}");
        }
    }

    #[test]
    fn a_held_installer_cannot_be_rewritten_or_renamed() {
        let dir = sys::TempDir::new("test-hold").unwrap();
        let f = dir.join("update-x.exe");
        std::fs::write(&f, "checked").unwrap();
        let held = hold_open(&f).unwrap();
        assert!(std::fs::write(&f, "swapped").is_err());
        assert!(std::fs::rename(&f, dir.join("other.exe")).is_err());
        assert!(std::fs::remove_file(&f).is_err());
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "checked");
        drop(held);
        std::fs::write(&f, "free").unwrap();
    }

    #[test]
    fn settings_are_checked() {
        assert!(Installer::new(&entry(|_| {})).is_err());
        assert!(Installer::new(&entry(|e| e.repo = Some("o/r".into()))).is_err(), "needs asset");
        assert!(
            Installer::new(&entry(|e| {
                e.page = Some("https://p".into());
                e.link_regex = Some("x".into());
            }))
            .is_err(),
            "needs a version group"
        );
        let http = Installer::new(&entry(|e| {
            e.page = Some("http://p".into());
            e.link_regex = Some("(?<version>x)".into());
        }));
        assert!(http.err().is_some_and(|e| e.to_string().contains("https")));
        let i = Installer::new(&entry(|e| {
            e.repo = Some("o/r".into());
            e.asset = Some("setup".into());
        }))
        .unwrap();
        assert_eq!(i.notes_url.as_deref(), Some("https://github.com/o/r/releases/latest"));
        let row = |f: fn(&mut Entry)| {
            Installer::new(&entry(|e| {
                e.repo = Some("o/r".into());
                e.asset = Some("setup".into());
                f(e);
            }))
        };
        assert!(row(|e| e.signer = Some(".".into())).is_err(), "a signer that accepts any name");
        assert!(row(|e| e.stop_processes = vec!["*".into()]).is_err(), "a prefix of no characters");
        assert!(row(|e| e.stop_processes = vec!["ab*".into()]).is_err());
        assert!(row(|e| e.stop_processes = vec!["NVIDIA Broadcast*".into()]).is_ok());
    }

    /// Downloads nvm-windows' real setup and checks its signature, without running it.
    /// Network: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn a_real_installer_downloads_and_its_signature_checks() {
        let i = Installer::new(&entry(|e| {
            e.repo = Some("coreybutler/nvm-windows".into());
            e.asset = Some(r"^nvm-.*-x64-setup\.exe$".into());
        }))
        .unwrap();
        let (_, url) = i.latest().unwrap();
        let file = sys::temp().join(format!("update-test-{}", installer_name(&url).unwrap()));
        tool::download(&url, &file).unwrap();
        let signer = sys::check_signature(&file, r"^Author Software Inc\.$");
        let _ = std::fs::remove_file(&file);
        let signer = signer.unwrap_or_else(|e| panic!("{e:#}"));
        eprintln!("{url} signed by {signer}");
    }
}
