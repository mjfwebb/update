//! `update --discover`: rows for the programs installed here that the list doesn't cover yet,
//! for the user to pick from. Picked rows are added to the end of the list; nothing in it is
//! changed or removed. `update --install` builds its rows here too, and takes one it added back
//! out when the install fails.

use crate::providers::Entry;
use crate::winget::Package;
use anyhow::{Context, Result};
use regex::Regex;
use std::path::Path;

/// One row the list could gain.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub name: String,
    pub title: String,
    /// What it is, for the picker: the winget id and version, or the tool kind.
    pub detail: String,
    /// The `[[provider]]` text it adds.
    pub toml: String,
}

/// What is installed here besides winget's list.
#[derive(Debug, Default)]
pub struct Tools {
    pub scoop: bool,
    pub cargo_tools: bool,
    pub go_tools: bool,
    pub choco: bool,
    pub pipx: bool,
    pub uv_tools: bool,
    pub rustup: bool,
    pub pnpm: bool,
    pub gh_extensions: bool,
    /// Global npm packages.
    pub npm: Vec<(String, String)>,
}

/// Runtimes that become one `runtimes` row instead of one row each.
const RUNTIMES: &str = r"^Microsoft\.(VCRedist|DotNet\.(Runtime|DesktopRuntime|AspNetCore|HostingBundle))\.";
/// Parts of Windows that update themselves or with Windows.
const SKIP: &str = r"^Microsoft\.(Edge|EdgeWebView2Runtime|AppInstaller|UI\.Xaml|VCLibs|WindowsAppRuntime|Teams|OneDrive|WindowsTerminal)(\.|$)";
/// npm packages that come with node.
const NPM_SKIP: &[&str] = &["npm", "corepack"];

/// The rows for what `table` and `tools` found that `entries` don't cover, in name order.
pub fn candidates(entries: &[Entry], table: &[Package], tools: &Tools) -> Vec<Candidate> {
    let row_of = winget_rows(entries);
    let covered = |id: &str| row_of(id).is_some();
    let has_kind = |k: &str| entries.iter().any(|e| e.kind == k);
    let runtimes = Regex::new(RUNTIMES).unwrap();
    let skip = Regex::new(SKIP).unwrap();
    let mut names = taken_names(entries);
    let mut out = Vec::new();
    let add = |out: &mut Vec<Candidate>, names: &mut Vec<String>, base: String, title: String, detail: String, body: String| {
        let c = row(names, &base, &title, &detail, &body);
        names.push(c.name.clone());
        out.push(c);
    };

    // winget lists each package once; a program winget only found installed (no source) can't
    // be updated by it.
    let mut seen = Vec::new();
    let mut group = Vec::new();
    for p in table.iter().filter(|p| p.source == "winget" && !p.id.is_empty()) {
        if covered(&p.id) || skip.is_match(&p.id) || seen.contains(&p.id) {
            continue;
        }
        seen.push(p.id.clone());
        if runtimes.is_match(&p.id) {
            group.push(p.id.clone());
            continue;
        }
        let c = winget_row(&names, p);
        names.push(c.name.clone());
        out.push(c);
    }
    if !group.is_empty() {
        let body = format!("kind = \"winget-group\"\nid_patterns = [{}]\n", quote_literal(RUNTIMES));
        add(&mut out, &mut names, "runtimes".into(), "Runtimes (VC++ redistributables, .NET)".into(), format!("{} winget packages", group.len()), body);
    }
    for (pkg, version) in &tools.npm {
        if NPM_SKIP.contains(&pkg.as_str()) || npm_row_of(entries, pkg).is_some() {
            continue;
        }
        let c = npm_row(&names, pkg, version);
        names.push(c.name.clone());
        out.push(c);
    }
    for (found, kind, title) in [
        (tools.scoop, "scoop", "Scoop apps"),
        (tools.cargo_tools, "cargo-tools", "cargo install tools"),
        (tools.go_tools, "go-tools", "go install tools"),
        (tools.choco, "choco", "Chocolatey packages"),
        (tools.pipx, "pipx", "pipx tools"),
        (tools.uv_tools, "uv-tools", "uv tools"),
        (tools.rustup, "rustup", "Rust toolchains"),
        (tools.pnpm, "pnpm", "pnpm global packages"),
        (tools.gh_extensions, "gh-extensions", "GitHub CLI extensions"),
    ] {
        if found && !has_kind(kind) {
            add(&mut out, &mut names, kind.into(), title.into(), format!("every {title}, as one row"), format!("kind = \"{kind}\"\n"));
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// The names a new row can't have: those of `entries`, and the built-in row's, whose place a row
/// of that name would take.
pub(crate) fn taken_names(entries: &[Entry]) -> Vec<String> {
    entries.iter().map(|e| e.name.clone()).chain([crate::providers::self_update::NAME.to_string()]).collect()
}

/// A lookup of the row in `entries` that covers a winget package id: the row of that id, or else
/// a group with it among its ids or patterns. A package's own row wins wherever it stands, since
/// it has the package's settings.
pub(crate) fn winget_rows<'a>(entries: &'a [Entry]) -> impl Fn(&str) -> Option<&'a Entry> + 'a {
    let patterns: Vec<Vec<Regex>> = entries.iter().map(|e| e.id_patterns.iter().filter_map(|p| Regex::new(p).ok()).collect()).collect();
    move |id| {
        let own = |e: &&Entry| e.id.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(id));
        let group = |e: &Entry, p: &[Regex]| e.ids.iter().any(|x| x.eq_ignore_ascii_case(id)) || p.iter().any(|p| p.is_match(id));
        entries.iter().find(own).or_else(|| entries.iter().zip(&patterns).find(|(e, p)| group(e, p)).map(|(e, _)| e))
    }
}

/// The name of the npm row in `entries` for `package`.
pub(crate) fn npm_row_of<'a>(entries: &'a [Entry], package: &str) -> Option<&'a str> {
    entries.iter().find(|e| e.kind == "npm" && e.package.as_deref() == Some(package)).map(|e| e.name.as_str())
}

