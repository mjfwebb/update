//! Providers: one per row of the menu, read from providers.toml. Each entry names a kind, built
//! into this program, and the kind's settings (a winget id, an npm package, ...).

mod choco;
// Pretend rows for the tests; a release build doesn't know the kind.
#[cfg(debug_assertions)]
pub(crate) mod fake;
#[doc(hidden)]
pub mod fuzz;
mod gh_extensions;
mod installers;
mod keep_line;
pub(crate) mod npm;
mod pnpm;
mod python;
mod rustup;
mod scoop;
pub mod self_update;
mod tools;
mod wingets;
mod zip;

use crate::check::{Check, Found};
use crate::{step, tool};
use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct Meta {
    pub name: String,
    pub title: String,
    pub source: Option<String>,
    pub steps: Option<String>,
    /// The other rows of the list for the same package.
    pub twins: Vec<String>,
}

pub trait Provider: Send + Sync {
    fn meta(&self) -> &Meta;
    /// Finds the installed and latest versions. Runs in a thread of its own.
    fn check(&self) -> Result<Found>;
    /// Does the update in steps (`step::step`).
    fn install(&self, c: &Check) -> Result<()>;
    fn has_notes(&self) -> bool {
        false
    }
    /// The release notes of `c.latest`, or the release list; the menu's o key opens it.
    fn notes_url(&self, _c: &Check) -> Result<Option<String>> {
        Ok(None)
    }
    fn has_versions(&self) -> bool {
        false
    }
    /// Every version that can be installed, newest first; the menu's v key lists them, and the
    /// one picked reaches install as `c.version`.
    fn versions(&self) -> Result<Vec<String>> {
        bail!("{} can't pick a version", self.meta().name)
    }
    fn has_uninstall(&self) -> bool {
        false
    }
    /// Removes the program in steps; the menu's u key runs it after a y.
    fn uninstall(&self, _c: &Check) -> Result<()> {
        bail!("{} has no uninstall", self.meta().name)
    }
}

pub type P = Arc<dyn Provider>;

/// The longest one program of a check may run: a hung tool fails its row instead of holding up
/// the menu.
pub const CHECK_LIMIT: std::time::Duration = std::time::Duration::from_secs(180);

/// Runs a provider's check; an error or a panic becomes the row's error.
pub fn run_check(p: &dyn Provider) -> Check {
    let m = p.meta();
    let mut c =
        Check { name: m.name.clone(), title: Some(m.title.clone()), source: m.source.clone(), steps: m.steps.clone(), select: true, ..Default::default() };
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::tool::with_limit(CHECK_LIMIT, || p.check()))) {
        Ok(Ok(mut f)) => {
            if !m.twins.is_empty() {
                f.add_warning(format!("the same program as the row {}, which installs it with its own settings; keep one", m.twins.join(", ")));
            }
            // Text from tools and web pages, shown in the menu and the run.
            let clean = |s: Option<String>| s.map(|s| crate::term::sanitize(&s)).filter(|s| !s.is_empty());
            c.installed = clean(f.installed);
            c.latest = clean(f.latest);
            // Not installed is never an update, whatever a kind says: `a` skips it, and
            // `update <name> --force` installs it.
            c.update = f.update && c.installed.is_some();
            c.warning = clean(f.warning);
            c.detail = clean(f.detail);
            c.select = !f.skip_select;
            c.counts = f.counts;
            c.copies = f.copies.map(crate::copies::Copies::sanitized);
            c.data = f.data;
        }
        Ok(Err(e)) => c.error = Some(crate::step::reason(&e)),
        Err(p) => c.error = Some(format!("the check crashed: {}", crate::step::panic_text(p.as_ref()))),
    }
    c
}

/// Runs every check in a thread of its own; returns them in the providers' order.
pub fn run_checks(ps: &[P]) -> Vec<Check> {
    crate::tool::refresh_path();
    std::thread::scope(|s| {
        let hs: Vec<_> = ps.iter().map(|p| s.spawn(move || run_check(p.as_ref()))).collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    })
}

