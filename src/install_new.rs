//! `update --install <program>`: installs a program the list lacks and adds its row. The word is
//! a winget id, `npm:<package>`, or anything to search for; a word that is no exact id is never
//! installed without a choice.

use crate::check::Action;
use crate::discover::{self, Candidate};
use crate::providers::{self, Entry};
use crate::winget::Package;
use crate::{run, term};
use anyhow::{Context, Result, bail};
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
    /// Why winget's programs are missing, when npm still found one.
    pub left_out: Option<String>,
}

/// The picker: the offer picked, or None when the user picked none.
pub type Choose<'f> = dyn FnMut(&[Candidate]) -> Option<usize> + 'f;

/// One program the word could mean.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    /// The row it adds. When `listed`, the row the list has: its name, and no text to add.
    pub row: Candidate,
    /// The list already has a row for it.
    pub listed: bool,
    /// The word that picks it without a choice: its winget id, or `npm:<package>`.
    pub word: String,
}

#[derive(Debug, PartialEq)]
pub enum Found {
    /// The word names this one program exactly.
    Exact(Offer),
    /// The user picks one.
    Choose(Vec<Offer>),
    Nothing,
}

/// Looks `word` up: with `npm:` only in the npm registry, otherwise in winget's source, and in the
/// registry for a package of exactly that name. One of the two may fail when the other found
/// something; the line that says so is returned with the matches.
pub fn search(word: &str) -> Result<Matches> {
    if let Some(pkg) = word.strip_prefix(NPM) {
        if !providers::npm::is_package_name(pkg) {
            bail!("{pkg} is no npm package name");
        }
        if crate::tool::which("npm").is_none() {
            bail!("npm isn't installed (not found on PATH)");
        }
        return Ok(Matches { npm: providers::npm::exact(pkg)?, ..Default::default() });
    }
    let (winget, npm) = std::thread::scope(|s| {
        let npm = crate::tool::spawn_scoped(s, || if crate::tool::which("npm").is_some() { providers::npm::exact(word).ok().flatten() } else { None });
        (crate::winget::search(word), npm.join().unwrap_or_default())
    });
    match (winget, npm) {
        (Ok(winget), npm) => Ok(Matches { winget, npm, left_out: None }),
        (Err(e), Some(npm)) => {
            Ok(Matches { winget: vec![], npm: Some(npm), left_out: Some(format!("winget's programs are left out: {}", crate::step::reason(&e))) })
        }
        (Err(e), None) => Err(e),
    }
}

/// What `word` means, from what the search found and the rows the list has.
pub fn resolve(word: &str, entries: &[Entry], m: &Matches) -> Found {
    let names: Vec<String> = entries.iter().map(|e| e.name.clone()).collect();
    let listed = |name: &str, detail: String| Candidate { name: name.to_string(), title: name.to_string(), detail, toml: String::new() };
    let row_of = discover::winget_rows(entries);
    let winget = |p: &Package| match row_of(&p.id) {
        Some(name) => Offer { row: listed(name, format!("{} · in your list", p.id)), listed: true, word: p.id.clone() },
        None => Offer { row: discover::winget_row(&names, p), listed: false, word: p.id.clone() },
    };
    let npm = |(pkg, version): &(String, String)| match discover::npm_row_of(entries, pkg) {
        Some(name) => Offer { row: listed(name, format!("npm {pkg} · in your list")), listed: true, word: format!("{NPM}{pkg}") },
        None => Offer { row: discover::npm_row(&names, pkg, version), listed: false, word: format!("{NPM}{pkg}") },
    };
    if word.starts_with(NPM) {
        return m.npm.as_ref().map_or(Found::Nothing, |n| Found::Exact(npm(n)));
    }
    // winget takes an id in any case, so a word is an id in any case too.
    if let Some(p) = m.winget.iter().find(|p| p.id.eq_ignore_ascii_case(word)) {
        return Found::Exact(winget(p));
    }
    // A package called what the word says comes first, then the npm package of that name, then
    // the rest in winget's order: a word matches many packages by a tag alone (typescript, 79).
    let named = |p: &&Package| p.name.eq_ignore_ascii_case(word) || p.id.rsplit('.').next().is_some_and(|last| last.eq_ignore_ascii_case(word));
    let mut offers: Vec<Offer> = Vec::new();
    for p in m.winget.iter().filter(named).chain(m.winget.iter().filter(|p| !named(p))) {
        // winget lists a package once; a second line of one id would be a second row of one name.
        if !offers.iter().any(|o| o.word.eq_ignore_ascii_case(&p.id)) {
            offers.push(winget(p));
        }
    }
    let first = m.winget.iter().filter(named).count().min(offers.len());
    offers.splice(first..first, m.npm.as_ref().map(npm));
    if offers.is_empty() { Found::Nothing } else { Found::Choose(offers) }
}

/// How `run` reaches what is outside it, so a test can stand in for each.
pub struct Io<'a, 'f> {
    pub search: &'a dyn Fn(&str) -> Result<Matches>,
    /// The picker: the offer picked, or None when the user picked none. None here when there is
    /// no console to pick on.
    pub choose: Option<&'a mut Choose<'f>>,
    pub next_key: &'a mut (dyn FnMut() -> Option<KeyEvent> + 'f),
}