/// A row named `base`, or `base-2`... when `taken` has that name.
fn row(taken: &[String], base: &str, title: &str, detail: &str, body: &str) -> Candidate {
    let (title, detail) = (crate::term::sanitize(title), crate::term::sanitize(detail));
    let name = unique(base, taken);
    let toml = format!("[[provider]]\nname = {}\ntitle = {}\n{body}", quote(&name), quote(&title));
    Candidate { name, title, detail, toml }
}

/// The row for one winget package.
pub(crate) fn winget_row(taken: &[String], p: &Package) -> Candidate {
    let title = if p.name.is_empty() || p.name.ends_with('…') { &p.id } else { &p.name };
    let body = format!("kind = \"winget\"\nid = {}\n", quote(&p.id));
    row(taken, &name_from_id(&p.id), title, &format!("{} · {}", p.id, p.version), &body)
}

/// The row for one global npm package.
pub(crate) fn npm_row(taken: &[String], pkg: &str, version: &str) -> Candidate {
    let body = format!("kind = \"npm\"\npackage = {}\n", quote(pkg));
    row(taken, &clean(pkg.rsplit('/').next().unwrap_or(pkg)), pkg, &format!("npm {pkg} · {version}"), &body)
}

/// A row name from a winget id: the id without its publisher (`jqlang.jq` is `jq`,
/// `Unity.Unity.2021` is `unity-2021`). The publisher stays when the rest says too little
/// alone (`GitHub.cli` is `github-cli`).
fn name_from_id(id: &str) -> String {
    let parts: Vec<&str> = id.split('.').collect();
    let publisher = parts[0];
    let mut rest: Vec<&str> = parts[1..].to_vec();
    if rest.last().is_some_and(|p| p.eq_ignore_ascii_case("exe")) {
        rest.pop();
    }
    let vague = |p: &str| p.chars().all(|c| c.is_ascii_digit()) || ["cli", "app", "client", "desktop"].contains(&p.to_ascii_lowercase().as_str());
    if rest.is_empty() || rest.iter().all(|p| vague(p)) {
        rest.insert(0, publisher);
    }
    clean(&rest.join("-"))
}

/// Lowercase, with anything but letters, digits, - _ . as -.
fn clean(s: &str) -> String {
    let s: String = s.chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c.to_ascii_lowercase() } else { '-' }).collect();
    // A name can't start with _ either (see providers::build).
    let s = s.trim_start_matches(['-', '_']).trim_end_matches('-').to_string();
    if s.is_empty() { "program".into() } else { s }
}

/// `base`, or `base-2`, `base-3`... when the name is taken.
fn unique(base: &str, taken: &[String]) -> String {
    (1..).map(|i| if i == 1 { base.to_string() } else { format!("{base}-{i}") }).find(|n| !taken.contains(n)).unwrap()
}

fn quote(s: &str) -> String {
    toml::Value::String(s.to_string()).to_string()
}

/// A TOML literal string, so a regex keeps its backslashes as written.
fn quote_literal(s: &str) -> String {
    format!("'{s}'")
}

/// What a scan says when winget couldn't refresh or search its own source. After a failed
/// refresh the list is from the index winget saved last, which may lack a new program.
const PARTIAL: &str = "winget couldn't reach its winget source, so some of its programs may be left out";