// --- providers.toml -----------------------------------------------------------------------------

/// One `[[provider]]`. Which fields each kind reads is `kind_reads`; providers.example.toml's
/// header documents them.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub name: String,
    pub title: Option<String>,
    pub kind: String,
    pub source: Option<String>,
    pub steps: Option<String>,
    pub id: Option<String>,
    #[serde(default)]
    pub any_major: bool,
    pub verb: Option<String>,
    #[serde(default)]
    pub extra: Vec<String>,
    pub registry_name: Option<String>,
    pub notes: Option<bool>,
    pub versions: Option<bool>,
    pub uninstall: Option<bool>,
    pub copies: Option<String>,
    #[serde(default)]
    pub close_processes: Vec<String>,
    pub close_folder: Option<String>,
    pub close_label: Option<String>,
    #[serde(default)]
    pub ids: Vec<String>,
    #[serde(default)]
    pub id_patterns: Vec<String>,
    pub package: Option<String>,
    pub uninstall_note: Option<String>,
    pub notes_url: Option<String>,
    pub url: Option<String>,
    pub dir: Option<String>,
    pub task: Option<String>,
    pub page: Option<String>,
    pub repo: Option<String>,
    pub asset: Option<String>,
    pub signer: Option<String>,
    pub exe: Option<String>,
    pub keep_line_in: Option<String>,
    pub keep_line: Option<String>,
    pub restart_service: Option<String>,
    pub link_regex: Option<String>,
    #[serde(default)]
    pub stop_processes: Vec<String>,
    #[serde(default)]
    pub stop_tasks: Vec<String>,
    #[serde(default)]
    pub unsigned_files: Vec<String>,
    #[serde(default)]
    pub keep_node_version: bool,
    pub version_regex: Option<String>,
    pub expires_days: Option<u64>,
    /// Set from the whole list (`relate`), not read from it: the other rows for the same package.
    #[serde(skip)]
    pub twins: Vec<String>,
    /// For a winget-group, set by `relate` too: the ids, in lowercase, that have a row of their own.
    #[serde(skip)]
    pub own_rows: Vec<String>,
    // fake (tests)
    pub installed: Option<String>,
    pub latest: Option<String>,
    #[serde(default)]
    pub list: Vec<String>,
    pub sleep_ms: Option<u64>,
    /// A fake install shows a download of this many MB first, for the demo.
    pub download_mb: Option<u64>,
    pub fail_check: Option<String>,
    pub fail_install: Option<String>,
    #[serde(default)]
    pub panic_install: bool,
    #[serde(default)]
    pub orphan: bool,
    pub marker: Option<String>,
    pub gate: Option<String>,
    /// A fake installed twice: "shared", "separate" or "unknown" folders.
    pub twice: Option<String>,
}

impl Entry {
    pub fn need(&self, what: &str, v: &Option<String>) -> Result<String> {
        v.clone().ok_or_else(|| anyhow!("{}: kind {} needs {what}", self.name, self.kind))
    }

