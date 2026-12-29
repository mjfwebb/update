//! `update --install <word>...`: installs a program the list lacks and adds its row, for each
//! word in turn. A word is a winget id, `npm:<package>`, or anything to search for, and may end
//! in `@<version>`; a word that is no exact id is never installed without a choice. A
//! `<tool>:<package>` word goes to `install_tool` with its version, and is not searched for.

use crate::check::Action;
use crate::discover::{self, Candidate};
use crate::install_tool;
use crate::providers::{self, Entry};
use crate::winget::Package;
use crate::{run, term};
use anyhow::{Result, bail};
use crossterm::event::KeyEvent;
use std::path::Path;

/// The prefix of a word that names an npm package.
const NPM: &str = "npm:";

/// What a word found.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Matches {
    pub winget: Vec<Package>,
    /// The npm package the word names exactly, with its latest version.
    pub npm: Option<(String, String)>,
    /// Why winget's programs, or some of them, may be missing from `winget`: it failed and npm
    /// still found a package, or it answered from an index it couldn't refresh.
    pub left_out: Option<String>,
}

/// The picker: the offer picked, or None when the user picked none.
pub type Choose<'f> = dyn FnMut(&[Candidate]) -> Option<usize> + 'f;

/// One program the word could mean.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    /// The row it adds, as the picker shows it. When the list covers the program, the row that
    /// does: its name, and no text to add.
    pub row: Candidate,
    pub listed: Listed,
    /// The word that picks it without a choice: its winget id, or `npm:<package>`.
    pub word: String,
}

/// How the list stands to a program.
#[derive(Debug, Clone, PartialEq)]
pub enum Listed {
    /// No row covers it: its row is added, and stays.
    No,
    /// It has a row of its own, which installs it.
    Row,
    /// A group row covers it once it is installed, but a group only updates what is installed.
    /// This row of its own installs it, and is never added to the list.
    Group(Candidate),
}

#[derive(Debug, PartialEq)]
pub enum Found {
    /// The word names this one program exactly.
    Exact(Offer),
    /// The user picks one.
    Choose(Vec<Offer>),
    Nothing,
}

/// winget's search, and the npm registry's package of exactly a name.
type Winget<'a> = &'a (dyn Fn(&str) -> Result<(Vec<Package>, bool)> + Sync);
type NpmExact<'a> = &'a (dyn Fn(&str) -> Result<Option<(String, String)>> + Sync);

/// Looks `word` up: with `npm:` only in the npm registry, otherwise in winget's source, and in the
/// registry for a package of exactly that name. When winget fails and npm found the package, or
/// winget answered from an index it couldn't refresh, the line that says so comes with the matches. An npm lookup that fails beside winget's answer is
/// left out without a word: the `npm:` word asks npm alone, and says why.
pub fn search(word: &str) -> Result<Matches> {
    let npm = |name: &str| match crate::tool::which("npm") {
        Some(_) => providers::npm::exact(name),
        None => bail!("npm isn't installed (not found on PATH)"),
    };
    search_with(word, &crate::winget::search, &npm)
}

/// `search` with the two lookups given.
fn search_with(word: &str, winget: Winget, npm: NpmExact) -> Result<Matches> {
    // What is installed decides after the search, so it is read afresh: a list saved before a
    // program was removed would say the program is still there.
    crate::winget::clear_cache();
    if let Some(pkg) = word.strip_prefix(NPM) {
        if !providers::npm::is_package_name(pkg) {
            bail!("{pkg} is no npm package name");
        }
        return Ok(Matches { npm: npm(pkg)?, ..Default::default() });
    }
    let (winget, npm) = std::thread::scope(|s| {
        let npm = crate::tool::spawn_scoped(s, || npm(word).ok().flatten());
        (winget(word), npm.join().unwrap_or_default())
    });
    match (winget, npm) {
        (Ok((winget, failed)), npm) => Ok(Matches { winget, npm, left_out: failed.then(|| discover::PARTIAL.to_string()) }),
        (Err(e), Some(npm)) => Ok(Matches { winget: vec![], npm: Some(npm), left_out: Some(discover::left_out(&e)) }),
        (Err(e), None) => Err(e),
    }
}

