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
    /// This row of its own is added for the install and taken out again after.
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

/// Looks `word` up: with `npm:` only in the npm registry, otherwise in winget's source, and in the
/// registry for a package of exactly that name. One of the two may fail when the other found
/// something; the line that says so is returned with the matches.
pub fn search(word: &str) -> Result<Matches> {
    // What is installed decides below, so it is read afresh: a list saved before a program was
    // removed would say the program is still there.
    crate::winget::clear_cache();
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
        let title = if p.name.is_empty() { &p.id } else { &p.name };
        Offer { row: listed(&how.0.name, title, format!("{} · in your list", p.id)), listed: how.1, word: p.id.clone() }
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
}

/// Finds `word`, installs it and adds its row to the list at `config`. A program the list
/// already has is installed when it isn't, and gets no second row; one that is installed only
/// gets its row. A failed or cancelled install leaves the list as it was. Returns the exit code.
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
            // An npm package alone is never picked on the picker: its first row is under the cursor,
            // and anyone can publish a package under a word that winget has nothing for, or that
            // winget couldn't be asked about. Its npm: word installs it.
            let beside_winget = offers.iter().any(|o| !o.word.starts_with(NPM));
            let Some(choose) = io.choose.filter(|_| beside_winget) else {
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
    // The row the install runs, and whether this call adds it.
    let (row, added) = match &offer.listed {
        Listed::No => (&offer.row, true),
        Listed::Row => (&offer.row, false),
        Listed::Group(own) => (own, true),
    };
    let (name, word, covering) = (&row.name, &offer.word, &offer.row.name);
    let before = std::fs::read_to_string(config).with_context(|| format!("couldn't read {}", config.display()))?;
    if added {
        discover::append(config, &[row])?;
    }
    // The install's own process reads the row from the list, so the row is there first.
    let installed = install_row(config, name, opts, next_key);
    let take_back = |why: &str| {
        if added {
            match discover::take_back(config, &before, row) {
                Ok(true) => println!("{why}, so {name} was not added to your list."),
                Ok(false) => println!("{why}. Your list changed meanwhile, so the row {name} stays in it."),
                Err(e) => println!("{why}, and the row {name} couldn't be taken out of your list: {}", crate::step::reason(&e)),
            }
        }
    };
    // The group row covers the program from here on, so the row made for the install goes.
    let drop_own = || match discover::take_back(config, &before, row) {
        Ok(true) => {}
        Ok(false) => println!("Your list changed meanwhile, so the row {name}, added for the install, stays in it beside {covering}."),
        Err(e) => println!("The row {name}, added for the install, couldn't be taken out of your list: {}", crate::step::reason(&e)),
    };
    match (installed, &offer.listed) {
        (Ok(Ran::AlreadyInstalled), Listed::Row) => println!("{word} is already installed, and in your list as {name}."),
        (Ok(Ran::AlreadyInstalled), Listed::No) => println!("{word} is already installed. Added it to {} as {name}.", config.display()),
        (Ok(Ran::AlreadyInstalled), Listed::Group(_)) => {
            drop_own();
            println!("{word} is already installed, and your row {covering} covers it.");
        }
        (Ok(Ran::Installed), Listed::Row) => println!("Installed {name}, which your list already had."),
        (Ok(Ran::Installed), Listed::No) => println!("Added {name} to {}", config.display()),
        (Ok(Ran::Installed), Listed::Group(_)) => {
            drop_own();
            println!("Installed {word}, which your row {covering} covers.");
        }
        (Ok(Ran::Failed), _) => {
            take_back("The install didn't finish");
            return Ok(1);
        }
        (Err(e), _) => {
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
