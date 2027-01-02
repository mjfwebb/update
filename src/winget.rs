//! winget: the shared package table, checks, installs, versions and release notes.

use crate::check::{self, Found};
use crate::copies::{self, Copy, Removal, Repair};
use crate::step::{self, fail_detail};
use crate::sys;
use crate::term::{self, RESET, YELLOW};
use crate::tool::{self, ToolError};
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// No applicable upgrade: fine when the check was stale.
pub const NO_UPGRADE: i32 = -1978335189;
/// Installed, but Windows must restart to finish (VC++ redistributables).
pub const RESTART: i32 = -1978334967;
/// "No installed package found": `upgrade` can't find some portable installs.
pub const NOT_FOUND: i32 = -1978335212;

const COMMON: &[&str] = &["--accept-source-agreements", "--disable-interactivity"];

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct Package {
    pub id: String,
    pub version: String,
    /// Empty when current.
    pub available: String,
    /// The name winget shows (it may end in … when long).
    #[serde(default)]
    pub name: String,
    /// "winget", "msstore", or empty for a program winget only found installed.
    #[serde(default)]
    pub source: String,
}

/// `winget list`'s rows, and the sources winget couldn't refresh or search.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Listing {
    pub rows: Vec<Package>,
    #[serde(default)]
    pub failed_sources: Vec<String>,
}

/// Every package winget lists.
pub fn table() -> Result<Vec<Package>> {
    Ok(listing()?.rows)
}

/// Every package winget lists, with the sources that failed. One `winget list` serves every check:
/// the first runs it and caches it for two minutes, the others wait and read the cache.
/// Installs clear the cache.
pub fn listing() -> Result<Listing> {
    static LOCK: Mutex<()> = Mutex::new(());
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let f = crate::state::winget_list();
    if let Some(l) = cached(&f) {
        return Ok(l);
    }
    let mut args = vec!["list"];
    args.extend(COMMON);
    // Under a limit even inside an install (a check after a failed upgrade, the scope of a
    // version install), where a run with none would show the whole list live and could wait forever.
    let out = tool::with_default_limit(crate::providers::CHECK_LIMIT, || tool::run("winget", &args))?;
    let rows = parse_list(&out);
    if rows.is_empty() {
        bail!("winget list printed no table");
    }
    let l = Listing { rows, failed_sources: failed_sources(&out) };
    let _ = crate::state::write_json(&f, &l);
    Ok(l)
}

/// The sources winget names after "Failed in attempting to update the source: " or "Failed when
/// searching source...: ", each once. A source winget couldn't refresh answers from the index it
/// saved last, which can be old; one it couldn't search is left out.
fn failed_sources(out: &[String]) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for l in out {
        if !(l.contains("Failed in attempting to update the source") || l.contains("Failed when searching source")) {
            continue;
        }
        if let Some(s) = l.rsplit_once(": ").map(|(_, s)| s.trim()).filter(|s| !s.is_empty() && !v.iter().any(|x| x == s)) {
            v.push(s.to_string());
        }
    }
    v
}

/// The warning every winget row gets when a source failed. Which programs a failed source
/// touched can't be told: one winget couldn't match is listed under its Windows id with no source.
pub fn source_warning(failed: &[String]) -> Option<String> {
    let s = if failed.len() == 1 { "source" } else { "sources" };
    (!failed.is_empty()).then(|| format!("winget couldn't reach its {} {s}, so a newer version may be missing", failed.join(", ")))
}

/// The rows of the cache file when it is under two minutes old. Any process of the user can
/// write it, so the rows are cleaned as freshly parsed ones are.
fn cached(f: &std::path::Path) -> Option<Listing> {
    let m = std::fs::metadata(f).ok()?;
    if !m.modified().ok()?.elapsed().is_ok_and(|age| age < Duration::from_secs(120)) {
        return None;
    }
    let l = crate::state::read_json::<Listing>(f).ok().flatten()?;
    let s = crate::term::sanitize;
    Some(Listing { rows: l.rows.into_iter().map(Package::sanitized).collect(), failed_sources: l.failed_sources.iter().map(|x| s(x)).collect() })
}

impl Package {
    fn sanitized(self) -> Package {
        let s = crate::term::sanitize;
        Package { id: s(&self.id), version: s(&self.version), available: s(&self.available), name: s(&self.name), source: s(&self.source) }
    }
}

pub fn clear_cache() {
    let _ = std::fs::remove_file(crate::state::winget_list());
}

/// Parses winget's fixed-width table. Column starts come from the header line; the spinner
/// winget draws before it ends in a carriage return, so only the text after the last one counts.
/// winget pads by console columns, so a line is read as columns: a wide character (a name in
/// Chinese) takes its column and an empty one after it.
pub fn parse_list(lines: &[String]) -> Vec<Package> {
    let as_columns = |l: &String| -> Vec<Option<char>> {
        let text = crate::term::sanitize(l.rsplit('\r').next().unwrap_or(""));
        text.chars().flat_map(|c| std::iter::once(Some(c)).chain((crate::term::col_width(c) > 1).then_some(None))).collect()
    };
    let lines: Vec<Vec<Option<char>>> = lines.iter().map(as_columns).collect();
    let text = |l: &[Option<char>]| l.iter().flatten().collect::<String>();
    static HEADER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^Name\s+Id\s+Version").unwrap());
    let header = &*HEADER;
    let Some(h) = lines.iter().position(|l| header.is_match(&text(l))) else { return vec![] };
    let head = text(&lines[h]);
    let col = |name: &str| head.find(name).map(|b| crate::term::cols(&head[..b]));
    let (Some(id), Some(ver)) = (col("Id"), col("Version")) else { return vec![] };
    let src = col("Source");
    let av = col("Available");
    // `winget search` has a Match column there instead ("Tag: jq"), which is no part of the version.
    let after_version = av.or(col("Match")).or(src);
    let cut = |l: &[Option<char>], from: Option<usize>, to: Option<usize>| -> String {
        let Some(from) = from else { return String::new() };
        if l.len() <= from {
            return String::new();
        }
        let end = to.filter(|&t| t <= l.len()).unwrap_or(l.len());
        text(&l[from..end.max(from)]).trim().to_string()
    };
    let mut rows = Vec::new();
    for l in lines.iter().skip(h + 2) {
        if l.len() < ver {
            continue;
        }
        rows.push(Package {
            id: cut(l, Some(id), Some(ver)),
            version: cut(l, Some(ver), after_version),
            available: cut(l, av, src),
            name: cut(l, Some(0), Some(id)),
            source: cut(l, src, None),
        });
    }
    rows
}

/// The packages of the winget source that match `word` in a name, an id, a moniker or a tag, in
/// winget's order. `version` is the latest one, and `available` is empty. With them, whether
/// winget couldn't refresh or search the source: the rows are then from the index it saved last.
pub fn search(word: &str) -> Result<(Vec<Package>, bool)> {
    let mut args = vec!["search", "--query", word, "--source", "winget"];
    args.extend(COMMON);
    let (code, out) = tool::run_code("winget", &args)?;
    searched(code, out)
}

/// The packages a `winget search` found and whether its source failed, from its exit code and
/// output.
fn searched(code: i32, out: Vec<String>) -> Result<(Vec<Package>, bool)> {
    let failed = !failed_sources(&out).is_empty();
    match code {
        0 => match parse_search(&out) {
            // winget says when it found nothing, so no rows is a table that can't be read.
            rows if rows.is_empty() => bail!("winget search printed no table"),
            rows => Ok((rows, failed)),
        },
        // winget's "No package found matching input criteria."
        NOT_FOUND => Ok((vec![], failed)),
        _ => Err(ToolError { exe: "winget".into(), code, output: out }.into()),
    }
}

/// The rows of `winget search --source winget`, which prints no Source column for one source.
pub fn parse_search(lines: &[String]) -> Vec<Package> {
    parse_list(lines).into_iter().filter(|p| !p.id.is_empty()).map(|p| Package { source: "winget".into(), available: String::new(), ..p }).collect()
}

