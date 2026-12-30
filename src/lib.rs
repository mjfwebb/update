//! update: one command to update the programs listed in providers.toml.

pub mod check;
pub mod cli;
pub mod complete;
pub mod copies;
pub mod delivery;
pub mod desktop;
pub mod discover;
#[cfg(test)]
mod guards;
pub mod install_new;
pub mod install_tool;
pub mod links;
pub mod menu;
pub mod portable;
pub mod providers;
pub mod run;
pub mod sqlite;
pub mod startup;
pub mod state;
pub mod step;
pub mod sys;
pub mod tab;
pub mod tasks;
pub mod term;
pub mod theme;
pub mod tool;
pub mod versions;
pub mod winget;

use anyhow::{Result, bail};
use cli::Cmd;
use crossterm::event::{Event, KeyEvent, KeyEventKind};
use std::time::Duration;

pub const HELP: &str = "\
update                        menu: pick what to update
update <name>... [-f]         check and install those (-f, --force: even when current)
update <name>@<version>       install that version (also with other names)
update -a, --all              install every update the menu's a key would pick
update -l, --list             check every provider and print a table
update --versions <name>      list the versions <name>@<version> can pick
update -i, --install <word>...  install new programs and add them: a name, a winget id, npm:<package> or <tool>:<package>, each with @<version> if wanted
update --clean-up <name>      leave one copy of a program that is installed twice
update --discover [--print]   find installed programs your list lacks, and add the ones you pick
update --completions <shell>  print Tab completion for powershell or bash, for a profile to load
update --version              print this program's version
update -h, --help             print this";

/// Runs the command line; returns the exit code.
pub fn main(args: Vec<String>) -> Result<i32> {
    // A copy a self-update moved aside goes once nothing runs it (a file in use stays).
    providers::self_update::remove_old();
    // Words this program passes to itself come first and alone.
    match args.first().map(String::as_str) {
        Some("__install") => {
            run::install_one(&args[1..])?;
            return Ok(0);
        }
        Some("__versions") => return cli_refresh_versions(args.get(1).map(String::as_str).unwrap_or("")),
        Some("__complete") => return Ok(cli_complete(&args[1..])),
        _ => {}
    }
    let cmd = match cli::parse(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("update: {}\n\n{HELP}", term::sanitize(&e));
            return Ok(2);
        }
    };
    match &cmd {
        Cmd::Version => {
            println!("update {}", providers::self_update::VERSION);
            return Ok(0);
        }
        Cmd::Help => {
            println!("{HELP}");
            return Ok(0);
        }
        Cmd::Completions(shell) => {
            // An unknown shell is a command-line mistake, as one with no shell is.
            return Ok(match complete::script(shell) {
                Ok(s) => {
                    print!("{s}");
                    0
                }
                Err(e) => {
                    eprintln!("update: {}\n\n{HELP}", term::sanitize(&e.to_string()));
                    2
                }
            });
        }
        _ => {}
    }
    // Before the command's own work, which takes seconds: the keys typed meanwhile (Esc twice)
    // then stay for the run that reads them. The menu asks as it opens. A picker drops them,
    // as an Enter there adds or installs a row that was never seen.
    if matches!(cmd, Cmd::Install { .. } | Cmd::InstallNew(_) | Cmd::CleanUp(_) | Cmd::All | Cmd::Discover { print: false }) {
        theme::ask_once();
    }
    let config = providers::config_path();
    if providers::make_config(&config)? {
        eprintln!("Made {} from the example list. Edit it, or run update --discover to add programs found here.", config.display());
    }
    let providers::List { ps, desktop_icons } = providers::list(&config)?;
    if ps.is_empty() {
        bail!("{} lists no providers", config.display());
    }
    let force = matches!(cmd, Cmd::Menu { force: true } | Cmd::Install { force: true, .. });
    let opts = run::Opts {
        force,
        exe: std::env::current_exe()?,
        config: config.clone(),
        log_dir: run::log_dir(),
        versions: state::versions(),
        winget_list: state::winget_list(),
        keep_startup: true,
        desktop: (!desktop_icons).then(desktop::Desktop::of_this_pc),
        links: (term::is_tty() && std::io::IsTerminal::is_terminal(&std::io::stdin())).then(links::Offers::of_this_user),
        from_menu: false,
    };
    // What winget did by itself since: an upgrade leaves an added command at the old program.
    if !matches!(cmd, Cmd::List | Cmd::Versions(_) | Cmd::Discover { .. }) {
        links::repair();
    }
    match cmd {
        Cmd::List => cli_list(&ps),
        Cmd::All => cli_all(&ps, &opts),
        Cmd::Discover { print } => discover(&config, print),
        Cmd::Versions(name) => cli_versions(&ps, &name),
        Cmd::CleanUp(name) => cli_clean_up(&ps, &name, &opts),
        Cmd::InstallNew(words) => cli_install_new(&config, &words, &opts),
        Cmd::Install { words, .. } => cli_run(&ps, &words.iter().map(String::as_str).collect::<Vec<_>>(), &opts),
        _ => {
            use std::io::IsTerminal;
            if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
                return open_menu_tab(&opts.exe, force);
            }
            menu_session(ps, &opts)
        }
    }
}