    pub fn meta(&self, source: Option<String>, steps: &str) -> Meta {
        Meta {
            name: self.name.clone(),
            title: self.title.clone().unwrap_or_else(|| self.name.clone()),
            source: self.source.clone().or(source),
            steps: Some(self.steps.clone().unwrap_or_else(|| steps.to_string())),
            twins: self.twins.clone(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    /// false leaves out the built-in `update` row (this program).
    #[serde(default = "yes")]
    self_update: bool,
    /// true leaves the desktop icons that installs add.
    #[serde(default)]
    desktop_icons: bool,
    #[serde(default)]
    provider: Vec<Entry>,
}

fn yes() -> bool {
    true
}

/// The longest a lookup outside a check waits for a tool: a version list, a release notes link,
/// the event log entry of a failed MSI install.
pub const LOOKUP_LIMIT: std::time::Duration = std::time::Duration::from_secs(60);

/// Runs a lookup under LOOKUP_LIMIT, on this thread and the threads it starts with
/// `tool::spawn_scoped`. Every lookup goes through here, so none can wait on a tool forever.
pub fn lookup<T>(f: impl FnOnce() -> T) -> T {
    crate::tool::with_limit(LOOKUP_LIMIT, f)
}

/// The example list, which a first run copies to the user's config.
pub const EXAMPLE: &str = include_str!("../../providers.example.toml");

/// The user's own list: %APPDATA%\update\providers.toml.
pub fn user_config() -> PathBuf {
    PathBuf::from(std::env::var("APPDATA").unwrap_or_else(|_| ".".into())).join(r"update\providers.toml")
}

/// UPDATE_CONFIG as an absolute path, made before this program leaves the folder it was started
/// in: a relative one is read against that folder.
static PINNED_CONFIG: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();

/// Makes `UPDATE_CONFIG` absolute while the current folder is still the one it was written for.
pub fn pin_config_path() {
    PINNED_CONFIG.get_or_init(|| {
        let p = std::env::var_os("UPDATE_CONFIG").filter(|p| !p.is_empty())?;
        Some(std::path::absolute(&p).unwrap_or_else(|_| p.into()))
    });
}

/// providers.toml: UPDATE_CONFIG when set, else the user's own (which `make_config` makes from
/// the example when it is missing). Never a file beside this program: that folder is often
/// Downloads, and a file a browser saved there would decide what runs.
pub fn config_path() -> PathBuf {
    if let Some(Some(p)) = PINNED_CONFIG.get() {
        return p.clone();
    }
    choose_config(std::env::var_os("UPDATE_CONFIG"), user_config())
}

fn choose_config(update_config: Option<std::ffi::OsString>, user: PathBuf) -> PathBuf {
    match update_config {
        Some(p) if !p.is_empty() => std::path::absolute(&p).unwrap_or_else(|_| p.into()),
        _ => user,
    }
}

/// Makes the user's config from the example when `path` is it and it doesn't exist yet. True
/// when it made it.
pub fn make_config(path: &Path) -> Result<bool> {
    if path.exists() || path != user_config() {
        return Ok(false);
    }
    crate::state::replace_file(path, EXAMPLE.as_bytes(), |_| Ok(()))?;
    Ok(true)
}

fn read(path: &Path) -> Result<ConfigFile> {
    let text = std::fs::read_to_string(path).with_context(|| format!("couldn't read {}", path.display()))?;
    let file: ConfigFile = toml::from_str(&text).with_context(|| format!("{} has a mistake", path.display()))?;
    let table: toml::Table = toml::from_str(&text)?;
    for p in table.get("provider").and_then(|v| v.as_array()).into_iter().flatten().filter_map(|v| v.as_table()) {
        let (Some(name), Some(kind)) = (p.get("name").and_then(|v| v.as_str()), p.get("kind").and_then(|v| v.as_str())) else { continue };
        let Some(reads) = kind_reads(kind) else { continue };
        if let Some(k) = p.keys().find(|k| !COMMON_FIELDS.contains(&k.as_str()) && !reads.contains(&k.as_str())) {
            bail!("{}: {name}: kind {kind} doesn't read {k}", path.display());
        }
    }
    Ok(file)
}

/// The settings every kind reads.
const COMMON_FIELDS: [&str; 5] = ["name", "title", "kind", "source", "steps"];

/// The settings a kind reads besides the common ones, so one it would ignore is an error and not
/// a silent no-op. None for a kind that doesn't exist (`build` says so).
fn kind_reads(kind: &str) -> Option<&'static [&'static str]> {
    Some(match kind {
        "winget" => &[
            "id",
            "any_major",
            "verb",
            "extra",
            "registry_name",
            "notes",
            "notes_url",
            "versions",
            "uninstall",
            "copies",
            "close_processes",
            "close_folder",
            "close_label",
            "keep_line_in",
            "keep_line",
            "restart_service",
            "stop_tasks",
        ],
        "winget-group" => &["ids", "id_patterns"],
        "scoop" | "cargo-tools" | "go-tools" | "choco" | "pipx" | "uv-tools" | "rustup" | "pnpm" | "gh-extensions" => &[],
        "npm" => &["package", "uninstall", "uninstall_note", "notes_url"],
        "installer" => {
            &["repo", "asset", "page", "link_regex", "registry_name", "signer", "extra", "stop_processes", "keep_node_version", "notes_url", "any_major"]
        }
        "zip" => &["url", "dir", "exe", "signer", "unsigned_files", "task", "version_regex", "expires_days"],
        "fake" => &[
            "installed",
            "latest",
            "list",
            "sleep_ms",
            "fail_check",
            "fail_install",
            "panic_install",
            "orphan",
            "marker",
            "gate",
            "download_mb",
            "notes_url",
            "twice",
        ],
        _ => return None,
    })
}

/// The entries in `path`, as written.
pub fn entries(path: &Path) -> Result<Vec<Entry>> {
    Ok(read(path)?.provider)
}

/// A list as the program runs it.
pub struct List {
    pub ps: Vec<P>,
    /// Installs may add desktop icons.
    pub desktop_icons: bool,
}

/// The providers in `path`, sorted by name, with the built-in `update` row unless the list
/// turns it off or has a row of that name.
pub fn load(path: &Path) -> Result<Vec<P>> {
    Ok(list(path)?.ps)
}

/// `load`, with the settings at the top of the list that a run needs.
pub fn list(path: &Path) -> Result<List> {
    let file = read(path)?;
    let mut ps = build_all(path, file.provider)?;
    if file.self_update && !ps.iter().any(|p| p.meta().name == self_update::NAME) {
        ps.push(Arc::new(self_update::SelfUpdate::new()));
        ps.sort_by(|a, b| a.meta().name.cmp(&b.meta().name));
    }
    Ok(List { ps, desktop_icons: file.desktop_icons })
}

fn build_all(path: &Path, mut entries: Vec<Entry>) -> Result<Vec<P>> {
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    for w in entries.windows(2) {
        if w[0].name == w[1].name {
            bail!("{}: two providers are named {}", path.display(), w[0].name);
        }
    }
    relate(&mut entries);
    entries.iter().map(|e| build(e).with_context(|| format!("{}", path.display()))).collect()
}

/// Tells each row what the others cover. An install from one row knows nothing of another's
/// settings (what to close first, a config line to keep), so two rows for one package name each
/// other, and a group leaves a package with a row of its own to that row.
fn relate(entries: &mut [Entry]) {
    let package = |e: &Entry| match e.kind.as_str() {
        "winget" => e.id.as_ref().map(|i| ("winget", i.to_ascii_lowercase())),
        "npm" => e.package.as_ref().map(|p| ("npm", p.clone())),
        _ => None,
    };
    let rows: Vec<_> = entries.iter().filter_map(|e| Some((package(e)?, e.name.clone()))).collect();
    for e in entries {
        if let Some(p) = package(e) {
            e.twins = rows.iter().filter(|(q, n)| *q == p && *n != e.name).map(|(_, n)| n.clone()).collect();
        }
        if e.kind == "winget-group" {
            e.own_rows = rows.iter().filter(|((k, _), _)| *k == "winget").map(|((_, id), _)| id.clone()).collect();
        }
    }
}

fn build(e: &Entry) -> Result<P> {
    if e.name.is_empty() || !e.name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) {
        bail!("{:?}: a name is letters, digits, - _ and . only", e.name);
    }
    // The command line reads a word starting with - as a flag, and __ words as its own.
    if e.name.starts_with(['-', '_']) {
        bail!("{:?}: a name can't start with - or _, or `update <name>` couldn't reach it", e.name);
    }
    Ok(match e.kind.as_str() {
        "winget" => Arc::new(wingets::Winget::new(e)?),
        "winget-group" => Arc::new(wingets::Group::new(e)?),
        "scoop" => Arc::new(scoop::Scoop::new(e)),
        "npm" => Arc::new(npm::Npm::new(e)?),
        "cargo-tools" => Arc::new(tools::Cargo::new(e)),
        "go-tools" => Arc::new(tools::Go::new(e)),
        "choco" => Arc::new(choco::Choco::new(e)),
        "pipx" => Arc::new(python::Pipx::new(e)),
        "uv-tools" => Arc::new(python::Uv::new(e)),
        "rustup" => Arc::new(rustup::Rustup::new(e)),
        "pnpm" => Arc::new(pnpm::Pnpm::new(e)),
        "gh-extensions" => Arc::new(gh_extensions::GhExtensions::new(e)),
        "installer" => Arc::new(installers::Installer::new(e)?),
        "zip" => Arc::new(zip::Zip::new(e)?),
        #[cfg(debug_assertions)]
        "fake" => Arc::new(fake::Fake::new(e)),
        k => bail!("{}: no kind named {k:?}", e.name),
    })
}

/// The check for a provider that covers several tools. Each tool is (name, installed, latest,
/// what to install); latest None when it couldn't be looked up. The outdated ones go into
/// data.outdated and the detail line; the unknown ones into the warning.
pub fn tool_set(tools: &[(String, String, Option<String>, String)]) -> Found {
    let old: Vec<Behind> = tools
        .iter()
        .filter_map(|t| {
            let latest = t.2.as_ref().filter(|l| crate::check::newer(l, &t.1))?;
            Some(Behind { name: t.0.clone(), have: t.1.clone(), latest: latest.clone(), install: t.3.clone() })
        })
        .collect();
    let unknown: Vec<&str> = tools.iter().filter(|t| t.2.is_none()).map(|t| t.0.as_str()).collect();
    Found { warning: (!unknown.is_empty()).then(|| format!("couldn't check {}", unknown.join(", "))), ..behind_set(format!("{} tools", tools.len()), &old) }
}

/// One package a package manager says is behind; `install` is what its upgrade is given.
#[derive(Debug, Clone, PartialEq)]
pub struct Behind {
    pub name: String,
    pub have: String,
    pub latest: String,
    pub install: String,
}

/// The check for a row of many packages whose outdated ones are already known: `have` is the
/// installed count ("12 packages"); the outdated go into data.outdated and the detail line.
pub fn behind_set(have: String, old: &[Behind]) -> Found {
    Found {
        detail: Some(old.iter().map(|b| format!("{} {} → {}", b.name, b.have, b.latest)).collect::<Vec<_>>().join(", ")),
        data: serde_json::json!({ "outdated": old.iter().map(|b| serde_json::json!({ "name": b.name, "install": b.install })).collect::<Vec<_>>() }),
        ..Found::counted(have, old.len())
    }
}

/// A package or toolchain name a tool printed, safe to pass to that tool's upgrade: letters,
/// digits and . _ - only, and not starting with -, so it can't become an option.
pub fn plain_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('-') && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// The first JSON value in a tool's output, past any text around it. Read stdout alone
/// (tool::run_stdout): stderr can hold a note such as pipx's "nothing has been installed".
pub fn first_json(lines: &[String]) -> Option<serde_json::Value> {
    let text = lines.join("\n");
    let start = text.find(['{', '['])?;
    serde_json::Deserializer::from_str(&text[start..]).into_iter::<serde_json::Value>().next()?.ok()
}

/// The (name, install) pairs from `outdated` whose install passes `ok`: the check data can come
/// back from a file, and the install becomes an argument of the upgrade.
pub fn outdated_where(c: &Check, ok: fn(&str) -> bool) -> Vec<(String, String)> {
    outdated(c).into_iter().filter(|t| ok(&t.1)).collect()
}

/// Upgrades each outdated tool in a step of its own; a tool that fails stops the rest, as for
/// cargo-tools. `ok` checks each name again; `version` reads a tool's version, before and after
/// its upgrade, from the one source so the two compare.
pub(super) fn upgrade_each(c: &Check, exe: &str, verb: &[&str], ok: fn(&str) -> bool, version: fn(&str) -> Option<String>) -> Result<()> {
    for (name, install) in outdated_where(c, ok) {
        let mut args = verb.to_vec();
        args.push(&install);
        step::step(&format!("{exe} {}", args.join(" ")), || {
            // Captured under a limit, not shown live: inside a step a tool's output would scroll
            // under it, and a hung list would hold the run.
            let read = || tool::with_limit(tool::VERSION_LIMIT, || version(&install));
            let before = read();
            tool::run(exe, &args)?;
            step::note(moved(&name, exe, before.as_deref(), read().as_deref()));
            Ok(())
        })?;
    }
    Ok(())
}

/// What an upgrade did to a tool, from its version before and after. The tool doesn't say why
/// it kept one (a version spec, a lock, a cooldown, no wheel for Windows), so neither does this.
pub(super) fn moved(name: &str, exe: &str, before: Option<&str>, after: Option<&str>) -> String {
    match (before, after) {
        (Some(b), Some(a)) if a == b => format!("{name} stays at {a}: {exe} kept it there"),
        (Some(b), Some(a)) => format!("{name} {b} → {a}"),
        _ => format!("{name} upgraded"),
    }
}

/// The (name, install) pairs a tool set's check marked outdated.
pub fn outdated(c: &Check) -> Vec<(String, String)> {
    c.data["outdated"]
        .as_array()
        .map(|a| a.iter().map(|t| (t["name"].as_str().unwrap_or("").to_string(), t["install"].as_str().unwrap_or("").to_string())).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_upgrade_that_left_a_tool_says_so() {
        assert_eq!(moved("ruff", "uv", Some("0.6.0"), Some("0.17.8")), "ruff 0.6.0 → 0.17.8");
        assert_eq!(moved("ruff", "uv", Some("0.6.0"), Some("0.6.0")), "ruff stays at 0.6.0: uv kept it there");
        assert_eq!(moved("ruff", "uv", None, Some("0.6.0")), "ruff upgraded");
    }

    /// A kind that says update for a program it found no version of.
    struct Careless(Meta);
    impl Provider for Careless {
        fn meta(&self) -> &Meta {
            &self.0
        }
        fn check(&self) -> Result<Found> {
            Ok(Found { latest: Some("2.0".into()), update: true, ..Default::default() })
        }
        fn install(&self, _c: &Check) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_providers_toml_beside_the_exe_is_never_used() {
        let beside = std::env::current_exe().unwrap().with_file_name("providers.toml");
        // Tests of this process only; the name is the one a browser's download would have.
        std::fs::write(&beside, "").unwrap();
        let user = crate::sys::new_temp_dir("test-config").unwrap().join("providers.toml");
        let chosen = choose_config(None, user.clone());
        let _ = std::fs::remove_file(&beside);
        assert_eq!(chosen, user);
        assert_eq!(choose_config(Some("".into()), user.clone()), user);
        let given = choose_config(Some(r"rel\x.toml".into()), user);
        assert!(given.is_absolute() && given.ends_with(r"rel\x.toml"), "{given:?}");
    }

    #[test]
    fn a_program_not_installed_is_never_an_update_whatever_the_kind_says() {
        let c = run_check(&Careless(Meta { name: "x".into(), title: "x".into(), source: None, steps: None, twins: vec![] }));
        assert!(!c.update && c.installed.is_none() && c.latest.as_deref() == Some("2.0"));
    }

    /// The example's header and `kind_reads` agree, both ways: each field a kind reads is in its
    /// section, and each field a section names is read.
    #[test]
    fn the_example_header_documents_what_each_kind_reads() {
        // From # Kinds: to the next empty comment line.
        let header: Vec<&str> = EXAMPLE.lines().skip_while(|l| *l != "# Kinds:").skip(1).take_while(|l| l.trim() != "#" && l.starts_with('#')).collect();
        assert!(header.len() > 40, "the Kinds section has {} lines", header.len());
        let kind_line = regex::Regex::new(r"^#   ([a-z-]+) {2,}").unwrap();
        let field_line = regex::Regex::new(r"^# {23}([a-z_]+(?:, [a-z_]+)*)").unwrap();
        let word = regex::Regex::new(r"[a-z_]+").unwrap();
        let mut seen = Vec::new();
        let mut i = 0;
        while i < header.len() {
            let Some(k) = kind_line.captures(header[i]) else {
                i += 1;
                continue;
            };
            let kind = k[1].to_string();
            let end = (i + 1..header.len()).find(|&j| kind_line.is_match(header[j]) || header[j].trim() == "#").unwrap_or(header.len());
            let section = header[i..end].join("\n");
            let reads = kind_reads(&kind).unwrap_or_else(|| panic!("the header documents kind {kind}, which the code doesn't have"));
            for f in reads {
                assert!(regex::Regex::new(&format!(r"\b{f}\b")).unwrap().is_match(&section), "kind {kind} reads {f}, which its section doesn't name");
            }
            for l in &header[i + 1..end] {
                if let Some(c) = field_line.captures(l) {
                    for f in word.find_iter(&c[1]) {
                        assert!(reads.contains(&f.as_str()), "kind {kind}'s section names {}, which it doesn't read", f.as_str());
                    }
                }
            }
            seen.push(kind);
            i = end;
        }
        for kind in [
            "winget",
            "winget-group",
            "npm",
            "scoop",
            "cargo-tools",
            "go-tools",
            "choco",
            "pipx",
            "uv-tools",
            "rustup",
            "pnpm",
            "gh-extensions",
            "installer",
            "zip",
        ] {
            assert!(seen.iter().any(|s| s == kind), "kind {kind} has no section in the header");
        }
    }

    #[test]
    fn the_example_config_loads() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("providers.example.toml");
        assert!(load(&path).unwrap().len() >= 8);
        // As written: `load` sorts.
        let rows = entries(&path).unwrap();
        let names: Vec<&str> = rows.iter().map(|e| e.name.as_str()).collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
    }

    /// Every row of docs/examples.toml loads when all are pasted under the example list with their
    /// commented settings turned on, and the two files together have a row of each kind in the header.
    #[test]
    fn the_rows_in_docs_examples_load_beside_the_example_list() {
        let dir = std::env::temp_dir().join(format!("update-test-examples-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("p.toml");
        let commented = regex::Regex::new(r"(?m)^# ([a-z_]+ = )").unwrap();
        let examples = commented.replace_all(include_str!("../../docs/examples.toml"), "$1");
        std::fs::write(&f, format!("{EXAMPLE}\n{examples}")).unwrap();
        let (loaded, rows) = (load(&f).map(|_| ()), entries(&f));
        std::fs::remove_dir_all(dir).unwrap();
        loaded.unwrap();
        let rows = rows.unwrap();
        let header_kind = regex::Regex::new(r"(?m)^#   ([a-z-]+) {2,}").unwrap();
        let kinds = EXAMPLE.split("# Kinds:").nth(1).unwrap();
        for k in header_kind.captures_iter(kinds) {
            assert!(rows.iter().any(|e| e.kind == k[1]), "no example row of kind {}", &k[1]);
        }
    }

    #[test]
    fn two_rows_for_one_package_warn_and_name_each_other() {
        let row = |name: &str, kind: &str, id: &str| Entry {
            name: name.into(),
            kind: kind.into(),
            id: (kind == "winget").then(|| id.into()),
            package: (kind == "npm").then(|| id.into()),
            ids: if kind == "winget-group" { vec![id.into()] } else { vec![] },
            ..Default::default()
        };
        let mut rows = vec![
            row("obs", "winget", "OBSProject.OBSStudio"),
            row("obsstudio", "winget", "obsproject.obsstudio"),
            row("other", "winget", "Acme.Tool"),
            row("npm-1", "npm", "typescript"),
            row("npm-2", "npm", "typescript"),
            row("tool", "npm", "acme.tool"),
            row("set", "winget-group", "Acme.Tool"),
            row("apps", "scoop", ""),
        ];
        let ps = build_all(Path::new("p.toml"), rows.clone()).unwrap();
        let twins: Vec<(&str, String)> = ps.iter().map(|p| (p.meta().name.as_str(), p.meta().twins.join(","))).filter(|t| !t.1.is_empty()).collect();
        assert_eq!(twins, [("npm-1", "npm-2".into()), ("npm-2", "npm-1".into()), ("obs", "obsstudio".into()), ("obsstudio", "obs".into())]);

        // A group hears which winget packages have a row of their own, and only a group does.
        relate(&mut rows);
        let own: Vec<_> = rows.iter().filter(|e| !e.own_rows.is_empty()).map(|e| (e.name.as_str(), e.own_rows.join(","))).collect();
        assert_eq!(own, [("set", "obsproject.obsstudio,obsproject.obsstudio,acme.tool".into())]);

        let c = run_check(&Careless(Meta { name: "x".into(), title: "x".into(), source: None, steps: None, twins: vec!["y".into()] }));
        assert_eq!(c.warning.as_deref(), Some("the same program as the row y, which installs it with its own settings; keep one"));
        assert_eq!(run_check(&Careless(Meta { name: "x".into(), title: "x".into(), source: None, steps: None, twins: vec![] })).warning, None);
    }

    #[test]
    fn config_mistakes_are_named() {
        let dir = std::env::temp_dir().join(format!("update-test-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("p.toml");
        for (text, says) in [
            ("[[provider]]\nname = \"a\"\nkind = \"winget\"\n", "kind winget needs id"),
            ("[[provider]]\nname = \"a\"\nkind = \"nope\"\n", "no kind named"),
            ("[[provider]]\nname = \"a\"\nkind = \"fake\"\n[[provider]]\nname = \"a\"\nkind = \"fake\"\n", "two providers are named a"),
            ("[[provider]]\nname = \"a\"\nkind = \"fake\"\nwhat = 1\n", "unknown field"),
            ("[[provider]]\nname = \"a\"\nkind = \"npm\"\npackage = \"x\"\nclose_processes = [\"x\"]\n", "a: kind npm doesn't read close_processes"),
            ("[[provider]]\nname = \"a\"\nkind = \"zip\"\nnotes_url = \"https://x\"\n", "a: kind zip doesn't read notes_url"),
            ("[[provider]]\nname = \"a\"\nkind = \"winget\"\nid = \"x\"\nstop_tasks = ['\\My apps\\']\n", "a: stop_tasks: \"\\My apps\\\" is not a task name"),
            ("[[provider]]\nname = \"a\"\nkind = \"winget-group\"\nids = [\"x\"]\nstop_tasks = [\"t\"]\n", "a: kind winget-group doesn't read stop_tasks"),
            ("[[provider]]\nname = \"-a\"\nkind = \"fake\"\n", "can't start with - or _"),
            ("[[provider]]\nname = \"__install\"\nkind = \"fake\"\n", "can't start with - or _"),
        ] {
            std::fs::write(&f, text).unwrap();
            let e = format!("{:#}", load(&f).err().unwrap());
            assert!(e.contains(says), "{e}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn installs_from_check_data_are_checked_again() {
        let c = Check {
            data: serde_json::json!({ "outdated": [{ "name": "a", "install": "a" }, { "name": "b", "install": "-toolexec=x" }] }),
            ..Default::default()
        };
        assert_eq!(outdated_where(&c, plain_name), [("a".to_string(), "a".to_string())]);
        assert!(plain_name("git") && !plain_name("-x") && !plain_name("") && !plain_name("a b") && !plain_name("a/b"));
    }

    #[test]
    fn tool_sets_list_the_outdated() {
        let f = tool_set(&[
            ("a".into(), "1.0.0".into(), Some("1.1.0".into()), "a@latest".into()),
            ("b".into(), "2.0.0".into(), Some("2.0.0".into()), "b".into()),
            ("c".into(), "1".into(), None, "c".into()),
        ]);
        assert!(f.update);
        assert_eq!(f.detail.as_deref(), Some("a 1.0.0 → 1.1.0"));
        assert_eq!(f.warning.as_deref(), Some("couldn't check c"));
        let c = Check { data: f.data, ..Default::default() };
        assert_eq!(outdated(&c), [("a".to_string(), "a@latest".to_string())]);
    }
}