/// What `word` means, from what the search found and the rows the list has.
pub fn resolve(word: &str, entries: &[Entry], m: &Matches) -> Found {
    let names = discover::taken_names(entries);
    // A row the list has is shown under its own name, with the program's title: one group row
    // can cover several of the packages found.
    let listed = |name: &str, title: &str, detail: String| Candidate { name: name.to_string(), title: term::sanitize(title), detail, toml: String::new() };
    let row_of = discover::winget_rows(entries);
    let winget = |p: &Package| {
        let how = match row_of(&p.id) {
            None => return Offer { row: discover::winget_row(&names, p), listed: Listed::No, word: p.id.clone() },
            Some(e) if e.id.as_deref().is_some_and(|id| id.eq_ignore_ascii_case(&p.id)) => (e, Listed::Row),
            Some(e) => (e, Listed::Group(discover::winget_row(&names, p))),
        };
        Offer { row: listed(&how.0.name, discover::title_of(p), format!("{} · in your list", p.id)), listed: how.1, word: p.id.clone() }
    };
    let npm = |(pkg, version): &(String, String)| match discover::npm_row_of(entries, pkg) {
        Some(name) => Offer { row: listed(name, pkg, format!("npm {pkg} · in your list")), listed: Listed::Row, word: format!("{NPM}{pkg}") },
        None => Offer { row: discover::npm_row(&names, pkg, version), listed: Listed::No, word: format!("{NPM}{pkg}") },
    };
    if word.starts_with(NPM) {
        return m.npm.as_ref().map_or(Found::Nothing, |n| Found::Exact(npm(n)));
    }
    // winget takes an id in any case, so a word is an id in any case too.
    if let Some(p) = m.winget.iter().find(|p| p.id.eq_ignore_ascii_case(word)) {
        return Found::Exact(winget(p));
    }
    // The packages called what the word says come first, then the npm package of that name, then
    // the rest in winget's order: a word matches many packages by a tag alone (typescript, 79).
    let named = |p: &&Package| p.name.eq_ignore_ascii_case(word) || p.id.rsplit('.').next().is_some_and(|last| last.eq_ignore_ascii_case(word));
    let mut offers: Vec<Offer> = Vec::new();
    let mut first = 0;
    for (p, is_named) in m.winget.iter().filter(named).map(|p| (p, true)).chain(m.winget.iter().filter(|p| !named(p)).map(|p| (p, false))) {
        // winget lists a package once; a second line of one id would be a second row of one name.
        if !offers.iter().any(|o| o.word.eq_ignore_ascii_case(&p.id)) {
            offers.push(winget(p));
            first += usize::from(is_named);
        }
    }
    // The picker starts on the first row, and anyone can publish an npm package under the usual
    // word for another program: the npm package is never the first row beside a winget package.
    let at = first.max(1).min(offers.len());
    offers.splice(at..at, m.npm.as_ref().map(npm));
    if offers.is_empty() { Found::Nothing } else { Found::Choose(offers) }
}

/// How `run` reaches what is outside it, so a test can stand in for each.
pub struct Io<'a, 'f> {
    pub search: &'a dyn Fn(&str) -> Result<Matches>,
    /// The picker: the offer picked, or None when the user picked none. None here when there is
    /// no console to pick on.
    pub choose: Option<&'a mut Choose<'f>>,
    pub next_key: &'a mut (dyn FnMut() -> Option<KeyEvent> + 'f),
    /// Runs the tool of a `<tool>:<package>` word.
    pub tool: install_tool::Run<'a>,
    /// Prints one line of what `run` has to say.
    pub say: &'a mut (dyn FnMut(String) + 'f),
}

/// Finds `word`, installs it and adds its row to the list at `config`. A program the list
/// already has is installed when it isn't, and gets no second row; one that is installed only
/// gets its row. The list changes only after the install worked. A word that asks for a
/// version the program never had is an error, and adds no row. Returns the exit code.
pub fn run(config: &Path, word: &str, opts: &run::Opts, io: Io) -> Result<i32> {
    run_one(config, word, opts, io).map(|end| end.code)
}