/// What a scan found.
pub struct Scan {
    pub table: Vec<Package>,
    pub tools: Tools,
    /// Why winget's programs, or some of them, are missing from `table`.
    pub left_out: Option<String>,
}

/// The line that says winget's programs are missing, and why.
pub(crate) fn left_out(e: &anyhow::Error) -> String {
    format!("winget's programs are left out: {}", crate::step::reason(e))
}

/// winget's rows, and the line that says why all or some are missing: the scan goes on with
/// the other tools. Only a failed source named winget counts, since a program of a source
/// winget couldn't reach comes with no source, and `candidates` takes rows of no other source.
fn or_left_out(list: Result<crate::winget::Listing>) -> (Vec<Package>, Option<String>) {
    match list {
        Ok(l) => {
            let why = l.failed_sources.iter().any(|s| s.eq_ignore_ascii_case("winget")).then(|| PARTIAL.to_string());
            (l.rows, why)
        }
        Err(e) => (Vec::new(), Some(left_out(&e))),
    }
}

/// What is installed here: winget's list (fresh) and the tools. Each program it runs has a
/// check's time limit, as it does a check's work: a hung winget or npm can't hold the scan.
pub fn scan() -> Scan {
    crate::winget::clear_cache();
    let home = std::path::PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default());
    let (table, npm) = crate::tool::with_limit(crate::providers::CHECK_LIMIT, || {
        std::thread::scope(|s| {
            let npm = crate::tool::spawn_scoped(s, || npm_globals().unwrap_or_default());
            (crate::winget::listing(), npm.join().unwrap_or_default())
        })
    });
    let go_bin = home.join(r"go\bin");
    let tools = Tools {
        scoop: crate::tool::which("scoop").is_some(),
        cargo_tools: home.join(r".cargo\.crates2.json").exists(),
        go_tools: std::fs::read_dir(&go_bin).is_ok_and(|mut d| d.any(|f| f.is_ok_and(|f| f.path().extension().is_some_and(|x| x == "exe")))),
        choco: crate::tool::which("choco").is_some(),
        pipx: crate::tool::which("pipx").is_some(),
        uv_tools: crate::tool::which("uv").is_some() && std::fs::read_dir(uv_tool_dir()).is_ok_and(|mut d| d.any(|f| f.is_ok_and(|f| f.path().is_dir()))),
        rustup: crate::tool::which("rustup").is_some(),
        pnpm: crate::tool::which("pnpm").is_some(),
        gh_extensions: crate::tool::which("gh").is_some()
            && std::fs::read_dir(gh_extension_dir()).is_ok_and(|mut d| d.any(|f| f.is_ok_and(|f| f.path().is_dir()))),
        npm,
    };
    let (table, left_out) = or_left_out(table);
    Scan { table, tools, left_out }
}

/// Where `uv tool install` puts its tools: UV_TOOL_DIR, else %APPDATA%\uv\tools.
fn uv_tool_dir() -> std::path::PathBuf {
    match std::env::var_os("UV_TOOL_DIR").filter(|d| !d.is_empty()) {
        Some(d) => d.into(),
        None => std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("uv").join("tools"),
    }
}

/// Where gh keeps its extensions: under XDG_DATA_HOME when that is set, else in the local app
/// data folder.
fn gh_extension_dir() -> std::path::PathBuf {
    match std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()) {
        Some(d) => std::path::PathBuf::from(d).join("gh").join("extensions"),
        None => std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("GitHub CLI").join("extensions"),
    }
}

fn npm_globals() -> Result<Vec<(String, String)>> {
    if crate::tool::which("npm").is_none() {
        return Ok(vec![]);
    }
    let v = crate::providers::npm::json(&crate::tool::run_stdout("npm", &["ls", "-g", "--depth=0", "--json"], &[0, 1])?)?;
    let clean = crate::term::sanitize;
    Ok(v["dependencies"].as_object().map(|d| d.iter().map(|(k, x)| (clean(k), clean(x["version"].as_str().unwrap_or("")))).collect()).unwrap_or_default())
}

/// Adds `picked` to the end of the list at `path`. The list must still load afterwards, or it
/// is put back as it was.
pub fn append(path: &Path, picked: &[&Candidate]) -> Result<()> {
    let text = appended(&std::fs::read_to_string(path).with_context(|| format!("couldn't read {}", path.display()))?, picked);
    // Checked before it replaces the list, so a list that wouldn't load, or a failed write, never
    // takes the place of the one that works.
    crate::state::replace_file(path, text.as_bytes(), |new| {
        crate::providers::load(new).map(|_| ()).map_err(|e| anyhow::anyhow!("the new rows didn't load, so the list is as it was: {e:#}"))
    })
}