/// `update __versions <name>`: the background refresh of a saved version list.
fn cli_refresh_versions(name: &str) -> Result<i32> {
    let ps = providers::load(&providers::config_path())?;
    versions::fetch(&find(&ps, &[name])?.remove(0))?;
    Ok(0)
}

/// `update __complete <current> <words...>`: runs on every Tab press, so it reads the provider
/// names only and never fails loudly.
fn cli_complete(args: &[String]) -> i32 {
    let names = providers::load(&providers::config_path()).map(|ps| ps.iter().map(|p| p.meta().name.clone()).collect::<Vec<_>>()).unwrap_or_default();
    // The glue sends the word as "=<word>": Windows PowerShell 5.1 drops an empty argument, which
    // would make the first word typed look like the one being completed.
    let first = args.first().map(String::as_str).unwrap_or_default();
    let current = first.strip_prefix('=').unwrap_or(first).to_string();
    for w in complete::candidates(&names, args.get(1..).unwrap_or_default(), &current) {
        println!("{w}");
    }
    0
}

/// The rows not disabled, after a line naming the disabled ones.
fn enabled(ps: &[providers::P]) -> Result<Vec<providers::P>> {
    let off = state::read_disabled(Some(&state::disabled()))?;
    if !off.is_empty() {
        println!("disabled, not checked: {}", term::sanitize(&off.join(", ")));
    }
    Ok(ps.iter().filter(|p| !off.contains(&p.meta().name)).cloned().collect())
}

/// `update --list`: checks every row not disabled and prints a table.
fn cli_list(ps: &[providers::P]) -> Result<i32> {
    print_table(&providers::run_checks(&enabled(ps)?));
    Ok(0)
}

/// `update --all`: checks every row not disabled and installs what the menu's a key would pick,
/// so a new major version waits for a choice made by name. Exit 1 when an install failed.
fn cli_all(ps: &[providers::P], opts: &run::Opts) -> Result<i32> {
    term::say("Checking...");
    let on = enabled(ps)?;
    let checks = providers::run_checks(&on);
    let held: Vec<&str> = checks.iter().filter(|c| c.update && !c.select).map(|c| c.name.as_str()).collect();
    if !held.is_empty() {
        term::say(&format!("A new major version, not installed by --all (update <name> installs it): {}", held.join(", ")));
    }
    // A failed check runs too, so the run shows it and exits 1.
    let (picked, checks): (Vec<_>, Vec<_>) = on.into_iter().zip(checks).filter(|(_, c)| (c.update && c.select) || c.error.is_some()).unzip();
    if picked.is_empty() {
        term::say("Nothing to update.");
        return Ok(0);
    }
    // It asks nothing.
    run_with_keys(&picked, checks, &run::Opts { links: None, ..opts.clone() })
}