/// `run` for each of `words` in turn. A word that fails, finds nothing or needs a choice that
/// can't be asked for doesn't stop the next; an install the user cancelled stops them all.
/// The exit code is 1 when any word ended with it, otherwise 2 when any did. One word alone is
/// `run`: its error is the caller's to say.
pub fn run_all<'f>(config: &Path, words: &[String], opts: &run::Opts, io: Io<'_, 'f>) -> Result<i32> {
    if let [word] = words {
        return run(config, word, opts, io);
    }
    let opts = &run::Opts { desktop: opts.desktop.as_ref().map(crate::desktop::Desktop::from_now), ..opts.clone() };
    let Io { search, mut choose, next_key, tool, say } = io;
    let mut one = |word: &str, say: &mut (dyn FnMut(String) + 'f)| {
        run_one(config, word, opts, Io { search, choose: choose.as_deref_mut(), next_key: &mut *next_key, tool, say })
    };
    Ok(each_word(words, say, &mut one))
}

/// What one word does, given where to say it.
type OneWord<'a, 'f> = &'a mut dyn FnMut(&str, &mut (dyn FnMut(String) + 'f)) -> Result<End>;

/// `one` for each word, with a blank line between two. Its exit code: 1 when any word ended
/// with it, otherwise 2 when any did. An error is said and counts as 1, and the next word
/// goes on; after a cancelled install no word does, and the ones left are named.
fn each_word<'f>(words: &[String], say: &mut (dyn FnMut(String) + 'f), one: OneWord<'_, 'f>) -> i32 {
    let mut codes = Vec::new();
    for (i, word) in words.iter().enumerate() {
        if i > 0 {
            say(String::new());
        }
        match one(word, say) {
            Ok(end) => {
                codes.push(end.code);
                if end.cancelled {
                    let left: Vec<String> = words[i + 1..].iter().map(|w| term::sanitize(w)).collect();
                    if !left.is_empty() {
                        say(format!("Cancelled, so not looked for: {}.", left.join(", ")));
                    }
                    break;
                }
            }
            Err(e) => {
                say(format!("{}: {}", term::sanitize(word), crate::step::reason(&e)));
                codes.push(1);
            }
        }
    }
    if codes.contains(&1) { 1 } else { codes.into_iter().max().unwrap_or(0) }
}

/// How one word ended: its exit code, and whether the user cancelled its install.
#[derive(Debug, PartialEq)]
pub struct End {
    pub code: i32,
    pub cancelled: bool,
}

impl End {
    fn code(code: i32) -> End {
        End { code, cancelled: false }
    }
}

/// A word without its `@<version>`, and the version. The `@` that begins an npm scope
/// (`npm:@acme/tool`, `pnpm:@acme/tool`, `@acme/tool`) is part of the name.
fn versioned(word: &str) -> Result<(&str, Option<&str>)> {
    let name_at = if word.starts_with(NPM) { NPM.len() } else { install_tool::of(word).map_or(0, |(tool, _)| tool.prefix.len()) };
    match word[name_at..].rfind('@').filter(|&at| at > 0) {
        None => Ok((word, None)),
        Some(at) => match &word[name_at + at + 1..] {
            "" => bail!("{} names no version after its @", term::sanitize(word)),
            version => Ok((&word[..name_at + at], Some(version))),
        },
    }
}

fn run_one(config: &Path, word: &str, opts: &run::Opts, io: Io) -> Result<End> {
    let (word, version) = versioned(word)?;
    if let Some((tool, pkg)) = install_tool::of(word) {
        let desktop = opts.desktop.as_ref().map(crate::desktop::Desktop::from_now);
        let r = install_tool::install(config, tool, pkg, version, crate::sys::is_elevated(), io.tool, io.say);
        if let Some(desktop) = desktop {
            let (gone, stayed) = desktop.remove_new();
            gone.into_iter().chain(stayed).for_each(&mut *io.say);
        }
        return r.map(End::code);
    }
    let shown = term::sanitize(word);
    (io.say)(format!("Looking for {shown}..."));
    let entries = providers::entries(config)?;
    let matches = providers::lookup(|| (io.search)(word))?;
    if let Some(why) = &matches.left_out {
        (io.say)(why.clone());
    }
    let offer = match resolve(word, &entries, &matches) {
        Found::Nothing => {
            (io.say)(format!("Found no program for {shown}."));
            return Ok(End::code(1));
        }
        Found::Exact(o) => o,
        Found::Choose(mut offers) => {
            // An npm package alone is never picked on the picker: its first row is under the cursor,
            // and anyone can publish a package under a word that winget has nothing for, or that
            // winget couldn't be asked about. Its npm: word installs it.
            let beside_winget = offers.iter().any(|o| !o.word.starts_with(NPM));
            let Some(choose) = io.choose.filter(|_| beside_winget) else {
                (io.say)(format!("{shown} could be any of these. Run update --install with one of the words on the left:"));
                // Each word carries the version asked for, so the word that is run installs it.
                let at = version.map(|v| format!("@{}", term::sanitize(v))).unwrap_or_default();
                let w = offers.iter().map(|o| term::chars(&o.word)).max().unwrap_or(0) + term::chars(&at);
                for o in &offers {
                    (io.say)(format!("  {:<w$}  {}", format!("{}{at}", o.word), o.row.title));
                }
                return Ok(End::code(2));
            };
            let rows: Vec<Candidate> = offers.iter().map(|o| o.row.clone()).collect();
            match choose(&rows) {
                Some(i) if i < offers.len() => offers.swap_remove(i),
                _ => {
                    (io.say)("Installed nothing.".into());
                    return Ok(End::code(0));
                }
            }
        }
    };
    install_offer(config, &offer, version, opts, io.next_key, io.say)
}