/// `text` with the rows of `picked` at its end.
fn appended(text: &str, picked: &[&Candidate]) -> String {
    let mut text = text.to_string();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    for c in picked {
        text.push('\n');
        text += &c.toml;
    }
    text
}

/// Undoes an `append` of `row` to the list that read `before`: the list is `before` again, byte
/// for byte. False, with the list left alone, when it has changed since the append.
pub fn take_back(path: &Path, before: &str, row: &Candidate) -> Result<bool> {
    let now = std::fs::read_to_string(path).with_context(|| format!("couldn't read {}", path.display()))?;
    if now != appended(before, &[row]) {
        return Ok(false);
    }
    crate::state::replace_file(path, before.as_bytes(), |_| Ok(()))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkg(name: &str, id: &str, source: &str) -> Package {
        Package { id: id.into(), version: "1.0".into(), available: String::new(), name: name.into(), source: source.into() }
    }

    fn entries(toml: &str) -> Vec<Entry> {
        let dir = std::env::temp_dir().join(format!("update-discover-{}-{}", std::process::id(), toml.len()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("providers.toml");
        std::fs::write(&f, toml).unwrap();
        let e = crate::providers::entries(&f).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        e
    }

    #[test]
    fn a_scan_goes_on_without_wingets_list() {
        let (table, left_out) = or_left_out(Err(anyhow::anyhow!("winget isn't installed (not found on PATH)")));
        assert!(table.is_empty());
        assert_eq!(left_out.as_deref(), Some("winget's programs are left out: winget isn't installed (not found on PATH)"));
        let listing = |failed: &[&str]| crate::winget::Listing {
            rows: vec![pkg("jq", "jqlang.jq", "winget")],
            failed_sources: failed.iter().map(|s| s.to_string()).collect(),
        };
        let (table, left_out) = or_left_out(Ok(listing(&[])));
        assert_eq!((table.len(), left_out), (1, None));
        // Another source costs the scan nothing, as it offers only rows of the winget source.
        assert_eq!(or_left_out(Ok(listing(&["msstore"]))).1, None);
        let (table, left_out) = or_left_out(Ok(listing(&["msstore", "winget"])));
        assert_eq!(table.len(), 1);
        assert_eq!(left_out.as_deref(), Some(PARTIAL));
        // The line goes to the console as it is, so nothing in it may steer the console.
        let l = or_left_out(Err(anyhow::anyhow!("{}]0;x{}bad", char::from(27), char::from(7)))).1.unwrap();
        assert!(!l.chars().any(char::is_control), "{l:?}");
    }

    #[test]
    fn rows_cover_what_the_list_lacks_and_nothing_it_has() {
        let have = entries(
            "[[provider]]\nname = \"acme\"\nkind = \"winget\"\nid = \"Acme.Tool\"\n\n[[provider]]\nname = \"zed-x\"\nkind = \"winget-group\"\nid_patterns = ['^Zed\\.']\n\n[[provider]]\nname = \"scoop\"\nkind = \"scoop\"\n",
        );
        let table = vec![
            pkg("Acme Tool", "acme.tool", "winget"),
            pkg("Zed thing", "Zed.Thing", "winget"),
            pkg("Fabrikam Studio", "Fabrikam.Studio", "winget"),
            pkg("Fabrikam Studio", "Fabrikam.Studio", "winget"),
            pkg("Contoso Very Long Name…", "Contoso.Acme", "winget"),
            pkg("Found installed only", "ARP\\Machine\\X64\\thing", ""),
            pkg("Store app", "9NBLGGH4NNS1", "msstore"),
            pkg("Edge", "Microsoft.Edge", "winget"),
            pkg("VC++ 2015", "Microsoft.VCRedist.2015+.x64", "winget"),
            pkg(".NET 8", "Microsoft.DotNet.Runtime.8", "winget"),
        ];
        let tools = Tools {
            scoop: true,
            cargo_tools: true,
            pipx: true,
            rustup: true,
            npm: vec![("npm".into(), "11.0".into()), ("@fabrikam/cli".into(), "2.1".into())],
            ..Default::default()
        };
        let c = candidates(&have, &table, &tools);
        let names: Vec<&str> = c.iter().map(|c| c.name.as_str()).collect();
        // acme is taken, so Contoso.Acme becomes acme-2; scoop is already a row.
        assert_eq!(names, ["acme-2", "cargo-tools", "cli", "pipx", "runtimes", "rustup", "studio"]);
        let acme2 = &c[0];
        assert_eq!(acme2.title, "Contoso.Acme");
        assert_eq!(acme2.toml, "[[provider]]\nname = \"acme-2\"\ntitle = \"Contoso.Acme\"\nkind = \"winget\"\nid = \"Contoso.Acme\"\n");
        assert_eq!(c[4].detail, "2 winget packages");
        assert_eq!(c[5].toml, "[[provider]]\nname = \"rustup\"\ntitle = \"Rust toolchains\"\nkind = \"rustup\"\n");
        assert!(c[2].toml.contains("package = \"@fabrikam/cli\""));
    }

    #[test]
    fn row_names_come_from_the_id_without_its_publisher() {
        let names: Vec<String> = ["jqlang.jq", "Unity.Unity.2021", "Fabrikam.Studio.2019", "GitHub.cli", "Contoso.Browser.EXE", "Acme.Acme", "solo"]
            .iter()
            .map(|i| name_from_id(i))
            .collect();
        assert_eq!(names, ["jq", "unity-2021", "studio-2019", "github-cli", "browser", "acme", "solo"]);
        // A name the list would refuse: one starting with - or _.
        assert_eq!([clean("_tool"), clean("-_x_"), clean("__")], ["tool", "x_", "program"]);
    }

    #[test]
    fn a_row_taken_back_leaves_the_list_byte_for_byte() {
        let dir = std::env::temp_dir().join(format!("update-discover-back-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("providers.toml");
        let row = winget_row(&[], &pkg("Acme Tool", "Acme.Tool", "winget"));
        // With and without a last line end, which the append adds, and with CRLF line ends.
        for before in ["", "# mine\n[[provider]]\nname = \"acme\"\nkind = \"fake\"", "[[provider]]\r\nname = \"acme\"\r\nkind = \"fake\"\r\n\r\n"] {
            std::fs::write(&f, before).unwrap();
            append(&f, &[&row]).unwrap();
            assert!(std::fs::read_to_string(&f).unwrap().ends_with(&row.toml));
            assert!(take_back(&f, before, &row).unwrap());
            assert_eq!(std::fs::read_to_string(&f).unwrap(), before);
        }
        // A list edited after the append keeps the edit, and the row.
        std::fs::write(&f, "").unwrap();
        append(&f, &[&row]).unwrap();
        let edited = format!("{}# a note\n", std::fs::read_to_string(&f).unwrap());
        std::fs::write(&f, &edited).unwrap();
        assert!(!take_back(&f, "", &row).unwrap());
        assert_eq!(std::fs::read_to_string(&f).unwrap(), edited);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn picked_rows_are_appended_and_the_list_still_loads() {
        let dir = std::env::temp_dir().join(format!("update-discover-append-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("providers.toml");
        let mine = "# mine\n[[provider]]\nname = \"acme\"\nkind = \"fake\"";
        std::fs::write(&f, mine).unwrap();
        // Every kind of tool row, so each one discover writes must load.
        let tools = Tools {
            scoop: true,
            cargo_tools: true,
            go_tools: true,
            choco: true,
            pipx: true,
            uv_tools: true,
            rustup: true,
            pnpm: true,
            gh_extensions: true,
            npm: vec![],
        };
        let rows = candidates(&crate::providers::entries(&f).unwrap(), &[pkg("Runtime", "Microsoft.DotNet.Runtime.8", "winget")], &tools);
        append(&f, &rows.iter().collect::<Vec<_>>()).unwrap();
        let text = std::fs::read_to_string(&f).unwrap();
        assert!(text.starts_with(mine), "{text}");
        let names: Vec<String> = crate::providers::load(&f).unwrap().iter().map(|p| p.meta().name.clone()).collect();
        assert_eq!(names, ["acme", "cargo-tools", "choco", "gh-extensions", "go-tools", "pipx", "pnpm", "runtimes", "rustup", "scoop", "update", "uv-tools"]);

        // A row that doesn't load leaves the list as it was.
        let bad = Candidate { name: "x".into(), title: "x".into(), detail: String::new(), toml: "[[provider]]\nname = \"x\"\nkind = \"nope\"\n".into() };
        assert!(append(&f, &[&bad]).is_err());
        assert_eq!(std::fs::read_to_string(&f).unwrap(), text);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "a temp file was left");

        // A list that is a link (kept in another folder) stays a link, and its target changes.
        let link = dir.join("link.toml");
        if std::os::windows::fs::symlink_file(&f, &link).is_ok() {
            append(&link, &rows.iter().collect::<Vec<_>>()[..0]).unwrap();
            assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        } else {
            eprintln!("skipped the link case: this account can't make symbolic links");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