/// Runs the installs with Esc on the console able to cancel them. Exit 1 when one failed.
fn run_with_keys(picked: &[providers::P], checks: Vec<check::Check>, opts: &run::Opts) -> Result<i32> {
    let console = term::is_tty().then(term::Console::raw_keys);
    let out = run::run_updates(picked, Some(checks), opts, &mut console_key);
    drop(console);
    Ok(if out.ok { 0 } else { 1 })
}

/// `update --versions <name>`: the saved list at once, brought up to date in the background.
fn cli_versions(ps: &[providers::P], name: &str) -> Result<i32> {
    let p = find(ps, &[name])?.remove(0);
    let (saved, fresh) = versions::get(&p)?;
    for v in &saved.list {
        let mark = if saved.installed.as_deref() == Some(v.as_str()) { "  ← installed" } else { "" };
        println!("{}{mark}", term::sanitize(v));
    }
    if !fresh {
        versions::refresh_later(name);
    }
    Ok(0)
}

/// `update <name>[@<version>]...`: checks and installs those rows; exit 1 when one failed.
fn cli_run(ps: &[providers::P], words: &[&str], opts: &run::Opts) -> Result<i32> {
    let wanted: Vec<(&str, Option<&str>)> = words.iter().map(|w| w.split_once('@').map_or((*w, None), |(n, v)| (n, Some(v)))).collect();
    let picked = find(ps, &wanted.iter().map(|w| w.0).collect::<Vec<_>>())?;
    term::say("Checking...");
    // The version lists come beside the checks, not after them.
    let (mut checks, lists) = std::thread::scope(|s| {
        let lists: Vec<_> = picked.iter().zip(&wanted).map(|(p, w)| w.1.map(|_| s.spawn(|| providers::lookup(|| p.versions())))).collect();
        (providers::run_checks(&picked), lists.into_iter().map(|h| h.map(|h| h.join().unwrap())).collect::<Vec<_>>())
    });
    for ((c, list), (name, v)) in checks.iter_mut().zip(lists).zip(&wanted) {
        let (Some(v), Some(list)) = (v, list) else { continue };
        let list = list?;
        if !list.iter().any(|x| x == v) {
            bail!("{name} has no version {v}. Nearest: {}", nearest(&list, v).join(", "));
        }
        c.version = Some(v.to_string());
    }
    run_with_keys(&picked, checks, opts)
}

/// `update --clean-up <name>`: does the fix the menu's u key offers first for a program that is
/// installed more than once, after a y. Exit 1 when it failed or there is no safe fix, 2 when
/// there is no console to answer on.
fn cli_clean_up(ps: &[providers::P], name: &str, opts: &run::Opts) -> Result<i32> {
    let picked = find(ps, &[name])?;
    term::say("Checking...");
    let mut c = providers::run_checks(&picked).remove(0);
    if c.error.is_some() {
        term::say(&format!("{name}: {}", c.state_text()));
        return Ok(1);
    }
    let Some(copies) = c.copies.clone() else {
        term::say(&format!("update found no second copy of {name}, so there is nothing to clean up. It looks for one on winget rows with an id."));
        return Ok(0);
    };
    term::say(&format!("{}.", copies.text));
    let Some(fix) = copies.fix() else {
        term::say(match copies.choices[..] {
            [] => "The row has uninstall = false in your list, so update removes nothing.",
            _ => "There is no fix update can pick by itself. The menu's u key lists what it can remove, and Windows' Installed apps removes one by hand.",
        });
        return Ok(1);
    };
    // Such as a new major version, which the install of a clean-up would bring.
    if let (Some(w), copies::Removal::CleanUp { .. }) = (&c.warning, &fix.removal) {
        term::say(&format!("! {w}"));
    }
    term::say(&format!("{}. {}", fix.text, fix.detail));
    if !term::is_tty() {
        term::say("Run this in a console to say yes to it.");
        return Ok(2);
    }
    let console = term::Console::raw_keys();
    // A y typed during the check answers nothing.
    drop_keys();
    term::say("Go on? y does it, any other key leaves everything as it is.");
    let yes = loop {
        if let Event::Key(k) = crossterm::event::read()?
            && k.kind == KeyEventKind::Press
        {
            break k.code == crossterm::event::KeyCode::Char('y') && k.modifiers.is_empty();
        }
    };
    drop(console);
    if !yes {
        term::say("Nothing was changed.");
        return Ok(0);
    }
    (c.action, c.removal) = (Some(check::Action::Uninstall), Some(fix.removal.clone()));
    run_with_keys(&picked, vec![c], opts)
}