/// The check of a winget package. `any_major`: the program's major version is not a
/// compatibility promise (a program numbered by year).
/// `plain`: the row asks for nothing of its own, so a copy can be installed over itself.
pub fn check(id: &str, any_major: bool, plain: bool) -> Result<Found> {
    let l = listing()?;
    let mut f = check_listing(&l, id, any_major);
    let repair = |c: &Copy| if plain { repair_for(id, c) } else { None };
    f.copies = copies::plan(copies::of(&l.rows, id), id, f.latest.as_deref().unwrap_or_default(), &repair);
    Ok(f)
}

fn check_listing(l: &Listing, id: &str, any_major: bool) -> Found {
    let mut f = check_in(&l.rows, id, any_major);
    if let Some(w) = source_warning(&l.failed_sources) {
        f.add_warning(w);
    }
    f
}

pub fn check_in(table: &[Package], id: &str, any_major: bool) -> Found {
    // A program can be installed twice under one id (an old 32-bit copy beside a newer
    // 64-bit one): the newest is the one in use. `copies` says the other is there.
    // winget itself takes an id in any case.
    let all: Vec<&Package> = table.iter().filter(|p| p.id.eq_ignore_ascii_case(id)).collect();
    let Some(mut row) = all.first().copied() else { return Found::default() };
    for r in &all {
        if check::newer(&r.version, &row.version) {
            row = r;
        }
    }
    let mut f = Found {
        installed: Some(row.version.clone()),
        latest: Some(if row.available.is_empty() { row.version.clone() } else { row.available.clone() }),
        update: !row.available.is_empty(),
        ..Default::default()
    };
    f.hold_major(any_major);
    f
}

/// Installs or upgrades a package in a step. winget asks for UAC itself when a package installs
/// for the whole machine. `version` (the menu's v key) installs that version with
/// `winget install --force`, as `upgrade` refuses one older than the installed.
pub fn install(id: &str, verb: &str, extra: &[String], version: Option<&str>) -> Result<()> {
    let mut verb = verb.to_string();
    let mut extra: Vec<String> = extra.to_vec();
    if let Some(v) = version {
        verb = "install".into();
        extra = picked_args(&extra, v, || installed_scope(id));
    }
    // No UAC hint here: most winget installs raise none, and the run as administrator below names
    // its own.
    let title = format!("winget {verb} {id}{}", version.map(|v| format!(" {v}")).unwrap_or_default());
    step::step(&title, || {
        let started = Instant::now();
        let _watch = crate::delivery::Watch::start();
        let args = |verb: &str| -> Vec<String> {
            let mut a: Vec<String> = [verb, "--id", id, "--exact", "--silent", "--accept-package-agreements"].map(String::from).to_vec();
            a.extend(COMMON.iter().map(|s| s.to_string()));
            a.extend(extra.iter().cloned());
            a
        };
        let mut used = args(&verb);
        let (mut code, mut out) = run_args(&used)?;
        if code == NOT_FOUND && verb == "upgrade" {
            // `upgrade` can't find some portable installs that `winget list` shows with an
            // update across a major version; `install` finds them and upgrades in place.
            step::show("upgrade can't find the install; trying winget install");
            used = args("install");
            (code, out) = run_args(&used)?;
        }
        let ok = [0, NO_UPGRADE, RESTART];
        if !ok.contains(&code) {
            (code, out) = retry_elevated(winget_error(code, &out, Some(started)), &used, &ok)?;
        }
        clear_cache();
        remove_downloads(id, &sys::temp().join("WinGet"));
        if code == NO_UPGRADE && version.is_none() {
            // Fine only when the check was stale. If winget still lists a newer version, it
            // refused it, often because the installed copy came from another installer type.
            if let Some(p) = table()?.into_iter().find(|p| p.id.eq_ignore_ascii_case(id)).filter(|p| !p.available.is_empty()) {
                bail!("{}", not_applied(&p, &last_line(&out)));
            }
        }
        step::note(if code == RESTART { "installed; restart Windows to finish".to_string() } else { last_line(&out) });
        Ok(())
    })?;
    crate::links::repair();
    if let Some(w) = crate::portable::warning(id) {
        term::say(&format!("  {YELLOW}! {}{RESET}", term::sanitize(&w)));
    }
    Ok(())
}

/// The options of `winget install` that take a value, from its --help.
const VALUE_OPTIONS: [&str; 30] = [
    "-q",
    "--query",
    "-m",
    "--manifest",
    "--id",
    "--name",
    "--moniker",
    "-v",
    "--version",
    "-s",
    "--source",
    "--scope",
    "-a",
    "--architecture",
    "--installer-type",
    "--locale",
    "-o",
    "--log",
    "--custom",
    "--override",
    "-l",
    "--location",
    "--dependency-source",
    "--header",
    "--authentication-mode",
    "--authentication-account",
    "-r",
    "--rename",
    "--output-locale",
    "--proxy",
];

/// A row's `extra` with what an install of the picked `version` adds. winget refuses an option
/// with a value given twice, so a row's own --scope stays and no other is looked up, and its own
/// --version gives way to the picked one.
fn picked_args(extra: &[String], version: &str, scope: impl FnOnce() -> Option<&'static str>) -> Vec<String> {
    let mut args = Vec::new();
    let mut scoped = false;
    let mut rest = extra.iter();
    while let Some(a) = rest.next() {
        let name = a.split('=').next().unwrap_or_default().to_ascii_lowercase();
        // The next word is the option's value, also when it looks like an option (an installer's
        // own argument after --override).
        let value = if !a.contains('=') && VALUE_OPTIONS.contains(&name.as_str()) { rest.next() } else { None };
        if name == "--version" || name == "-v" {
            continue;
        }
        scoped |= name == "--scope";
        args.push(a.clone());
        args.extend(value.cloned());
    }
    args.extend(["--version", version, "--force"].map(String::from));
    // `install` defaults to a per-user install, which puts a second copy beside one made for the
    // whole machine instead of replacing it.
    if !scoped && let Some(s) = scope() {
        args.extend(["--scope", s].map(String::from));
    }
    args
}

/// Whether the install of `id` that update follows (the newest) was made for this user or for
/// the machine, from Windows' lists of installed programs. None when it can't tell.
fn installed_scope(id: &str) -> Option<&'static str> {
    let table = table().ok()?;
    let version = check_in(&table, id, false).installed?;
    let row = table.iter().find(|p| p.id.eq_ignore_ascii_case(id) && p.version == version)?;
    let re = regex::Regex::new(&format!("^{}$", regex::escape(&row.name))).ok()?;
    scope_of(&sys::installed_programs(&re, true, false), &sys::installed_programs(&re, false, true), &version)
}

/// "user" or "machine": the one list that has `version`.
fn scope_of(user: &[sys::Installed], machine: &[sys::Installed], version: &str) -> Option<&'static str> {
    let has = |l: &[sys::Installed]| l.iter().any(|i| i.version == version);
    match (has(user), has(machine)) {
        (true, false) => Some("user"),
        (false, true) => Some("machine"),
        _ => None,
    }
}

fn not_applied(p: &Package, said: &str) -> String {
    format!(
        "winget lists {} but won't install it over {} on this PC: {said} Uninstalling it and installing it again moves it to the package's current installer.",
        p.available, p.version
    )
}

/// Removes the only copy, and waits until it is gone.
pub fn uninstall(id: &str) -> Result<()> {
    uninstall_within(id, SETTLE_LIMIT)?;
    crate::links::repair();
    Ok(())
}

fn uninstall_within(id: &str, limit: Duration) -> Result<()> {
    uninstall_with(id, "", &[])?;
    let started = Instant::now();
    let look = || {
        clear_cache();
        let left = copies::installed(&table()?, id);
        // Not kept while it still has the program, for a menu in another window.
        if !left.is_empty() {
            clear_cache();
        }
        Ok(left)
    };
    let listed = |c: &[Copy]| copies::any_listed(c, &sys::uninstall_entries(true, true));
    let pause = |d: Duration| {
        let end = Instant::now() + d;
        let left = started.elapsed() < limit;
        while left && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(500).min(d));
            step::show("");
        }
        left
    };
    step::step("check that it is gone", || copies::wait_gone(&look, &listed, &pause))
}