/// Finds `word`, installs it and adds its row to the list at `config`. A program the list
/// already has is installed when it isn't; one that is installed only gets its row. A failed or
/// cancelled install leaves the list as it was. Returns the exit code.
pub fn run(config: &Path, word: &str, opts: &run::Opts, io: Io) -> Result<i32> {
    let shown = term::sanitize(word);
    term::say(&format!("Looking for {shown}..."));
    let entries = providers::entries(config)?;
    let matches = providers::lookup(|| (io.search)(word))?;
    if let Some(why) = &matches.left_out {
        eprintln!("{why}");
    }
    let offer = match resolve(word, &entries, &matches) {
        Found::Nothing => {
            println!("Found no program for {shown}.");
            return Ok(1);
        }
        Found::Exact(o) => o,
        Found::Choose(mut offers) => {
            let Some(choose) = io.choose else {
                println!("{shown} could be any of these. Run update --install with one of the words on the left:");
                let w = offers.iter().map(|o| term::chars(&o.word)).max().unwrap_or(0);
                for o in &offers {
                    println!("  {:<w$}  {}", o.word, o.row.title);
                }
                return Ok(2);
            };
            let rows: Vec<Candidate> = offers.iter().map(|o| o.row.clone()).collect();
            match choose(&rows) {
                Some(i) if i < offers.len() => offers.swap_remove(i),
                _ => {
                    println!("Installed nothing.");
                    return Ok(0);
                }
            }
        }
    };
    install_offer(config, &offer, opts, io.next_key)
}

/// Installs the program of `offer` and adds its row to the list at `config`, as `run` says.
pub fn install_offer(config: &Path, offer: &Offer, opts: &run::Opts, next_key: &mut dyn FnMut() -> Option<KeyEvent>) -> Result<i32> {
    let name = offer.row.name.clone();
    let before = std::fs::read_to_string(config).with_context(|| format!("couldn't read {}", config.display()))?;
    if !offer.listed {
        discover::append(config, &[&offer.row])?;
    }
    // The install's own process reads the row from the list, so the row is there first.
    let installed = install_row(config, &name, opts, next_key);
    let take_back = |why: &str| {
        if !offer.listed {
            match discover::take_back(config, &before, &offer.row) {
                Ok(true) => println!("{why}, so {name} was not added to your list."),
                Ok(false) => println!("{why}. Your list changed meanwhile, so the row {name} stays in it."),
                Err(e) => println!("{why}, and the row {name} couldn't be taken out of your list: {}", crate::step::reason(&e)),
            }
        }
    };
    match installed {
        Ok(Ran::AlreadyInstalled) if offer.listed => println!("{} is already installed, and in your list as {name}.", offer.word),
        Ok(Ran::AlreadyInstalled) => println!("{} is already installed. Added it to {} as {name}.", offer.word, config.display()),
        Ok(Ran::Installed) if offer.listed => println!("Installed {name}, which your list already had."),
        Ok(Ran::Installed) => println!("Added {name} to {}", config.display()),
        Ok(Ran::Failed) => {
            take_back("The install didn't finish");
            return Ok(1);
        }
        Err(e) => {
            take_back("The install couldn't start");
            return Err(e);
        }
    }
    Ok(0)
}

enum Ran {
    Installed,
    AlreadyInstalled,
    Failed,
}

/// Checks the row `name` of the list and installs its program when it isn't installed.
fn install_row(config: &Path, name: &str, opts: &run::Opts, next_key: &mut dyn FnMut() -> Option<KeyEvent>) -> Result<Ran> {
    let ps = providers::load(config)?;
    let Some(p) = ps.iter().find(|p| p.meta().name == name) else { bail!("no provider named {name}") };
    let picked = [p.clone()];
    let mut checks = providers::run_checks(&picked);
    let c = &mut checks[0];
    if c.error.is_none() {
        if c.installed.is_some() {
            return Ok(Ran::AlreadyInstalled);
        }
        // A run alone skips a program that isn't installed.
        c.action = Some(Action::Install);
    }
    let out = run::run_updates(&picked, Some(checks), opts, next_key);
    Ok(if out.ok && !out.cancelled { Ran::Installed } else { Ran::Failed })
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
        assert!(o.iter().all(|o| !o.listed));

        // Covered by an id in another case, by a group's ids, by a group's pattern, and as npm.
        let by_id = Entry { id: Some("acme.TOOL".into()), ..entry("mine", "winget") };
        let by_ids = Entry { ids: vec!["Acme.Tool.CLI".into()], ..entry("group", "winget-group") };
        let by_npm = Entry { package: Some("tool".into()), ..entry("npm-tool", "npm") };
        let Found::Choose(o) = resolve("tool", &[by_id, by_ids, by_npm], &m) else { panic!() };
        assert_eq!(o.iter().map(|o| (o.row.name.as_str(), o.listed)).collect::<Vec<_>>(), [("mine", true), ("npm-tool", true), ("group", true)]);
        assert!(o.iter().all(|o| o.row.toml.is_empty()));
        let by_pattern = Entry { id_patterns: vec![r"^Acme\.".into()], ..entry("all-acme", "winget-group") };
        let Found::Exact(o) = resolve("Acme.Tool", &[by_pattern], &m) else { panic!() };
        assert_eq!((o.row.name.as_str(), o.listed), ("all-acme", true));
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
        // With no package of that name, the npm package is first.
        assert_eq!(words(&Matches { winget: vec![pkg("Editor", "Zed.Editor")], ..m.clone() }), ["npm:tool", "Zed.Editor"]);
        assert_eq!(words(&Matches { npm: None, ..m }), ["Acme.Suite", "Fabrikam.TOOL", "Zed.Editor", "Zed.Last"]);
    }

    #[test]
    fn a_package_winget_lists_twice_is_offered_once() {
        let m = Matches { winget: vec![pkg("Acme Tool", "Acme.Tool"), pkg("Acme Tool", "acme.tool")], ..Default::default() };
        assert!(matches!(resolve("tool", &[], &m), Found::Choose(o) if o.len() == 1));
    }
}