/// Installs the program of `offer` and adds its row to the list at `config`, as `run` says. A
/// row the list lacks is installed from a list of its own in temp, and reaches the real list
/// only once its program is installed: whatever ends the install, the list is as it was.
/// `version` is the one to install; a program that is installed already keeps its own.
pub fn install_offer(
    config: &Path,
    offer: &Offer,
    version: Option<&str>,
    opts: &run::Opts,
    next_key: &mut dyn FnMut() -> Option<KeyEvent>,
    say: &mut dyn FnMut(String),
) -> Result<End> {
    let (word, covering) = (&offer.word, &offer.row.name);
    let new = match &offer.listed {
        Listed::No => &offer.row,
        Listed::Group(own) => own,
        Listed::Row => {
            return Ok(match install_row(config, covering, opts, next_key, version)? {
                Ran::AlreadyInstalled { other } => {
                    say(format!("{word} is already installed, and in your list as {covering}."));
                    left_as_it_is(other, Some(covering), say);
                    End::code(0)
                }
                Ran::Installed => {
                    say(format!("Installed {covering}, which your list already had."));
                    End::code(0)
                }
                Ran::Failed => End::code(1),
                Ran::Cancelled => End { code: 1, cancelled: true },
            });
        }
    };
    let dir = crate::sys::TempDir::new("install")?;
    let alone = dir.join("providers.toml");
    // No built-in row beside it: this list is one program.
    crate::state::replace_file(&alone, format!("self_update = false\n\n{}", new.toml).as_bytes(), |_| Ok(()))?;
    let ran = install_row(&alone, &new.name, &run::Opts { config: alone.clone(), ..opts.clone() }, next_key, version)?;
    if matches!(ran, Ran::Failed | Ran::Cancelled) {
        say(format!("{word} was not installed, and your list is as it was."));
        return Ok(End { code: 1, cancelled: matches!(ran, Ran::Cancelled) });
    }
    let did = if matches!(ran, Ran::Installed) { "Installed" } else { "Already installed:" };
    if matches!(offer.listed, Listed::Group(_)) {
        // The group row covers the program from here on.
        say(format!("{did} {word}, which your row {covering} covers."));
        if let Ran::AlreadyInstalled { other } = ran {
            left_as_it_is(other, None, say);
        }
        return Ok(End::code(0));
    }
    match discover::append(config, &[new]) {
        Ok(()) => {
            say(format!("{did} {word}. Added it to {} as {}.", config.display(), new.name));
            if let Ran::AlreadyInstalled { other } = ran {
                left_as_it_is(other, Some(&new.name), say);
            }
        }
        Err(e) => {
            say(format!("{did} {word}, but its row couldn't be added to your list: {}", crate::step::reason(&e)));
            say(format!("The row:\n{}", new.toml.trim_end()));
            return Ok(End::code(1));
        }
    }
    Ok(End::code(0))
}

/// Says that the version asked for was not installed over the other one that is there, and what
/// installs it: `row` is the row of the list that can.
fn left_as_it_is(other: Option<String>, row: Option<&str>, say: &mut dyn FnMut(String)) {
    let Some(v) = other.as_deref().map(term::sanitize) else { return };
    match row {
        Some(row) => say(format!("Its version was left as it is: update {row}@{v} installs that one.")),
        None => say("Its version was left as it is.".to_string()),
    }
}