/// `winget uninstall` with `which` naming the copies, as winget refuses when there are several.
fn uninstall_with(id: &str, what: &str, which: &[&str]) -> Result<()> {
    step::step(&format!("winget uninstall {id}{what}"), || {
        let started = Instant::now();
        let mut args: Vec<String> = ["uninstall", "--id", id, "--exact", "--silent"].iter().chain(which).map(|s| s.to_string()).collect();
        args.extend(COMMON.iter().map(|s| s.to_string()));
        let (code, mut out) = run_args(&args)?;
        if code != 0 {
            out = retry_elevated(winget_error(code, &out, Some(started)), &args, &[0])?.1;
        }
        clear_cache();
        remove_downloads(id, &sys::temp().join("WinGet"));
        step::note(last_line(&out));
        Ok(())
    })
}

/// Removes copies of `id` as `removal` says; a clean-up then installs version `latest`.
pub fn remove_copies(id: &str, removal: &Removal, latest: &str, plain: bool) -> Result<()> {
    let removed = copies::remove(&ThisPc { id, plain, scope: Default::default(), files: Default::default() }, id, removal, latest);
    crate::links::repair();
    removed
}

struct ThisPc<'a> {
    id: &'a str,
    /// See `check`.
    plain: bool,
    /// The scope to install again with, found while the program is still there.
    scope: std::cell::Cell<Option<&'static str>>,
    /// The files there were before the uninstall.
    files: std::cell::RefCell<Vec<(std::path::PathBuf, u64)>>,
}

fn files_of(copies: &[Copy]) -> Vec<(std::path::PathBuf, u64)> {
    // Copies in one folder are read once.
    let folders: std::collections::BTreeMap<String, &String> =
        copies.iter().filter_map(|c| c.folder.as_ref()).map(|f| (sys::normalize(Path::new(f)), f)).collect();
    folders.values().flat_map(|f| sys::files_under(Path::new(f))).collect()
}

impl copies::Pc for ThisPc<'_> {
    fn copies(&self) -> Result<Vec<Copy>> {
        clear_cache();
        Ok(copies::of(&table()?, self.id))
    }

    fn count(&self) -> Result<usize> {
        clear_cache();
        Ok(table()?.iter().filter(|p| p.id.eq_ignore_ascii_case(self.id)).count())
    }

    fn repair(&self, copy: &Copy) -> Option<Repair> {
        if self.plain { repair_for(self.id, copy) } else { None }
    }

    fn ready(&self, copies: &[Copy], latest: &str) -> Result<()> {
        step::step("check that it can be installed again", || {
            let users: Vec<bool> = copies.iter().filter_map(|c| c.entry.as_ref().map(|e| e.1)).collect();
            let (scope, other) = match users[..] {
                [first, ..] if users.len() == copies.len() && users.iter().all(|u| *u == first) => {
                    if first {
                        ("user", "machine")
                    } else {
                        ("machine", "user")
                    }
                }
                _ => bail!("one copy is for this user and another for the whole PC, so update can't tell which to install again. Nothing was removed"),
            };
            self.scope.set(again(self.id, scope, other, latest, |s| show_installer(self.id, &again_args(s, false)))?);
            *self.files.borrow_mut() = files_of(copies);
            Ok(())
        })
    }

    fn uninstall(&self, version: Option<&str>) -> Result<()> {
        match version {
            Some(v) => uninstall_with(self.id, &format!(" {v}"), &["--version", v]),
            None => uninstall_with(self.id, ", every copy", &["--all-versions"]),
        }
    }

    fn settle(&self, gone: &[Copy]) {
        let _ = step::step("wait for the uninstaller to finish", || {
            let end = Instant::now() + SETTLE_LIMIT;
            let mut last = (Instant::now(), files_of(gone));
            while Instant::now() < end {
                std::thread::sleep(Duration::from_millis(500));
                let files = files_of(gone);
                if last.1 != files {
                    last = (Instant::now(), files);
                }
                let still = last.0.elapsed();
                if still >= SETTLED_LISTED || (still >= SETTLED && !copies::any_listed(gone, &sys::uninstall_entries(true, true))) {
                    break;
                }
            }
            Ok(())
        });
    }

    fn intact(&self, copies: &[Copy]) -> bool {
        *self.files.borrow() == files_of(copies)
    }

    fn install(&self, over: bool) -> Result<()> {
        install(self.id, "install", &again_args(self.scope.get(), over), None)
    }

    fn install_over(&self, repair: &Repair) -> Result<()> {
        install(self.id, "install", &[&repair.args[..], &["--force".to_string()]].concat(), None)
    }

    fn listed(&self, copies: &[Copy]) -> bool {
        copies::any_listed(copies, &sys::uninstall_entries(true, true))
    }

    fn is_in(&self, folder: &str) -> bool {
        // An entry that names no folder can't say it moved, so then the old folder must hold a
        // program: an uninstaller leaves settings and logs, which are none.
        let now = table().ok().and_then(|t| copies::installed(&t, self.id).pop()?.folder);
        match now {
            Some(f) => sys::normalize(Path::new(&f)) == sys::normalize(Path::new(folder)),
            None => sys::files_under(Path::new(folder)).iter().any(|(f, _)| sys::is_program(f)),
        }
    }

    fn shortcuts(&self, folder: &str) -> Vec<String> {
        sys::start_menu_shortcuts(folder)
    }

    fn doomed(&self, folders: &[String]) -> Vec<String> {
        let inside = |f: &str| folders.iter().any(|d| sys::normalize(Path::new(f)).starts_with(&format!("{}\\", sys::normalize(Path::new(d)))));
        let name = |f: &str| crate::term::sanitize(f.rsplit('\\').next().unwrap_or(f));
        let mut found: Vec<String> = sys::deleted_at_restart().iter().filter(|f| inside(f) && Path::new(f).is_file()).map(|f| name(f)).collect();
        found.sort();
        found.dedup();
        found
    }
}

fn again_args(scope: Option<&str>, over: bool) -> Vec<String> {
    let mut args: Vec<String> = scope.map(|s| ["--scope", s].map(String::from).to_vec()).unwrap_or_default();
    if over {
        // Without it, winget leaves a version it still finds listed as it is.
        args.push("--force".into());
    }
    args
}

/// The longest an uninstaller may go on after it returned.
const SETTLE_LIMIT: Duration = Duration::from_secs(120);
/// How long the files must stay as they are to count as finished, once no entry is listed: an
/// NSIS uninstaller goes on in a copy of itself.
const SETTLED: Duration = Duration::from_secs(3);
/// The same while an entry is still listed, which may be the uninstaller's last act.
const SETTLED_LISTED: Duration = Duration::from_secs(20);

/// The repair of an installed copy, when winget has the very setup it came from.
fn repair_for(id: &str, copy: &Copy) -> Option<Repair> {
    let entry = sys::uninstall_entry(&copy.entry.as_ref()?.0)?;
    let arch = sys::architecture(Path::new(copy.folder.as_ref()?))?;
    // Inside an install too: under a limit, so it is captured, not shown, and can't hang it.
    let versions = || tool::with_default_limit(crate::providers::LOOKUP_LIMIT, || versions(id)).unwrap_or_default();
    repair_of(&copy.version, &entry, arch, &versions, &|args| show_installer(id, args))
}

fn repair_of(
    version: &str,
    entry: &sys::UninstallEntry,
    arch: &str,
    versions: &dyn Fn() -> Vec<String>,
    show: &dyn Fn(&[String]) -> Result<Vec<String>>,
) -> Option<Repair> {
    // An MSI that is installed already puts nothing back when it is installed again.
    if entry.msi {
        return None;
    }
    // Inno Setup ends its entries' keys so. No other kind of setup marks its own.
    let kind = if entry.key.to_lowercase().ends_with("_is1") { "inno" } else { "nullsoft" };
    let version = versions().into_iter().find(|v| copies::same_version(v, version))?;
    let scope = if entry.user { "user" } else { "machine" };
    let args = ["--version", &version, "--scope", scope, "--architecture", arch, "--installer-type", kind].map(String::from).to_vec();
    let out: Vec<String> = show(&args).ok()?.iter().map(|l| l.trim().to_string()).collect();
    let same = field(&out, "Installer Type")? == kind && copies::same_version(&field(&out, "Version")?, &version);
    same.then_some(Repair { version, args })
}