/// With no console (run from a pipe, or from a tool that captures the output), the menu opens
/// in a new Windows Terminal tab, or the open one comes to the front.
fn open_menu_tab(exe: &std::path::Path, force: bool) -> Result<i32> {
    if tab::focus_open_menu() {
        println!("Switched to the menu's tab, which was already open.");
        return Ok(0);
    }
    let wt = tool::which("wt.exe"); // allowed: Windows Terminal is an app alias on PATH, not in the system folder
    let Some(wt) = wt else {
        eprintln!("The menu needs a console. Use \"update --list\", \"update --all\" or \"update <name>\".");
        return Ok(2);
    };
    let mut c = std::process::Command::new(wt);
    c.args(["-w", "0", "new-tab", "--title", tab::TITLE, "--suppressApplicationTitle"]).arg(exe);
    if force {
        c.arg("--force");
    }
    c.spawn()?; // allowed: Windows Terminal opens the tab and stays open
    println!("Opened the menu in a new Windows Terminal tab.");
    Ok(0)
}

/// The menu, and the runs started from it. After a run the menu comes back, checking again
/// only the rows that ran. A run that worked goes straight back with its results at the top;
/// one that failed waits for a key so the error can be read. Either way the l key shows the
/// run again. q or Esc ends it.
/// Quitting always exits 0, even after a failed update the run already showed: Windows
/// Terminal closes a tab only on exit code 0.
fn menu_session(mut ps: Vec<providers::P>, opts: &run::Opts) -> Result<i32> {
    tab::set_title();
    let config = &opts.config;
    let paths =
        menu::Paths { cache: Some(state::last_checks()), winget_list: Some(state::winget_list()), disabled: Some(state::disabled()), config: config.clone() };
    let mut session = menu::Session::default();
    // The menu and its runs share the alternate screen, so quitting leaves the shell's history
    // as it was.
    let _console = term::Console::alt_screen();
    let mut stop_at = None;
    loop {
        let mut io = menu::Io::console();
        let mut next = std::mem::replace(&mut io.next_key, Box::new(|_| None));
        // An Esc meant to cancel a run that has just ended would quit the menu.
        io.next_key = Box::new(move |wait| next(wait).filter(|k| !run::late_stop(k, stop_at, std::time::Instant::now())));
        let choice = menu::show(&ps, io, &paths, &mut session);
        if std::mem::take(&mut session.discover) {
            session.flash = Some(discover_from_menu(config));
            // New rows show up at once; a list that no longer loads keeps the rows it had.
            match providers::load(config) {
                Ok(new) => ps = new,
                Err(e) => session.flash = Some(step::reason(&e)),
            }
            continue;
        }
        let Some(choice) = choice else { break };
        let (picked, checks): (Vec<_>, Vec<_>) = choice.into_iter().unzip();
        let out = run::run_updates(&picked, Some(checks), &run::Opts { from_menu: true, ..opts.clone() }, &mut console_key);
        // A stop key the run didn't read in time counts as one it did.
        stop_at = if drop_keys() { Some(std::time::Instant::now()) } else { out.stop_at };
        session.forget(&picked.iter().map(|p| p.meta().name.clone()).collect::<Vec<_>>());
        session.record(&out.results);
        session.last_log = Some(out.log.clone());
        if out.cancelled {
            session.flash = Some("cancelled · l shows the run".into());
            continue;
        }
        if out.ok {
            let done: Vec<String> = out.results.iter().map(|(n, r)| format!("{n} {r}")).collect();
            session.flash = Some(format!("{} · l shows the run", done.join(", ")));
            continue;
        }
        term::say("\nPress any key to go back to the menu (l there shows this again, and scrolls).");
        wait_key(stop_at);
    }
    Ok(0)
}