enum Ran {
    Installed,
    /// `other` is the version asked for, when the program has it and another one is installed.
    AlreadyInstalled {
        other: Option<String>,
    },
    Failed,
    /// The user stopped the install.
    Cancelled,
}

/// Checks the row `name` of the list at `config` and installs its program when it isn't
/// installed. `opts.config` is the list the install's own process reads the row from.
fn install_row(config: &Path, name: &str, opts: &run::Opts, next_key: &mut dyn FnMut() -> Option<KeyEvent>, version: Option<&str>) -> Result<Ran> {
    let ps = providers::load(config)?;
    let Some(p) = ps.iter().find(|p| p.meta().name == name) else { bail!("no provider named {name}") };
    let picked = [p.clone()];
    let mut checks = providers::run_checks(&picked);
    let c = &mut checks[0];
    if c.error.is_none() {
        if let Some(v) = version {
            // Before anything is installed or added: a version the program never had is a mistake
            // to name, also for a program that is installed.
            let list = providers::lookup(|| p.versions())?;
            if list.is_empty() {
                bail!("{} lists no versions, so it can't be installed at {}", term::sanitize(name), term::sanitize(v));
            }
            if !list.iter().any(|x| x == v) {
                bail!("{} has no version {}. Nearest: {}", term::sanitize(name), term::sanitize(v), crate::nearest(&list, v).join(", "));
            }
            c.version = Some(v.to_string());
        }
        if let Some(installed) = &c.installed {
            return Ok(Ran::AlreadyInstalled { other: version.filter(|v| v != installed).map(str::to_string) });
        }
        // A run alone skips a program that isn't installed.
        c.action = Some(Action::Install);
    }
    let out = run::run_updates(&picked, Some(checks), opts, next_key);
    Ok(match (out.cancelled, out.ok) {
        (true, _) => Ran::Cancelled,
        (false, true) => Ran::Installed,
        (false, false) => Ran::Failed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkg(name: &str, id: &str) -> Package {
        Package { id: id.into(), version: "1.0".into(), available: String::new(), name: name.into(), source: "winget".into() }
    }

    fn entry(name: &str, kind: &str) -> Entry {
        Entry { name: name.into(), kind: kind.into(), ..Default::default() }
    }

    fn found() -> Matches {
        Matches { winget: vec![pkg("Acme Tool", "Acme.Tool"), pkg("Acme Tool CLI", "Acme.Tool.CLI")], ..Default::default() }
    }

    #[test]
    fn a_word_ends_in_the_version_it_asks_for() {
        for (word, name, version) in [
            ("Git.Git", "Git.Git", None),
            ("Git.Git@2.47.0", "Git.Git", Some("2.47.0")),
            ("git@2.47.0", "git", Some("2.47.0")),
            ("npm:tool", "npm:tool", None),
            ("npm:tool@1.2.3", "npm:tool", Some("1.2.3")),
            // The @ of an npm scope is the name's own, with the prefix and without.
            ("npm:@acme/tool", "npm:@acme/tool", None),
            ("npm:@acme/tool@1.2.3", "npm:@acme/tool", Some("1.2.3")),
            ("@acme/tool", "@acme/tool", None),
            ("@acme/tool@next", "@acme/tool", Some("next")),
            ("pnpm:@acme/tool", "pnpm:@acme/tool", None),
            ("pnpm:@acme/tool@1.2.3", "pnpm:@acme/tool", Some("1.2.3")),
            ("go:golang.org/x/tools/cmd/stringer@v0.1.0", "go:golang.org/x/tools/cmd/stringer", Some("v0.1.0")),
            // The last @ is the version's.
            ("a@b@1.0", "a@b", Some("1.0")),
        ] {
            assert_eq!(versioned(word).unwrap(), (name, version), "{word}");
        }
        for word in ["Git.Git@", "npm:tool@", "npm:@acme/tool@", "x\u{1b}[2J@"] {
            let said = versioned(word).unwrap_err().to_string();
            assert!(said.ends_with("names no version after its @") && !said.contains('\u{1b}'), "{word}: {said}");
        }
    }

    #[test]
    fn a_search_reads_what_is_installed_afresh_and_says_what_winget_left_out() {
        // In a unit test this is a folder of the test process, and the tests that use the file hold
        // this lock.
        let _steps = crate::step::test_lock();
        let saved = crate::state::winget_list();
        let save = || {
            std::fs::create_dir_all(saved.parent().unwrap()).unwrap();
            crate::state::write_json(&saved, &crate::winget::Listing::default()).unwrap();
        };
        // Each lookup finds the saved list gone already, whichever word asks.
        let winget = |_: &str| {
            assert!(!saved.exists(), "winget was searched with the saved list still there");
            Ok((vec![pkg("Acme Tool", "Acme.Tool")], false))
        };
        let stale = |_: &str| Ok((vec![pkg("Acme Tool", "Acme.Tool")], true));
        let stale_and_empty = |_: &str| Ok((vec![], true));
        let npm = |name: &str| {
            assert!(!saved.exists(), "npm was asked with the saved list still there");
            Ok(Some((name.to_string(), "2.0".to_string())))
        };
        let no_winget = |_: &str| Err(anyhow::anyhow!("winget isn't installed"));
        let no_npm = |_: &str| Err(anyhow::anyhow!("npm isn't installed"));
        let nothing = |_: &str| Ok(None);

        save();
        let both = search_with("tool", &winget, &npm).unwrap();
        assert_eq!((both.winget.len(), both.npm, both.left_out), (1, Some(("tool".into(), "2.0".into())), None));
        save();
        let only_npm = search_with("npm:tool", &no_winget, &npm).unwrap();
        assert_eq!((only_npm.winget.len(), only_npm.npm, only_npm.left_out), (0, Some(("tool".into(), "2.0".into())), None));
        // A word that is no package name ends the search before any lookup, the saved list gone.
        save();
        assert_eq!(search_with("npm:../tool", &winget, &npm).unwrap_err().to_string(), "../tool is no npm package name");
        assert!(!saved.exists());

        // winget failed: npm's package comes with the reason, and with no package it is the error.
        let left = search_with("tool", &no_winget, &npm).unwrap();
        assert_eq!(
            (left.winget.len(), left.npm.is_some(), left.left_out.as_deref()),
            (0, true, Some("winget's programs are left out: winget isn't installed"))
        );
        assert_eq!(search_with("tool", &no_winget, &nothing).unwrap_err().to_string(), "winget isn't installed");
        // winget answered from an index it couldn't refresh: that is said, with rows or with none.
        let old = search_with("tool", &stale, &nothing).unwrap();
        assert_eq!((old.winget.len(), old.left_out.as_deref()), (1, Some(discover::PARTIAL)));
        assert_eq!(search_with("tool", &stale_and_empty, &nothing).unwrap().left_out.as_deref(), Some(discover::PARTIAL));
        // npm failed: beside winget's answer it is left out, and alone it is the error.
        let no = search_with("tool", &winget, &no_npm).unwrap();
        assert_eq!((no.winget.len(), no.npm, no.left_out), (1, None, None));
        assert_eq!(search_with("npm:tool", &winget, &no_npm).unwrap_err().to_string(), "npm isn't installed");
    }

    #[test]
    fn several_words_each_get_their_turn_until_one_is_cancelled() {
        let words = |w: &[&str]| w.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let go = |w: &[&str], ends: &dyn Fn(&str) -> Result<End>| {
            let (mut said, mut asked) = (Vec::new(), Vec::new());
            let code = each_word(&words(w), &mut |l| said.push(l), &mut |word, _| {
                asked.push(word.to_string());
                ends(word)
            });
            (code, asked.join(" "), said.join("\n"))
        };
        let by_name = |word: &str| match word {
            "ok" => Ok(End::code(0)),
            "none" => Ok(End::code(1)),
            "choose" => Ok(End::code(2)),
            "stop" => Ok(End { code: 1, cancelled: true }),
            _ => Err(anyhow::anyhow!("winget isn't installed")),
        };
        // Each word is asked in the order given, with a blank line between two.
        assert_eq!(go(&["ok", "ok", "ok"], &by_name), (0, "ok ok ok".into(), "\n".into()));
        // A word that fails or needs a choice doesn't stop the next. 1 wins over 2, which
        // wins over 0, wherever it comes.
        assert_eq!(go(&["none", "ok"], &by_name).0, 1);
        assert_eq!(go(&["choose", "ok"], &by_name).0, 2);
        assert_eq!(go(&["ok", "choose", "none", "ok"], &by_name), (1, "ok choose none ok".into(), "\n\n".into()));
        assert_eq!(go(&["none", "choose"], &by_name).0, 1);
        // An error is said with its word, and the next word goes on.
        assert_eq!(go(&["down", "ok"], &by_name), (1, "down ok".into(), "down: winget isn't installed\n".into()));
        // After a cancelled install no word is asked, and the ones left are named.
        assert_eq!(go(&["ok", "stop", "a\u{1b}[2J", "b"], &by_name), (1, "ok stop".into(), "\nCancelled, so not looked for: a, b.".into()));
        assert_eq!(go(&["ok", "stop"], &by_name), (1, "ok stop".into(), String::new()));
    }

    #[test]
    fn only_an_exact_id_or_an_npm_word_is_taken_without_a_choice() {
        let exact = |word: &str, m: &Matches| match resolve(word, &[], m) {
            Found::Exact(o) => Some(o.word),
            _ => None,
        };
        assert_eq!(exact("acme.tool", &found()).as_deref(), Some("Acme.Tool"));
        assert_eq!(exact("tool", &found()), None);
        // One match that the word doesn't name is still a choice: a typo installs nothing unasked.
        let one = Matches { winget: vec![pkg("Acme Tool", "Acme.Tool")], ..Default::default() };
        assert_eq!(exact("acme", &one), None);
        assert!(matches!(resolve("acme", &[], &one), Found::Choose(o) if o.len() == 1));
        // An npm package of the word's own name is one more choice, never taken alone.
        let npm = Matches { npm: Some(("tool".into(), "2.0".into())), ..Default::default() };
        assert!(matches!(resolve("tool", &[], &npm), Found::Choose(o) if o.len() == 1 && o[0].word == "npm:tool"));
        assert_eq!(exact("npm:tool", &npm).as_deref(), Some("npm:tool"));
        // An npm word never takes a winget match, whatever the search gave.
        assert_eq!(resolve("npm:tool", &[], &found()), Found::Nothing);
        assert_eq!(resolve("tool", &[], &Matches::default()), Found::Nothing);
    }

    #[test]
    fn offers_are_rows_the_list_lacks_or_the_rows_it_has() {
        let m = Matches { npm: Some(("tool".into(), "2.0".into())), ..found() };
        let Found::Choose(o) = resolve("tool", &[entry("tool", "fake")], &m) else { panic!() };
        // The name tool is taken, and each offer is named as if it alone were added.
        assert_eq!(o.iter().map(|o| o.row.name.as_str()).collect::<Vec<_>>(), ["tool-2", "tool-2", "tool-cli"]);
        assert_eq!(o[0].row.toml, "[[provider]]\nname = \"tool-2\"\ntitle = \"Acme Tool\"\nkind = \"winget\"\nid = \"Acme.Tool\"\n");
        assert_eq!(o[1].row.toml, "[[provider]]\nname = \"tool-2\"\ntitle = \"tool\"\nkind = \"npm\"\npackage = \"tool\"\n");
        assert!(o.iter().all(|o| o.listed == Listed::No));

        // Covered by an id in another case, by a group's ids, by a group's pattern, and as npm.
        let by_id = Entry { id: Some("acme.TOOL".into()), ..entry("mine", "winget") };
        let by_ids = Entry { ids: vec!["Acme.Tool.CLI".into()], ..entry("group", "winget-group") };
        let by_npm = Entry { package: Some("tool".into()), ..entry("npm-tool", "npm") };
        let Found::Choose(o) = resolve("tool", &[by_id, by_ids, by_npm], &m) else { panic!() };
        assert_eq!(o.iter().map(|o| o.row.name.as_str()).collect::<Vec<_>>(), ["mine", "npm-tool", "group"]);
        assert!(o.iter().all(|o| o.row.toml.is_empty()));
        assert_eq!((&o[0].listed, &o[1].listed), (&Listed::Row, &Listed::Row));
        // A group only updates what is installed, so the package gets a row of its own to install by.
        let Listed::Group(own) = &o[2].listed else { panic!("{:?}", o[2].listed) };
        assert_eq!(own.toml, "[[provider]]\nname = \"tool-cli\"\ntitle = \"Acme Tool CLI\"\nkind = \"winget\"\nid = \"Acme.Tool.CLI\"\n");
        let by_pattern = Entry { id_patterns: vec![r"^Acme\.".into()], ..entry("all-acme", "winget-group") };
        let Found::Exact(o) = resolve("Acme.Tool", &[by_pattern], &m) else { panic!() };
        assert!(o.row.name == "all-acme" && matches!(&o.listed, Listed::Group(own) if own.name == "tool"), "{o:?}");
        // The built-in row is called update, and a row of that name would take its place.
        let Found::Exact(o) = resolve("Acme.Update", &[], &Matches { winget: vec![pkg("Acme Update", "Acme.Update")], ..Default::default() }) else { panic!() };
        assert_eq!(o.row.name, "update-2");
    }

    #[test]
    fn what_the_word_names_comes_before_what_only_mentions_it() {
        let m = Matches {
            winget: vec![pkg("Editor with a tool tag", "Zed.Editor"), pkg("Tool", "Acme.Suite"), pkg("Other", "Fabrikam.TOOL"), pkg("Last", "Zed.Last")],
            npm: Some(("tool".into(), "2.0".into())),
            left_out: None,
        };
        let words = |m: &Matches| match resolve("tool", &[], m) {
            Found::Choose(o) => o.into_iter().map(|o| o.word).collect::<Vec<_>>(),
            _ => vec![],
        };
        assert_eq!(words(&m), ["Acme.Suite", "Fabrikam.TOOL", "npm:tool", "Zed.Editor", "Zed.Last"]);
        // The picker starts on the first row, which is never the npm package beside a winget one.
        let none_named = Matches { winget: vec![pkg("Editor", "Zed.Editor"), pkg("Last", "Zed.Last")], ..m.clone() };
        assert_eq!(words(&none_named), ["Zed.Editor", "npm:tool", "Zed.Last"]);
        // A named package winget lists twice is one row, and the npm package comes right after it.
        let twice = Matches { winget: vec![pkg("Tool", "Acme.Tool"), pkg("Tool", "acme.tool"), pkg("Last", "Zed.Last")], ..m.clone() };
        assert_eq!(words(&twice), ["Acme.Tool", "npm:tool", "Zed.Last"]);
        assert_eq!(words(&Matches { npm: None, ..m }), ["Acme.Suite", "Fabrikam.TOOL", "Zed.Editor", "Zed.Last"]);
    }

    /// Every package the list covers is shown as itself, whatever row covers it, and is installed
    /// by a row for its own id.
    #[test]
    fn packages_one_row_covers_are_shown_and_installed_each_as_itself() {
        let m = Matches { winget: vec![pkg("Acme Tool", "Acme.Tool"), pkg("Acme Tool CLI", "Acme.Tool.CLI"), pkg("", "Acme.Bare")], ..Default::default() };
        let group = Entry { id_patterns: vec![r"^Acme\.".into()], ..entry("all-acme", "winget-group") };
        let own = Entry { id: Some("Acme.Tool".into()), extra: vec!["--scope".into(), "machine".into()], ..entry("mine", "winget") };
        // The row of its own comes after the group that also covers it, and still wins.
        let Found::Choose(o) = resolve("acme", &[group, own], &m) else { panic!() };
        assert_eq!(
            o.iter().map(|o| (o.row.name.as_str(), o.row.title.as_str())).collect::<Vec<_>>(),
            [("mine", "Acme Tool"), ("all-acme", "Acme Tool CLI"), ("all-acme", "Acme.Bare")]
        );
        assert_eq!(o[0].listed, Listed::Row);
        for o in &o[1..] {
            let Listed::Group(own) = &o.listed else { panic!("{o:?}") };
            assert!(own.toml.ends_with(&format!("kind = \"winget\"\nid = \"{}\"\n", o.word)), "{own:?}");
            assert!(o.row.detail.starts_with(&o.word), "{o:?}");
        }
    }

    #[test]
    fn a_package_winget_lists_twice_is_offered_once() {
        let m = Matches { winget: vec![pkg("Acme Tool", "Acme.Tool"), pkg("Acme Tool", "acme.tool")], ..Default::default() };
        assert!(matches!(resolve("tool", &[], &m), Found::Choose(o) if o.len() == 1));
    }
}