/// `winget show` with the installer it would pick, given these arguments.
fn show_installer(id: &str, more: &[String]) -> Result<Vec<String>> {
    let mut args = vec!["show", "--id", id, "--exact"];
    args.extend(more.iter().map(String::as_str));
    args.extend(COMMON);
    // Inside an install step: under a limit, so it is captured, not shown, and can't hang it.
    tool::with_default_limit(crate::providers::LOOKUP_LIMIT, || tool::run("winget", &args))
}

/// The --scope that installs `latest` again as it was, or None for a package that names no scope
/// of its own. Fails when winget would install something else: `show` is `winget show`.
fn again(id: &str, scope: &'static str, other: &str, latest: &str, show: impl Fn(Option<&str>) -> Result<Vec<String>>) -> Result<Option<&'static str>> {
    let mut out = show(Some(scope))?;
    let mut keep = Some(scope);
    if !offers_installer(&out) {
        if offers_installer(&show(Some(other))?) {
            bail!("it is installed for the {scope}, and winget has only an installer for the {other}. Nothing was removed");
        }
        (out, keep) = (show(None)?, None);
        if !offers_installer(&out) {
            bail!("winget has no installer of {id} for this PC, so nothing was removed");
        }
    }
    let offered = field(&out, "Version").unwrap_or_default();
    if !copies::same_version(&offered, latest) {
        bail!("winget would install {offered}, not {latest}, so nothing was removed");
    }
    Ok(keep)
}

/// `winget show` ends well with "No applicable installer found", so only an installer counts.
fn offers_installer(out: &[String]) -> bool {
    out.iter().any(|l| l.trim_start().starts_with("Installer Url:")) || out.iter().any(|l| l.trim_start().starts_with("Store Product Id:"))
}

/// Runs a winget command that installs or uninstalls. The saved list goes first: this program can
/// be closed before the command ends, and the list would then outlive the change.
fn run_args(args: &[String]) -> Result<(i32, Vec<String>)> {
    clear_cache();
    tool::run_code("winget", &args.iter().map(String::as_str).collect::<Vec<_>>())
}

/// When `e` says the installer needs admin rights (MSI error 1730: an install made for all users,
/// which only an administrator can remove), runs the same winget command again as administrator,
/// in a window of its own where winget shows its progress. Any other error, or one while already
/// elevated, comes back as it is.
fn retry_elevated(e: anyhow::Error, args: &[String], ok: &[i32]) -> Result<(i32, Vec<String>)> {
    if !needs_admin(&e.to_string()) || sys::is_elevated() {
        return Err(e);
    }
    // Only the app's own alias: a winget.cmd earlier on PATH must not get the admin prompt. The
    // alias can't be signature-checked (WinVerifyTrust can't open it), so its place is the check.
    let winget = sys::local_app_data().join(r"Microsoft\WindowsApps\winget.exe");
    if !winget.exists() {
        return Err(e);
    }
    step::show("it needs admin rights: running winget as administrator (accept the UAC prompt)");
    let started = Instant::now();
    let quoted: Vec<String> = args.iter().map(|a| sys::quote_arg(a)).collect();
    let code = sys::run_elevated(&winget, &quoted.join(" "))?;
    if ok.contains(&code) {
        return Ok((code, vec!["done as administrator".into()]));
    }
    // Only since the retry began: the first try's error is seconds old, and is not this one's.
    let reason = msi_error(started.elapsed()).map(|h| format!(": {h}")).unwrap_or_default();
    bail!("winget failed as administrator too (code {code}){reason}")
}

pub fn needs_admin(reason: &str) -> bool {
    reason.contains("Error 1730")
}

fn last_line(out: &[String]) -> String {
    let l = out.iter().map(|l| l.rsplit('\r').next().unwrap_or("").trim()).rfind(|l| !l.is_empty()).unwrap_or("");
    l.trim_start_matches(|c: char| !c.is_alphanumeric()).to_string()
}

/// winget leaves each installer it downloads in %TEMP%\WinGet\<id>.<version>, some of them
/// hundreds of MB. After a successful install, every version's folder of the package goes; a failed
/// install never gets here, so its download stays for a look.
pub fn remove_downloads(id: &str, root: &Path) {
    let Ok(dir) = std::fs::read_dir(root) else { return };
    let re = regex::Regex::new(&format!(r"(?i)^{}\.\d", regex::escape(id))).unwrap();
    for e in dir.flatten() {
        if e.path().is_dir() && re.is_match(&e.file_name().to_string_lossy()) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Turns a failed winget run into a short reason. When the installer itself failed, winget
/// prints only its exit code and log path, so the reason comes from the installer's log; the log
/// path shows dimmed under the reason. An MSI that fails (1603 and its kin) says why only in the
/// Application event log, so the reason comes from there, for runs since `started`.
pub fn winget_error(code: i32, out: &[String], started: Option<Instant>) -> anyhow::Error {
    error_from(code, out, started, |l| read_tail(Path::new(l), LOG_TAIL).ok())
}

/// winget_error with the log read by `read_log`, so the fuzz entry reads no file.
pub(crate) fn error_from(code: i32, out: &[String], started: Option<Instant>, read_log: impl Fn(&str) -> Option<Vec<u8>>) -> anyhow::Error {
    let lines: Vec<String> = out.iter().map(|l| l.rsplit('\r').next().unwrap_or("").trim().to_string()).filter(|l| !l.is_empty()).collect();
    if lines.is_empty() {
        return ToolError { exe: "winget".into(), code, output: out.to_vec() }.into();
    }
    // Built per call, not kept: this runs only when an install fails, and kept patterns would
    // hold their memory for the whole run.
    let text = lines.join(" ");
    let failed =
        regex::Regex::new(r"(Installer|Uninstall) failed with exit code: (-?\d+)").unwrap().captures(&text).map(|c| (c[1].to_string(), c[2].to_string()));
    let log = regex::Regex::new(r"Installer log is available at: (\S.*?\.log)").unwrap().captures(&text).map(|c| c[1].to_string());
    let detail: Vec<String> = log.iter().map(|l| format!("installer log: {l}")).collect();
    let msg = match &failed {
        Some((what, ic)) => {
            let mut hint = log.as_deref().and_then(&read_log).and_then(|b| installer_hint(&decode(&b)));
            if hint.is_none() && ic.starts_with("16") {
                hint = started.and_then(|s| msi_error(s.elapsed()));
            }
            let what = if what == "Uninstall" { "removing the installed version failed" } else { "the installer failed" };
            format!("{what} (exit code {ic}){}", hint.map(|h| format!(": {h}")).unwrap_or_default())
        }
        None => format!("winget failed (code {code}): {}", lines.last().unwrap()),
    };
    fail_detail(msg, detail)
}

/// The Windows Installer error in the Application event log from the last `within`: of its
/// newest five events, the one `parse_msi_event` picks. No older: the install before this one
/// logged "Installation completed successfully." moments earlier.
fn msi_error(within: Duration) -> Option<String> {
    let ms = within.as_millis();
    let query = format!("/q:*[System[Provider[@Name='MsiInstaller'] and EventID>=11000 and TimeCreated[timediff(@SystemTime) <= {ms}]]]");
    // Read inside an install step: under a limit, so it is captured, not shown, and can't hang it.
    let wevtutil = sys::system_exe("wevtutil.exe").to_string_lossy().into_owned();
    let out = tool::with_default_limit(crate::providers::LOOKUP_LIMIT, || tool::run(&wevtutil, &["qe", "Application", &query, "/c:5", "/rd:true", "/f:text"]))
        .ok()?;
    parse_msi_event(&out)
}

/// "Error 1730. You must be an Administrator to remove this application." from wevtutil's text
/// form of MsiInstaller events, newest first: the first two sentences after the product name.
/// The newest event's product is the one that failed. Its newest numbered error wins over its
/// newest event, because a failed install ends with "Installation operation failed.", logged
/// after the error that says why.
pub fn parse_msi_event(out: &[String]) -> Option<String> {
    let numbered = regex::Regex::new(r"^Error \d+\.").unwrap();
    let after = |i: usize| out[i + 1..].iter().map(|l| l.trim()).find(|l| !l.is_empty());
    let found: Vec<(&str, &str)> =
        (0..out.len()).filter(|&i| out[i].trim() == "Description:").filter_map(after).map(|d| d.split_once(" -- ").unwrap_or(("", d))).collect();
    let product = found.first()?.0;
    let d = found.iter().find(|(p, d)| *p == product && numbered.is_match(d)).unwrap_or(&found[0]).1;
    let two: Vec<&str> = d.splitn(3, ". ").take(2).collect();
    let s = two.join(". ");
    Some(if s.ends_with('.') { s } else { format!("{s}.") })
}

/// Installer logs are UTF-16 or UTF-8.
/// The most of an installer's log read for its reason, from the end, where the reason is: the
/// log's path comes from winget's output, and a log can be any size.
const LOG_TAIL: u64 = 4 << 20;

/// The last `cap` bytes of a file, behind its byte order mark when it has one, cut on a whole
/// UTF-16 unit, so `decode` reads the tail as it would the whole file.
fn read_tail(path: &Path, cap: u64) -> std::io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    let mut bom = [0u8; 2];
    let has_bom = len >= 2 && f.read_exact(&mut bom).is_ok() && bom == [0xFF, 0xFE];
    let skip = len.saturating_sub(cap).max(if has_bom { 2 } else { 0 });
    let skip = if has_bom { skip + (skip % 2) } else { skip };
    f.seek(SeekFrom::Start(skip))?;
    let mut b = if has_bom { bom.to_vec() } else { Vec::new() };
    f.take(cap).read_to_end(&mut b)?;
    Ok(b)
}

pub(crate) fn decode(b: &[u8]) -> Vec<String> {
    let s = if b.len() >= 2 && b[0] == 0xFF && b[1] == 0xFE {
        String::from_utf16_lossy(&b[2..].chunks(2).map(|c| u16::from_le_bytes([c[0], *c.get(1).unwrap_or(&0)])).collect::<Vec<_>>())
    } else {
        String::from_utf8_lossy(b).into_owned()
    };
    s.lines().map(str::to_string).collect()
}

/// The reason in an installer's log, or None. Inno Setup installers (Git and many others) log
/// the message box they would have shown, then cancel, when run silently. Lines naming a process
/// by PID are counted per program ("12 helper.exe"), and the "cancel to abandon" line is dropped.
pub fn installer_hint(log: &[String]) -> Option<String> {
    let i = log.iter().rposition(|l| l.contains("suppressed message box"))?;
    // Built per call, not kept, like winget_error's: only a failed install gets here.
    let date = regex::Regex::new(r"^\d{4}-\d\d-\d\d ").unwrap();
    let pid = regex::Regex::new(r"^(\S+) \(PID \d+\)$").unwrap();
    let mut parts: Vec<String> = Vec::new();
    let mut procs: Vec<(String, usize)> = Vec::new();
    let flush = |procs: &mut Vec<(String, usize)>, parts: &mut Vec<String>| {
        if !procs.is_empty() {
            parts.push(procs.iter().map(|(n, c)| format!("{c} {n}")).collect::<Vec<_>>().join(", ") + ".");
            procs.clear();
        }
    };
    for l in &log[i + 1..] {
        if date.is_match(l) {
            break;
        }
        let l = l.trim();
        if l.is_empty() || l.starts_with("Alternatively, cancel") {
            continue;
        }
        if let Some(c) = pid.captures(l) {
            match procs.iter_mut().find(|(n, _)| n == &c[1]) {
                Some(p) => p.1 += 1,
                None => procs.push((c[1].to_string(), 1)),
            }
            continue;
        }
        flush(&mut procs, &mut parts);
        parts.push(l.to_string());
    }
    flush(&mut procs, &mut parts);
    Some(parts.join(" "))
}

fn show(id: &str, versions: bool) -> Result<Vec<String>> {
    let mut args = vec!["show", "--id", id, "--exact"];
    if versions {
        args.push("--versions");
    }
    args.extend(COMMON);
    tool::run("winget", &args)
}

pub(crate) fn field(out: &[String], name: &str) -> Option<String> {
    // "<name>:" then white space and a value, as `^name:\s*(\S.*)$` reads it.
    out.iter().find_map(|l| {
        let v = l.trim_end().strip_prefix(name)?.strip_prefix(':')?.trim_start();
        (!v.is_empty()).then(|| v.to_string())
    })
}

/// The version `winget show` offers, and the warning when a source failed.
pub fn shown_version(id: &str) -> Result<(String, Option<String>)> {
    let out = show(id, false)?;
    let v = field(&out, "Version").ok_or_else(|| anyhow!("winget show printed no version for {id}"))?;
    Ok((v, source_warning(&failed_sources(&out))))
}

/// The release notes of the version winget offers. Some manifests carry an older version's
/// notes URL (Graphviz 16 pointed at 14's); then the release list it belongs to is opened
/// instead, or the homepage when the URL isn't a GitHub or GitLab release.
pub fn notes_url(id: &str) -> Result<Option<String>> {
    let out = show(id, false)?;
    let v = field(&out, "Version").unwrap_or_default();
    Ok(pick_notes_url(&v, field(&out, "Release Notes Url").as_deref(), field(&out, "Homepage").as_deref()))
}

pub fn pick_notes_url(version: &str, notes: Option<&str>, homepage: Option<&str>) -> Option<String> {
    let Some(notes) = notes else { return homepage.map(str::to_string) };
    if url_names_version(notes, version) {
        return Some(notes.into());
    }
    // One each, so the GitLab pattern is built only when the GitHub one misses.
    static TAG: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^(.*/releases)/tag/[^/]+$").unwrap());
    static GITLAB: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^(.*/-/releases)/[^/]+$").unwrap());
    for re in [&TAG, &GITLAB] {
        if let Some(c) = re.captures(notes) {
            return Some(c[1].to_string());
        }
    }
    Some(homepage.unwrap_or(notes).to_string())
}

/// Whether `url` names `version`: any "-" part of it, or that part's first three numbers
/// ("23.1.8-20261215" is in ".../tag/20261215"; "2.56.1.2" is in ".../tag/v2.56.1.windows.2").
pub fn url_names_version(url: &str, version: &str) -> bool {
    version.split('-').filter(|p| !p.is_empty()).any(|part| {
        let three = part.split('.').take(3).collect::<Vec<_>>().join(".");
        url.contains(part) || (three.contains('.') && url.contains(&three))
    })
}

/// Every version winget knows of the package, newest first.
pub fn versions(id: &str) -> Result<Vec<String>> {
    parse_versions(&show(id, true)?).ok_or_else(|| anyhow!("winget printed no version list for {id}"))
}

pub fn parse_versions(out: &[String]) -> Option<Vec<String>> {
    static DASH: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^-{3,}\s*$").unwrap());
    let dash = &*DASH;
    let i = out.iter().position(|l| dash.is_match(l.rsplit('\r').next().unwrap_or("")))?;
    Some(out[i + 1..].iter().map(|l| crate::term::sanitize(l.trim())).filter(|l| !l.is_empty()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(s: &str) -> Vec<String> {
        s.lines().map(str::to_string).collect()
    }

    const LIST: &str = "   - \r   \\ \rName                 Id                    Version   Available Source
------------------------------------------------------------------------------
acme                 acme.tool             1.8.1     1.8.2     winget
Fabrikam 3.0.2       Fabrikam.Studio       3.0.2               winget
Fabrikam 3.7.8       Fabrikam.Studio       3.7.8     4.0.2     winget
Some ARP thing       ARP-Machine-X64-x     Unknown
";

    #[test]
    fn cached_rows_are_sanitized_on_read() {
        let f = std::env::temp_dir().join(format!("update-winget-cache-{}.json", std::process::id()));
        let row = Package { id: "a.b\u{1b}]0;x\u{7}".into(), version: "1\u{202e}2".into(), name: "n".into(), ..Default::default() };
        crate::state::write_json(&f, &Listing { rows: vec![row], failed_sources: vec!["w\u{1b}[2J".into()] }).unwrap();
        let l = cached(&f).unwrap();
        let _ = std::fs::remove_file(&f);
        assert_eq!((l.rows[0].id.as_str(), l.rows[0].version.as_str()), ("a.b]0;x", "12"));
        assert_eq!(l.failed_sources, ["w"]);
    }

    #[test]
    fn every_row_warns_when_a_source_failed() {
        let table =
            lines("Name   Id      Version Available Source\n------------------------------------\nacme   acme.x  1.0     1.1       winget\nhand   hand.z  3.0");
        assert_eq!(failed_sources(&table), Vec::<String>::new());
        let fresh = Listing { rows: parse_list(&table), failed_sources: vec![] };
        assert_eq!(check_listing(&fresh, "acme.x", false).warning, None);
        let mut out = lines(
            "Failed when searching source; results will not be included: msstore\nFailed in attempting to update the source: winget\nFailed when searching source; results will not be included: winget",
        );
        out.extend(table.clone());
        let failed = failed_sources(&out);
        assert_eq!(failed, ["msstore", "winget"], "each source once");
        let l = Listing { rows: parse_list(&table), failed_sources: failed[..1].to_vec() };
        for id in ["acme.x", "hand.z", "9WZDNCRFJ3TJ"] {
            assert_eq!(
                check_listing(&l, id, false).warning.as_deref(),
                Some("winget couldn't reach its msstore source, so a newer version may be missing"),
                "{id}"
            );
        }
        assert!(source_warning(&failed).unwrap().contains("its msstore, winget sources"));
        assert_eq!(failed_sources(&lines("Failed in attempting to update the source: winget")), ["winget"], "a refresh failure alone");
    }

    #[test]
    fn a_field_is_the_text_after_its_name_and_colon() {
        let out = lines("Version: 1.2.3 \nHomepage:\nRelease Notes Url:   https://x/y\nVersionX: 9");
        assert_eq!(field(&out, "Version").as_deref(), Some("1.2.3"));
        assert_eq!(field(&out, "Homepage"), None);
        assert_eq!(field(&out, "Release Notes Url").as_deref(), Some("https://x/y"));
        assert_eq!(field(&out, "Release"), None);
    }

    #[test]
    fn the_list_table_parses_by_its_header() {
        let rows = parse_list(&lines(LIST));
        assert_eq!(
            rows[0],
            Package { id: "acme.tool".into(), version: "1.8.1".into(), available: "1.8.2".into(), name: "acme".into(), source: "winget".into() }
        );
        assert_eq!((rows[3].name.as_str(), rows[3].source.as_str()), ("Some ARP thing", ""));
        assert_eq!(rows[1].available, "");
        assert_eq!(rows[3].version, "Unknown");
    }

    #[test]
    fn a_search_table_parses_without_its_match_column() {
        // As `winget search --query bitwarden --source winget` printed it.
        let rows = parse_search(&lines(include_str!("../tests/fixtures/winget-search.txt")));
        let ids: Vec<&str> = rows.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["Bitwarden.Bitwarden", "Bitwarden.BWS", "Bitwarden.CLI", "Bitwarden.DirectoryConnector", "Bitwarden.DirectoryConnector.CLI"]);
        // The second row matched by a tag, which is no part of its version.
        let bws = Package {
            id: "Bitwarden.BWS".into(),
            version: "2.1.0".into(),
            available: String::new(),
            name: "Bitwarden Secrets Manager CLI".into(),
            source: "winget".into(),
        };
        assert_eq!(rows[1], bws);
        assert_eq!((rows[4].name.as_str(), rows[4].version.as_str()), ("Bitwarden Directory Connector (CLI)", "2026.11.0"));
        assert!(parse_search(&lines("No package found matching input criteria.")).is_empty());
        // Nothing found is no error; a table that can't be read is, and so is any other code.
        assert_eq!(searched(NOT_FOUND, lines("No package found matching input criteria.")).unwrap(), (vec![], false));
        let found = include_str!("../tests/fixtures/winget-search.txt");
        let (rows, failed) = searched(0, lines(found)).unwrap();
        assert_eq!((rows.len(), failed), (5, false));
        // A source winget couldn't refresh answers from its saved index, with or without rows.
        let stale = "Failed in attempting to update the source: winget";
        let (rows, failed) = searched(0, lines(&format!("{stale}\n{found}"))).unwrap();
        assert_eq!((rows.len(), failed), (5, true));
        assert_eq!(searched(NOT_FOUND, lines(&format!("{stale}\nNo package found matching input criteria."))).unwrap(), (vec![], true));
        assert_eq!(searched(0, lines("Nome  ID  Versione")).unwrap_err().to_string(), "winget search printed no table");
        assert!(searched(1, lines("An unexpected error occurred")).is_err());
    }

    /// Search tables built from a seed, laid out as winget lays them out (padded by console
    /// columns, with or without the Match and Source columns, behind a spinner or not): each
    /// parses to the rows it was built from.
    #[test]
    fn search_tables_from_a_seed_parse_to_their_rows() {
        let names = ["Bitwarden", "Bitwarden Directory Connector (CLI)", "鬼谷八荒 Tale", "a", "Übersicht – tool", "jq", "Tag: not a match", "Version 2"];
        // A line with no id is no package (a note winget prints under the table), and is left out.
        let ids = ["Bitwarden.Bitwarden", "Bitwarden.DirectoryConnector.CLI", "jqlang.jq", "X.Y", "9PJSDV0VPK04", "Match.Source", ""];
        let versions = ["2026.11.2", "1.0", "Unknown", "< 3.21", "1.7.1-beta", "2.1.0", "10.0.26100.9626 (WinBuild.160101.0800)"];
        let matched = ["", "", "Tag: bitwarden", "Moniker: jq", "Command: bw", "Tag: 鬼谷"];
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let pad = |s: &str, w: usize| format!("{s}{}", " ".repeat(w - crate::term::cols(s)));
        for case in 0..2000 {
            let (with_match, with_source, spinner, trimmed) = (next(2) == 0, next(2) == 0, next(2) == 0, next(2) == 0);
            let built: Vec<[&str; 5]> = (0..next(7))
                .map(|_| {
                    let m = if with_match { matched[next(matched.len())] } else { "" };
                    [names[next(names.len())], ids[next(ids.len())], versions[next(versions.len())], m, ["winget", "msstore"][next(2)]]
                })
                .collect();
            let heads = ["Name", "Id", "Version", "Match", "Source"];
            // A column is as wide as its widest cell, and a space.
            let w: Vec<usize> = (0..5).map(|i| built.iter().map(|r| r[i]).chain([heads[i]]).map(crate::term::cols).max().unwrap() + 1 + next(3)).collect();
            let shown = |i: usize| i < 3 || (i == 3 && with_match) || (i == 4 && with_source);
            let line = |cells: &[&str; 5]| (0..5).filter(|&i| shown(i)).map(|i| pad(cells[i], w[i])).collect::<String>();
            let mut table = vec![format!("{}{}", if spinner { "   - \r   \\ \r   | \r" } else { "" }, line(&heads)), "-".repeat(w.iter().sum())];
            table.extend(built.iter().map(|r| if trimmed { line(r).trim_end().to_string() } else { line(r) }));
            let want: Vec<Package> = built
                .iter()
                .filter(|r| !r[1].is_empty())
                .map(|r| Package { name: r[0].into(), id: r[1].into(), version: r[2].into(), available: String::new(), source: "winget".into() })
                .collect();
            assert_eq!(parse_search(&table), want, "case {case}: {table:#?}");
        }
    }

    #[test]
    fn a_row_with_a_wide_name_parses_by_columns() {
        // As winget prints it: padded by console columns, so the four wide characters take eight.
        let head = format!("{:<20}{:<34}{:<10}Source", "Name", "Id", "Version");
        let wide = format!("鬼谷八荒 Tale{}{:<34}1.0", " ".repeat(20 - 13), "Steam App 1468810");
        let plain = format!("{:<20}{:<34}{:<10}winget", "Plain name", "Acme.Plain", "2.0");
        let table = format!("{head}\n{}\n{wide}\n{plain}\n", "-".repeat(70));
        let rows = parse_list(&lines(&table));
        assert_eq!((rows[0].name.as_str(), rows[0].id.as_str(), rows[0].version.as_str()), ("鬼谷八荒 Tale", "Steam App 1468810", "1.0"));
        assert_eq!((rows[1].id.as_str(), rows[1].source.as_str()), ("Acme.Plain", "winget"));
    }

    #[test]
    fn a_picked_version_gives_winget_no_option_twice() {
        let args = |extra: &[&str]| picked_args(&extra.iter().map(|s| s.to_string()).collect::<Vec<_>>(), "2.0", || Some("machine")).join(" ");
        assert_eq!(args(&[]), "--version 2.0 --force --scope machine");
        assert_eq!(args(&["--scope", "user"]), "--scope user --version 2.0 --force");
        assert_eq!(args(&["--SCOPE=user"]), "--SCOPE=user --version 2.0 --force");
        // A flag may be there twice: winget takes that.
        assert_eq!(args(&["--version", "1.0", "--force"]), "--force --version 2.0 --force --scope machine");
        // The word after an option that takes a value is that value, whatever it looks like.
        assert_eq!(args(&["--override", "--version=3"]), "--override --version=3 --version 2.0 --force --scope machine");
        assert_eq!(args(&["--custom", "--scope=user"]), "--custom --scope=user --version 2.0 --force --scope machine");
        assert_eq!(args(&["--custom", "-v", "--scope", "user"]), "--custom -v --scope user --version 2.0 --force");
        assert_eq!(args(&["--custom=-v", "--scope", "user"]), "--custom=-v --scope user --version 2.0 --force");
        assert_eq!(args(&["--silent", "--version", "1.0"]), "--silent --version 2.0 --force --scope machine");
        assert_eq!(args(&["--version"]), "--version 2.0 --force --scope machine");
        assert_eq!(args(&["-v=1.0", "--architecture", "x64"]), "--architecture x64 --version 2.0 --force --scope machine");
    }

    #[test]
    fn a_picked_version_keeps_the_scope_of_the_install_it_replaces() {
        let at = |v: &str| vec![sys::Installed { name: "Obsidian".into(), version: v.into() }];
        assert_eq!(scope_of(&[], &at("1.15.1"), "1.15.1"), Some("machine"));
        assert_eq!(scope_of(&at("1.15.1"), &[], "1.15.1"), Some("user"));
        // The newest is per-machine, an older copy per-user: the newest decides.
        assert_eq!(scope_of(&at("1.14.5"), &at("1.15.1"), "1.15.1"), Some("machine"));
        assert_eq!(scope_of(&at("1.15.1"), &at("1.15.1"), "1.15.1"), None, "both: let winget pick");
        assert_eq!(scope_of(&[], &[], "1.15.1"), None);
    }

    #[test]
    fn an_installer_counts_only_when_winget_names_one() {
        assert!(offers_installer(&lines("Installer:\n  Installer Type: wix\n  Installer Url: https://x/y.msi")));
        // As `winget show --scope user` printed it for a machine-wide package, with exit code 0.
        assert!(!offers_installer(&lines("Installer:\n  No applicable installer found; see logs for more details.")));
    }

    #[test]
    fn a_clean_up_installs_the_version_and_the_scope_there_were_or_nothing() {
        let yes = |v: &str| lines(&format!("Found x [x.x]\nVersion: {v}\nInstaller:\n  Installer Url: https://x/y"));
        let no = || lines("Version: 1.0\nInstaller:\n  No applicable installer found; see logs for more details.");
        let ask = |latest: &str, fits: &[Option<&str>]| again("x.x", "machine", "user", latest, |s| Ok(if fits.contains(&s) { yes("1.0") } else { no() }));
        assert_eq!(ask("1.0.0.0", &[Some("machine"), None]).unwrap(), Some("machine"));
        assert_eq!(ask("1.0", &[None]).unwrap(), None, "the package names no scope");
        assert_eq!(again_args(Some("machine"), true), ["--scope", "machine", "--force"]);
        assert!(again_args(None, false).is_empty());
        let e = |r: Result<Option<&'static str>>| r.unwrap_err().to_string();
        assert!(e(ask("1.0", &[Some("user"), None])).contains("only an installer for the user"));
        assert!(e(ask("1.0", &[])).contains("no installer"));
        // A newer version from the vendor would come back as winget's older one.
        assert!(e(ask("2.0", &[Some("machine")])).contains("would install 1.0, not 2.0"));
    }

    #[test]
    fn two_installs_follow_the_newest() {
        let f = check_in(&parse_list(&lines(LIST)), "Fabrikam.Studio", false);
        assert_eq!(f.installed.as_deref(), Some("3.7.8"));
        assert!(f.update && f.skip_select);
        // The older copy is `copies`' to tell, not the version's warning.
        let w = f.warning.unwrap();
        assert!(w.contains("major version 3 → 4") && !w.contains("3.0.2"), "{w}");
        let one = check_in(&parse_list(&lines(LIST)), "acme.tool", false);
        assert!(one.update && !one.skip_select && one.warning.is_none());
        assert!(check_in(&[], "x", false).installed.is_none());
    }

    #[test]
    fn an_id_matches_in_any_case() {
        let f = check_in(&parse_list(&lines(LIST)), "ACME.Tool", false);
        assert!(f.installed.is_some() && f.update);
    }

    #[test]
    fn a_copy_is_repaired_only_with_the_setup_it_came_from() {
        let entry = |key: &str, msi: bool, user: bool| sys::UninstallEntry {
            key: key.into(),
            place: String::new(),
            user,
            name: "Tool".into(),
            version: "3.7.8".into(),
            folder: None,
            msi,
        };
        let of = |e: &sys::UninstallEntry, has: &str, shown: &str| {
            let show = |args: &[String]| {
                assert!(args.contains(&"x64".to_string()));
                Ok(lines(shown))
            };
            repair_of("3.7.8", e, "x64", &|| vec!["4.0".into(), has.to_string()], &show)
        };
        let shown = |kind: &str| format!("Found Tool [a.b]\nVersion: 3.7.8\nInstaller:\n  Installer Type: {kind}\n  Installer Url: https://a.b/c.exe\n");
        let inno = entry("Tool_is1", false, false);
        let r = of(&inno, "3.7.8.0", &shown("inno")).unwrap();
        assert_eq!(r.version, "3.7.8.0");
        assert_eq!(r.args, ["--version", "3.7.8.0", "--scope", "machine", "--architecture", "x64", "--installer-type", "inno"]);
        let r = of(&entry("Tool", false, true), "3.7.8", &shown("nullsoft")).unwrap();
        assert_eq!(r.args[2..], ["--scope", "user", "--architecture", "x64", "--installer-type", "nullsoft"]);
        // An MSI; a version winget no longer has; another kind; and no installer like it.
        assert_eq!(of(&entry("{23170F69}", true, false), "3.7.8", &shown("nullsoft")), None);
        assert_eq!(of(&inno, "3.7.9", &shown("inno")), None);
        assert_eq!(of(&inno, "3.7.8", &shown("wix")), None);
        assert_eq!(of(&entry("7-Zip", false, false), "3.7.8", &shown("wix")), None);
        assert_eq!(of(&inno, "3.7.8", "Version: 3.7.8\nInstaller:\n  No applicable installer found\n"), None);
    }

    #[test]
    fn versions_come_after_the_dashes() {
        let out = lines("Found acme [acme.tool]\nVersion\n-------\n1.8.2\n1.8.1\n\n");
        assert_eq!(parse_versions(&out).unwrap(), ["1.8.2", "1.8.1"]);
        let out = lines("Version\n-------\n1.8.2\u{1b}]0;title\u{7}\n");
        assert_eq!(parse_versions(&out).unwrap(), ["1.8.2]0;title"]);
        assert!(parse_versions(&lines("No package found")).is_none());
    }

    #[test]
    fn notes_url_falls_back_to_the_release_list() {
        let gh = "https://github.com/x/y/releases/tag/14.0.0";
        assert_eq!(pick_notes_url("16.1", Some(gh), Some("https://h")).unwrap(), "https://github.com/x/y/releases");
        assert_eq!(pick_notes_url("23.1.8-20261215", Some("https://g/releases/tag/20261215"), None).unwrap(), "https://g/releases/tag/20261215");
        assert_eq!(pick_notes_url("2.56.1.2", Some("https://g/tag/v2.56.1.build.2"), None).unwrap(), "https://g/tag/v2.56.1.build.2");
        assert_eq!(pick_notes_url("1", None, Some("https://h")).unwrap(), "https://h");
        assert_eq!(pick_notes_url("2", Some("https://n/1"), Some("https://h")).unwrap(), "https://h");
    }

    #[test]
    fn installer_hint_counts_processes() {
        let log = lines(
            "2026-01-01 10:00:00.000   Defaulting to Yes for suppressed message box (Yes/No):
Setup has detected that the following applications are running:
helper.exe (PID 1)
helper.exe (PID 2)
agent.exe (PID 3)
Alternatively, cancel to abandon.
2026-01-01 10:00:01.000   Log closed.",
        );
        assert_eq!(installer_hint(&log).unwrap(), "Setup has detected that the following applications are running: 2 helper.exe, 1 agent.exe.");
    }

    #[test]
    fn a_long_log_is_read_from_its_end_in_either_encoding() {
        let dir = crate::sys::new_temp_dir("log-tail").unwrap();
        let text = format!("{}\nlast line\n", "x".repeat(999));
        let utf8 = dir.join("a.log");
        std::fs::write(&utf8, &text).unwrap();
        assert_eq!(decode(&read_tail(&utf8, 11).unwrap()), ["", "last line"]);
        let utf16 = dir.join("b.log");
        let mut b = vec![0xFF, 0xFE];
        b.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        std::fs::write(&utf16, &b).unwrap();
        // An odd cap still lands on a whole character: 10 of them.
        assert_eq!(decode(&read_tail(&utf16, 21).unwrap()), ["last line"]);
        assert_eq!(decode(&read_tail(&utf16, 1 << 20).unwrap()).last().unwrap(), "last line");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_installer_names_its_log() {
        let e = winget_error(-1, &lines("Installer failed with exit code: 5\nInstaller log is available at: C:\\nope\\x.log"), None);
        assert_eq!(e.to_string(), "the installer failed (exit code 5)");
        let d = e.downcast_ref::<crate::step::Detailed>().unwrap();
        assert_eq!(d.detail, ["installer log: C:\\nope\\x.log"]);
        let e = winget_error(-1978335184, &lines("Uninstall failed with exit code: 1603"), None);
        assert_eq!(e.to_string(), "removing the installed version failed (exit code 1603)");
    }

    #[test]
    fn an_msi_event_gives_the_reason() {
        let ev = lines(
            "Event[0]\n  Source: MsiInstaller\n  Event ID: 11730\n  Description: \nProduct: Fabrikam Server 8.0.4 (64 bit) -- Error 1730. You must be an Administrator to remove this application. To remove this application, you can log on as an Administrator. ",
        );
        assert_eq!(parse_msi_event(&ev).unwrap(), "Error 1730. You must be an Administrator to remove this application.");
        assert_eq!(parse_msi_event(&lines("No events")), None);
        // A failed install's last event is a summary: the numbered error before it says why.
        let summary = "Event[0]\n  Event ID: 11708\n  Description: \nProduct: Fabrikam Server -- Installation operation failed. \n\n";
        let two = lines(&format!(
            "{summary}Event[1]\n  Event ID: 11730\n  Description: \nProduct: Fabrikam Server -- Error 1730. You must be an Administrator to remove this application. To remove it, log on."
        ));
        assert_eq!(parse_msi_event(&two).unwrap(), "Error 1730. You must be an Administrator to remove this application.");
        assert!(needs_admin(&parse_msi_event(&two).unwrap()));
        assert_eq!(parse_msi_event(&lines(summary)).unwrap(), "Installation operation failed.");
        // Another product's error, from an install just before, is not this one's reason.
        let other = lines(&format!(
            "{summary}Event[1]\n  Event ID: 11730\n  Description: \nProduct: Contoso Tool -- Error 1730. You must be an Administrator to remove this application."
        ));
        assert_eq!(parse_msi_event(&other).unwrap(), "Installation operation failed.");
    }

    #[test]
    fn downloads_of_the_package_go() {
        let root = std::env::temp_dir().join(format!("update-test-wg-{}", std::process::id()));
        for d in ["acme.tool.1.8.2", "acme.tool.1.8.1", "acme.toolx.1.0", "other.1.0"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        // winget's id is case-blind, and the folder can use another case than the list.
        remove_downloads("ACME.Tool", &root);
        let mut left: Vec<String> = std::fs::read_dir(&root).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["acme.toolx.1.0", "other.1.0"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_saved_list_goes_before_winget_changes_anything() {
        // Held by the tests that use the file.
        let _steps = step::test_lock();
        let saved = crate::state::winget_list();
        std::fs::create_dir_all(saved.parent().unwrap()).unwrap();
        crate::state::write_json(&saved, &Listing::default()).unwrap();
        // It changes nothing, and a PC without winget fails it after the list went.
        let _ = run_args(&["--version".to_string()]);
        assert!(!saved.exists());
    }

    /// A program in this user's list, whose uninstaller returns at once and then runs `later`.
    struct Pretend {
        key: String,
        place: String,
    }
    impl Pretend {
        fn new(name: &str, later: &str) -> Pretend {
            let key = format!("update-test-{name}-{}", std::process::id());
            let place = format!(r"{}\{key}", sys::UNINSTALL);
            let (k, _) = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).create_subkey(&place).unwrap();
            let p = Pretend { key, place };
            let later = later.replace("KEY", &format!(r"HKCU:\{}", p.place));
            let quiet = format!("cmd.exe /c start /min powershell.exe -NoProfile -WindowStyle Hidden -Command {later}");
            for (name, value) in [("DisplayName", p.key.as_str()), ("DisplayVersion", "1.0"), ("UninstallString", &quiet), ("QuietUninstallString", &quiet)] {
                k.set_value(name, &value).unwrap();
            }
            clear_cache();
            p
        }
        fn listed(&self) -> Option<String> {
            table().unwrap().into_iter().find(|p| p.name == self.key).map(|p| p.id)
        }
    }
    impl Drop for Pretend {
        fn drop(&mut self) {
            let _ = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).delete_subkey_all(&self.place);
            clear_cache();
        }
    }

    #[test]
    #[ignore = "adds pretend programs to Windows' list and uninstalls them with winget"]
    fn an_uninstaller_that_goes_on_after_it_returned_is_waited_for() {
        let _steps = step::test_lock();
        let p = Pretend::new("slow", "Start-Sleep 6; Remove-Item 'KEY'");
        uninstall(&p.listed().unwrap()).unwrap();
        assert!(crate::state::winget_list().exists(), "the next check reads this list");
        assert_eq!(p.listed(), None);
        // One that never removes its entry: the list that still has it isn't kept.
        let p = Pretend::new("stuck", "exit");
        let e = uninstall_within(&p.listed().unwrap(), Duration::from_secs(3)).unwrap_err().to_string();
        assert!(e.contains("still listed"), "{e}");
        assert!(!crate::state::winget_list().exists());
    }
}