/// `update --discover`: finds programs the list doesn't cover and adds the ones the user picks.
/// `print`, or no console: prints the rows instead.
fn discover(config: &std::path::Path, print: bool) -> Result<i32> {
    term::say("Looking for installed programs...");
    let scan = discover::scan();
    if let Some(why) = &scan.left_out {
        eprintln!("{why}");
    }
    let cands = discover::candidates(&providers::entries(config)?, &scan.table, &scan.tools);
    if cands.is_empty() {
        println!("Your list already covers every program found.");
        return Ok(0);
    }
    if print || !term::is_tty() {
        for c in &cands {
            println!("{}", c.toml);
        }
        return Ok(0);
    }
    let console = term::Console::alt_screen();
    let added = pick_and_add(config, &cands);
    drop(console);
    match added? {
        Some(names) => println!("Added {names} to {}", config.display()),
        None => println!("Added nothing."),
    }
    Ok(0)
}

/// `update --install <word>...`, each word in turn: with a console, a word that could be several
/// programs opens the picker; without one, the programs are printed.
fn cli_install_new(config: &std::path::Path, words: &[String], opts: &run::Opts) -> Result<i32> {
    let tty = term::is_tty();
    // Raw keys for an install: made at its first key, and dropped as the next word's search
    // or tool starts. That search can then be stopped with Ctrl+C, and the picker after it, whose own
    // console turns raw keys off as it goes, leaves none behind that the next install would
    // take for its own.
    let raw: std::cell::RefCell<Option<term::Console>> = std::cell::RefCell::new(None);
    let search = |word: &str| {
        raw.borrow_mut().take();
        install_new::search(word)
    };
    let mut choose = |rows: &[discover::Candidate]| {
        // The picker's screen takes a background that isn't known as dark; the run after it is on
        // the shell's own screen again, in the colours it would have had.
        let theme = theme::name();
        let console = term::Console::alt_screen();
        // An Enter typed during the search would take the first row before it is seen.
        drop_keys();
        let picked = menu::pick(rows, menu::Io::console(), config, menu::Pick::One).map(|p| p[0]);
        drop(console);
        theme::take(theme);
        picked
    };
    let mut next_key = || {
        if tty {
            raw.borrow_mut().get_or_insert_with(term::Console::raw_keys);
        }
        console_key()
    };
    // A tool runs with no raw keys either, so Ctrl+C stops it. It is looked for on PATH as it
    // is now: an earlier word of the same command may have installed it.
    let tool = |exe: &str, args: &[String]| {
        raw.borrow_mut().take();
        tool::refresh_path();
        install_tool::run_tool(exe, args)
    };
    let mut say = |line: String| println!("{line}");
    let io = install_new::Io { search: &search, choose: if tty { Some(&mut choose) } else { None }, next_key: &mut next_key, tool: &tool, say: &mut say };
    install_new::run_all(config, words, opts, io)
}

/// The discover picker on the current screen, then the picked rows added. The names added, or
/// None when the user cancelled.
fn pick_and_add(config: &std::path::Path, cands: &[discover::Candidate]) -> Result<Option<String>> {
    // An Enter typed during the scan would add the first row before it is seen.
    drop_keys();
    let Some(picked) = menu::pick(cands, menu::Io::console(), config, menu::Pick::Many) else { return Ok(None) };
    let rows: Vec<&discover::Candidate> = picked.iter().map(|&i| &cands[i]).collect();
    discover::append(config, &rows)?;
    Ok(Some(rows.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")))
}

/// The + key of the menu: finds programs and adds the picked ones, on the menu's screen.
/// Returns the line the menu shows when it comes back.
fn discover_from_menu(config: &std::path::Path) -> String {
    term::raw("\x1b[2J\x1b[H");
    term::say("  Looking for installed programs...");
    let scan = discover::scan();
    let line = match providers::entries(config).map(|e| discover::candidates(&e, &scan.table, &scan.tools)) {
        Ok(c) if c.is_empty() => "your list already covers every program found".into(),
        Ok(c) => match pick_and_add(config, &c) {
            Ok(Some(names)) => format!("added {names}"),
            Ok(None) => "added nothing".into(),
            Err(e) => step::reason(&e),
        },
        Err(e) => step::reason(&e),
    };
    match scan.left_out {
        Some(why) => format!("{line}; {why}"),
        None => line,
    }
}

/// Drops the keys typed during a run, which the screen after it would take as its own. True
/// when a stop key was one of them. At most 500 events, whatever comes.
fn drop_keys() -> bool {
    let mut stop = false;
    for _ in 0..500 {
        // Not a wait of zero, which ends at the first record that is no event.
        if !crossterm::event::poll(Duration::from_millis(1)).unwrap_or(false) {
            break;
        }
        if let Ok(Event::Key(k)) = crossterm::event::read() {
            stop |= k.kind == KeyEventKind::Press && run::is_stop(&k);
        }
    }
    stop
}

/// A key pressed on the console, or None.
pub fn console_key() -> Option<KeyEvent> {
    if !term::is_tty() {
        return None;
    }
    // At most as many as a console keeps, whatever comes.
    for _ in 0..10_000 {
        if !crossterm::event::poll(Duration::ZERO).unwrap_or(false) {
            // A Shift going down also ends that wait, with the letter after it still there.
            if !term::input_waits() {
                return None;
            }
            continue;
        }
        if let Ok(Event::Key(k)) = crossterm::event::read()
            && k.kind == KeyEventKind::Press
        {
            return Some(k);
        }
    }
    None
}

/// Waits for a key. The mouse wheel comes as Up and Down on the alternate screen, so a try to
/// scroll doesn't count.
fn wait_key(stop_at: Option<std::time::Instant>) {
    use crossterm::event::KeyCode::{Down, End, Home, PageDown, PageUp, Up};
    loop {
        if let Ok(Event::Key(k)) = crossterm::event::read()
            && k.kind == KeyEventKind::Press
            && !matches!(k.code, Up | Down | PageUp | PageDown | Home | End)
            && !run::late_stop(&k, stop_at, std::time::Instant::now())
        {
            return;
        }
    }
}

/// The providers with these names, or an error naming every unknown one.
fn find(ps: &[providers::P], names: &[&str]) -> Result<Vec<providers::P>> {
    let unknown: Vec<&str> = names.iter().copied().filter(|n| !ps.iter().any(|p| p.meta().name == *n)).collect();
    if !unknown.is_empty() {
        bail!("no provider named {}. Known: {}", unknown.join(", "), ps.iter().map(|p| p.meta().name.as_str()).collect::<Vec<_>>().join(", "));
    }
    Ok(names.iter().map(|n| ps.iter().find(|p| p.meta().name == *n).unwrap().clone()).collect())
}

/// Up to 5 versions from `list` that share the longest start with `v`, so "2.47" finds 2.47.1.
pub(crate) fn nearest(list: &[String], v: &str) -> Vec<String> {
    let shared = |x: &String| x.chars().zip(v.chars()).take_while(|(a, b)| a == b).count();
    let best = list.iter().map(shared).max().unwrap_or(0);
    list.iter().filter(|x| shared(x) == best).take(5).cloned().collect()
}

fn print_table(checks: &[check::Check]) {
    let rows: Vec<[String; 4]> =
        checks.iter().map(|c| [c.name.clone(), c.installed_text().unwrap_or_default(), c.latest.clone().unwrap_or_default(), c.status()]).collect();
    let head = ["Name", "Installed", "Latest", "Status"].map(String::from);
    let w: Vec<usize> = (0..3).map(|i| rows.iter().chain([&head]).map(|r| term::chars(&r[i])).max().unwrap_or(0)).collect();
    let line = |r: &[String; 4]| format!("{:<a$} {:<b$} {:<c$} {}", r[0], r[1], r[2], r[3], a = w[0], b = w[1], c = w[2]);
    println!("{}", line(&head));
    println!("{}", line(&[0, 1, 2, 3].map(|i| "-".repeat(if i < 3 { w[i] } else { 6 }))));
    for r in &rows {
        println!("{}", line(r));
    }
}
