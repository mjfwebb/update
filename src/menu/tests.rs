//! The menu driven by scripted keys, with fake providers.

use super::views::*;
use super::*;
use crate::providers;
use crate::term::MAX_W;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

const FAKES: &str = r#"
[[provider]]
name = "fake-long"
kind = "fake"
installed = "< 3.21.0.65535"
latest = "4.0.3.65535"

[[provider]]
name = "fake-with-a-name-longer-than-its-column"
title = "Fake, long name"
kind = "fake"
installed = "1.0"
latest = "1.0"

[[provider]]
name = "fake-unknown"
kind = "fake"
installed = "1.0"

[[provider]]
name = "fake-newest"
kind = "fake"
installed = "2.0"
latest = "2.0"
list = ["2.0", "1.0"]

[[provider]]
name = "fake-current"
title = "Fake, current"
kind = "fake"
installed = "2.0"
latest = "2.0"

[[provider]]
name = "fake-major"
title = "Fake, new major version"
kind = "fake"
installed = "1.0"
latest = "2.0"
list = ["2.0", "1.5", "1.0", "0.9"]
notes_url = "https://example.invalid/releases/tag/v2.0"
marker = "MARKER"

[[provider]]
name = "fake-missing"
kind = "fake"
latest = "3.0"

[[provider]]
name = "fake-old"
title = "Fake, out of date"
kind = "fake"
installed = "1.0"
latest = "1.1"

[[provider]]
name = "fake-slow"
kind = "fake"
installed = "1.0"
latest = "1.1"
sleep_ms = 400

[[provider]]
name = "fake-wait"
title = "Fake, waiting"
kind = "fake"
installed = "1.0"
latest = "1.1"
gate = "WAIT"

[[provider]]
name = "fake-counted"
kind = "fake"
installed = "1.0"
latest = "1.1"
gate = "GATE"

[[provider]]
name = "fake-carried"
kind = "fake"
installed = "1.0"
latest = "1.1"
sleep_ms = 500

[[provider]]
name = "fake-filelink"
kind = "fake"
installed = "1.0"
latest = "1.0"
notes_url = "file:///C:/Windows/System32/calc.exe"

[[provider]]
name = "fake-httplink"
kind = "fake"
installed = "1.0"
latest = "1.0"
notes_url = "http://example.invalid/releases"

[[provider]]
name = "check-throws"
kind = "fake"
fail_check = "page layout changed"

[[provider]]
name = "fake-shared"
title = "Fake, installed twice"
kind = "fake"
installed = "2.0"
latest = "2.0"
twice = "shared"
marker = "MARKER"

[[provider]]
name = "fake-separate"
kind = "fake"
installed = "2.0"
latest = "2.0"
twice = "separate"
list = ["2.0"]
marker = "MARKER"

[[provider]]
name = "fake-norepair"
kind = "fake"
installed = "2.0"
latest = "2.0"
twice = "separate"
marker = "MARKER"

[[provider]]
name = "fake-apart"
kind = "fake"
installed = "2.0"
latest = "2.0"
twice = "unknown"
marker = "MARKER"
"#;

/// A test's own folder, removed when it ends.
pub struct Dir(pub PathBuf);
impl Dir {
    pub fn new(tag: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("update-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fakes(dir: &Dir, names: &[&str]) -> Vec<P> {
    let f = dir.0.join("providers.toml");
    let toml_path = |name: &str| dir.0.join(name).to_string_lossy().replace('\\', "\\\\");
    std::fs::write(&f, FAKES.replace("MARKER", &toml_path("marker.txt")).replace("GATE", &toml_path("gate")).replace("WAIT", &toml_path("wait"))).unwrap();
    providers::load(&f).unwrap().into_iter().filter(|p| names.contains(&p.meta().name.as_str())).collect()
}

fn key(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
}
fn code(c: KeyCode) -> KeyEvent {
    KeyEvent::new(c, KeyModifiers::NONE)
}

struct Run {
    out: Option<Vec<(P, Check)>>,
    /// Every frame drawn, without colours.
    screens: Vec<String>,
    opened: Vec<String>,
    /// Everything written, escapes and all.
    raw: String,
}

impl Run {
    fn last(&self) -> &str {
        self.screens.last().map(String::as_str).unwrap_or("")
    }
    fn names(&self) -> Vec<String> {
        self.out.as_ref().map(|v| v.iter().map(|(p, _)| p.meta().name.clone()).collect()).unwrap_or_default()
    }
}

/// Fails a menu test that waits for a screen that never comes (a key it needed was used up, or a
/// check never came back) instead of leaving it to hang the whole run.
fn fail_if_stuck(start: std::time::Instant, screens: &[String]) {
    if start.elapsed() > std::time::Duration::from_secs(10) {
        panic!("the menu was still open after 10 s; its last screen:\n{}", screens.last().map(String::as_str).unwrap_or(""));
    }
}

/// Drives the menu with `keys`, each sent once every check has come back. `height` 0 draws the
/// whole list.
fn drive(ps: &[P], keys: Vec<KeyEvent>, paths: &Paths, height: usize) -> Run {
    drive_with(ps, keys, paths, height, &mut Session::default())
}

fn drive_with(ps: &[P], keys: Vec<KeyEvent>, paths: &Paths, height: usize, session: &mut Session) -> Run {
    drive_sized(ps, keys, paths, 120, height, session)
}

fn drive_sized(ps: &[P], keys: Vec<KeyEvent>, paths: &Paths, width: usize, height: usize, session: &mut Session) -> Run {
    let raw = Rc::new(RefCell::new(String::new()));
    let r1 = raw.clone();
    let screens = Rc::new(RefCell::new(Vec::<String>::new()));
    let opened = Rc::new(RefCell::new(Vec::<String>::new()));
    let keys = RefCell::new(VecDeque::from(keys));
    let (s1, s2, o1) = (screens.clone(), screens.clone(), opened.clone());
    let start = std::time::Instant::now();
    // fake-wait's check ends only once a screen shows every other row's result, so that screen
    // is drawn however slow the machine.
    let (wait_gate, all_but_one) = (paths.config.with_file_name("wait"), format!("checking {} of {}", ps.len().saturating_sub(1), ps.len()));
    let _ = std::fs::remove_file(&wait_gate);
    let io = Io {
        next_key: Box::new(move |wait| {
            fail_if_stuck(start, &s1.borrow());
            if s1.borrow().last().is_some_and(|s| s.contains(&all_but_one)) {
                let _ = std::fs::write(&wait_gate, "");
            }
            let ready = s1.borrow().last().is_some_and(|s| !s.contains("checking"));
            let k = if ready { keys.borrow_mut().pop_front() } else { None };
            if k.is_none() {
                std::thread::sleep(wait.min(std::time::Duration::from_millis(5)));
            }
            k
        }),
        write: Box::new(move |t| {
            r1.borrow_mut().push_str(t);
            if t.contains("\x1b[H") {
                s2.borrow_mut().push(crate::term::strip_ansi(t));
            }
        }),
        size: Box::new(move || (width, height)),
        open: Box::new(move |u| {
            o1.borrow_mut().push(u.to_string());
            Ok(())
        }),
    };
    let out = show(ps, io, paths, session);
    let screens = screens.borrow().clone();
    let opened = opened.borrow().clone();
    let raw = raw.borrow().clone();
    Run { out, screens, opened, raw }
}

fn paths(dir: &Dir) -> Paths {
    Paths { cache: None, winget_list: None, disabled: Some(dir.0.join("disabled.json")), config: dir.0.join("providers.toml") }
}

#[test]
fn every_row_fills_in_and_none_is_selected() {
    let d = Dir::new("menu-fill");
    let ps = fakes(&d, &["fake-current", "fake-old", "check-throws"]);
    let r = drive(&ps, vec![key('q')], &paths(&d), 0);
    assert!(r.out.is_none());
    let s = r.last();
    assert!(s.contains("update  3 providers") && s.contains("1 update · checked"), "{s}");
    assert!(s.contains("check failed: page layout changed"), "{s}");
    // The cursor is on that row, which has no key of its own: the panel has no line for them.
    assert!(!s.contains("Keys"), "{s}");
    assert!(s.contains(" update") && s.contains(" current"), "{s}");
    assert!(!s.contains("✓"), "{s}");
    assert!(s.contains("list:") && !s.contains("+ adds"), "{s}");
}

#[test]
fn plus_ends_the_menu_and_asks_for_the_discover_picker() {
    let dir = Dir::new("plus");
    let mut session = Session::default();
    let ps = fakes(&dir, &["fake-current"]);
    let r = drive_sized(&ps, vec![key('+')], &paths(&dir), 100, 40, &mut session);
    assert!(r.out.is_none() && session.discover);
}

#[test]
fn enter_with_nothing_selected_updates_the_row_under_the_cursor() {
    let d = Dir::new("menu-enter");
    let ps = fakes(&d, &["fake-current", "fake-old"]);
    let r = drive(&ps, vec![code(KeyCode::Down), code(KeyCode::Enter)], &paths(&d), 0);
    assert_eq!(r.names(), ["fake-old"]);
    assert!(r.screens.iter().any(|s| s.contains("enter  update fake-old")));
    // The check is the fresh one, ready for the install.
    assert_eq!(r.out.unwrap()[0].1.latest.as_deref(), Some("1.1"));
}

#[test]
fn enter_on_an_up_to_date_row_says_so_and_runs_nothing() {
    let d = Dir::new("menu-enter-current");
    let ps = fakes(&d, &["fake-current", "fake-old"]);
    let r = drive(&ps, vec![code(KeyCode::Enter), key('q')], &paths(&d), 0);
    assert!(r.out.is_none(), "nothing ran");
    assert!(r.screens.iter().any(|s| s.contains("fake-current is up to date")), "{}", r.last());
    // Selected, it still runs: space is a choice made on purpose.
    let r = drive(&ps, vec![key(' '), code(KeyCode::Enter)], &paths(&d), 0);
    assert_eq!(r.names(), ["fake-current"]);
}

#[test]
fn a_row_that_failed_in_the_last_run_keeps_the_failure_after_its_check() {
    let d = Dir::new("menu-failed-kept");
    let ps = fakes(&d, &["fake-current", "fake-old", "check-throws"]);
    let mut session = Session::default();
    session.failed.insert("fake-current".into(), "boom".into());
    // A row whose check failed shows that error, not the run's.
    session.failed.insert("check-throws".into(), "bang".into());
    let cache = d.0.join("checks.json");
    let keys = vec![code(KeyCode::Down), key('q')];
    let r = drive_with(&ps, keys, &Paths { cache: Some(cache.clone()), ..paths(&d) }, 0, &mut session);
    let s = r.last();
    assert!(s.contains("the last run failed: boom"), "{s}");
    assert_eq!(s.matches("failed: boom").count(), 1, "only the row that failed: {s}");
    assert!(!r.screens.iter().any(|s| s.contains("bang")), "{s}");
    // The failure is the session's: the saved check is the check alone.
    let saved = std::fs::read_to_string(&cache).unwrap();
    assert!(saved.contains("fake-current") && !saved.contains("boom"), "{saved}");
}

#[test]
fn a_run_keeps_each_rows_failure_until_the_row_ends_well() {
    use crate::run::Ended;
    let mut session = Session::default();
    for n in ["a", "b", "c"] {
        session.failed.insert(n.into(), "y".into());
    }
    session.record(&[("a".into(), Ended::Updated), ("b".into(), Ended::Skipped), ("c".into(), Ended::Failed("w".into())), ("d".into(), Ended::UpToDate)]);
    let want: BTreeMap<String, String> = [("b", "y"), ("c", "w")].map(|(k, v)| (k.to_string(), v.to_string())).into();
    assert_eq!(session.failed, want);
}

#[test]
fn enter_on_a_row_not_installed_installs_it() {
    let d = Dir::new("menu-enter-missing");
    let ps = fakes(&d, &["fake-missing", "fake-old"]);
    let r = drive(&ps, vec![code(KeyCode::Enter)], &paths(&d), 0);
    assert!(r.screens.iter().any(|s| s.contains("enter  install fake-missing")), "{}", r.last());
    let out = r.out.unwrap();
    assert_eq!(out[0].1.action, Some(crate::check::Action::Install));
    // An installed row picked with it only updates.
    let r = drive(&ps, vec![key(' '), code(KeyCode::Down), key(' '), code(KeyCode::Enter)], &paths(&d), 0);
    let actions: Vec<_> = r.out.unwrap().iter().map(|(_, c)| c.action).collect();
    assert_eq!(actions, [Some(crate::check::Action::Install), None]);
}

#[test]
fn page_keys_and_home_and_end_stop_at_the_ends() {
    let d = Dir::new("menu-page");
    let ps = fakes(&d, &["fake-current", "fake-major", "fake-old"]);
    let names = |keys: Vec<KeyEvent>| drive(&ps, keys, &paths(&d), 0).names();
    assert_eq!(names(vec![code(KeyCode::End), code(KeyCode::Enter)]), ["fake-old"]);
    assert_eq!(names(vec![code(KeyCode::End), code(KeyCode::Home), code(KeyCode::Down), code(KeyCode::Enter)]), ["fake-major"]);
    assert_eq!(names(vec![code(KeyCode::PageDown), code(KeyCode::Enter)]), ["fake-old"]);
    assert_eq!(names(vec![code(KeyCode::End), code(KeyCode::PageUp), code(KeyCode::Down), code(KeyCode::Enter)]), ["fake-major"]);
}

#[test]
fn ctrl_c_quits_from_any_screen_of_the_menu() {
    let d = Dir::new("menu-ctrl-c");
    let ps = fakes(&d, &["fake-major"]);
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    for keys in [vec![ctrl_c], vec![key('v'), ctrl_c], vec![key('/'), ctrl_c], vec![key('u'), ctrl_c]] {
        let r = drive(&ps, keys, &paths(&d), 0);
        assert!(r.out.is_none());
    }
}

#[test]
fn space_selects_rows_and_enter_updates_those() {
    let d = Dir::new("menu-space");
    let ps = fakes(&d, &["fake-current", "fake-major", "fake-old"]);
    let r = drive(&ps, vec![key(' '), code(KeyCode::Down), code(KeyCode::Down), key(' '), code(KeyCode::Enter)], &paths(&d), 0);
    assert_eq!(r.names(), ["fake-current", "fake-old"]);
    assert!(r.screens.iter().any(|s| s.contains("update 2 selected")));
    // The mark is on the two rows picked, and on no other.
    let picked = r.screens.iter().rfind(|s| s.contains("update 2 selected")).unwrap();
    let marked: Vec<&str> = picked.lines().filter(|l| l.contains("✓")).collect();
    assert!(marked.len() == 2 && marked[0].contains("fake-current") && marked[1].contains("fake-old"), "{picked}");
}

#[test]
fn slash_filters_the_rows_and_enter_updates_the_one_shown() {
    let d = Dir::new("menu-filter");
    let ps = fakes(&d, &["fake-current", "fake-major", "fake-old"]);
    let keys = vec![key('/'), key('O'), key('l'), key('d'), code(KeyCode::Enter), code(KeyCode::Down), code(KeyCode::Enter)];
    let r = drive(&ps, keys, &paths(&d), 0);
    assert_eq!(r.names(), ["fake-old"], "Down stays on the one row shown");
    let typed = r.screens.iter().find(|s| s.contains("/ Old▏")).expect("the filter shows as it is typed");
    assert!(typed.contains("1 of 3 shown") && !typed.contains("fake-current"), "{typed}");
    assert!(typed.contains("esc clear it"), "{typed}");
}

#[test]
fn a_filter_with_no_match_keeps_the_keys_safe_and_esc_clears_it() {
    let d = Dir::new("menu-filter-none");
    let ps = fakes(&d, &["fake-current", "fake-old"]);
    // q while typing is text, not quit.
    let keys = vec![key('/'), key('q'), key('z'), code(KeyCode::Enter), code(KeyCode::Enter), key(' '), code(KeyCode::Esc), key('q')];
    let r = drive(&ps, keys, &paths(&d), 0);
    assert!(r.out.is_none(), "nothing ran");
    assert!(r.screens.iter().any(|s| s.contains("no program matches \"qz\" · Esc clears the filter")));
    assert!(!r.screens.iter().any(|s| s.contains("✓")), "space selected a hidden row");
    // Enter does nothing here, so its key is filled in the faint colour, never the accent.
    let none = r.raw.split("\x1b[H").filter(|f| f.contains("nothing matches")).collect::<Vec<_>>().join("");
    assert!(none.contains(&format!("{} enter ", rgb(pal::FAINT, 48))) && !none.contains(&format!("{} enter ", rgb(pal::ACCENT, 48))), "{none:?}");
    assert!(r.last().contains("list:"), "Esc cleared the filter: {}", r.last());
}

#[test]
fn a_with_a_filter_selects_only_the_rows_shown() {
    let d = Dir::new("menu-filter-a");
    let ps = fakes(&d, &["fake-current", "fake-old"]);
    // Nothing selected: Enter on the up-to-date row runs nothing, and q ends the menu.
    let keys = vec![key('/'), key('c'), key('u'), key('r'), code(KeyCode::Enter), key('a'), code(KeyCode::Esc), code(KeyCode::Enter), key('q')];
    let r = drive(&ps, keys, &paths(&d), 0);
    assert!(r.out.is_none(), "fake-old was selected while filtered out: {:?}", r.names());
}

#[test]
fn a_selects_updates_except_a_new_major_version_and_n_clears() {
    let d = Dir::new("menu-a");
    let ps = fakes(&d, &["fake-current", "fake-major", "fake-old"]);
    let r = drive(&ps, vec![key('a'), code(KeyCode::Enter)], &paths(&d), 0);
    assert_eq!(r.names(), ["fake-old"]);
    let r = drive(&ps, vec![key('a'), key('n'), key(' '), code(KeyCode::Enter)], &paths(&d), 0);
    assert_eq!(r.names(), ["fake-current"], "n cleared fake-old");
}

#[test]
fn the_last_runs_result_shows_until_the_check_comes_back_and_the_new_one_is_saved() {
    let d = Dir::new("menu-cache");
    let ps = fakes(&d, &["fake-old"]);
    let cache = d.0.join("last.json");
    std::fs::write(&cache, r#"{"fake-old":{"Title":"Fake, out of date","Installed":"0.5","Latest":"0.9","Update":true}}"#).unwrap();
    let p = Paths { cache: Some(cache.clone()), ..paths(&d) };
    let r = drive(&ps, vec![key('q')], &p, 0);
    assert!(r.screens[0].contains("0.5") && r.screens[0].contains("last run, checking again"), "{}", r.screens[0]);
    // Until then the row is faint from its name on: no bold, and no green for its update.
    let first = r.raw.split("\x1b[H").nth(1).unwrap();
    let row = first.lines().find(|l| l.contains("mfake-old")).unwrap();
    let (_, from_name) = row.split_once(&format!("{}\x1b[22mfake-old", rgb(pal::FAINT, 38))).unwrap_or_else(|| panic!("the name is faint: {row:?}"));
    assert!(from_name.contains("0.9") && !from_name.contains("\x1b[1m") && !from_name.contains(&rgb(pal::GREEN, 38)), "{row:?}");
    assert!(r.last().contains("1.0") && r.last().contains("1.1"));
    let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&cache).unwrap()).unwrap();
    assert_eq!(saved["fake-old"]["Installed"], "1.0");
    assert!(saved["fake-old"].get("Data").is_none());
}

#[test]
fn o_opens_the_release_notes_of_the_row_under_the_cursor() {
    let d = Dir::new("menu-o");
    let ps = fakes(&d, &["fake-major", "fake-old"]);
    let r = drive(&ps, vec![key('o'), code(KeyCode::Down), key('o'), key('q')], &paths(&d), 0);
    assert_eq!(r.opened, ["https://example.invalid/releases/tag/v2.0"]);
    assert!(r.screens.iter().any(|s| s.contains("fake-old has no release notes link")));
}

#[test]
fn o_opens_only_web_links() {
    let d = Dir::new("menu-o-file");
    let ps = fakes(&d, &["fake-filelink"]);
    let r = drive(&ps, vec![key('o'), key('q')], &paths(&d), 0);
    assert!(r.opened.is_empty());
    assert!(r.screens.iter().any(|s| s.contains("isn't a web link")));
}

#[test]
fn o_upgrades_an_http_link_to_https() {
    let d = Dir::new("menu-o-http");
    let ps = fakes(&d, &["fake-httplink"]);
    let r = drive(&ps, vec![key('o'), key('q')], &paths(&d), 0);
    assert_eq!(r.opened, ["https://example.invalid/releases"]);
}

#[test]
fn v_lists_versions_from_the_installed_one_and_enter_picks_one() {
    let d = Dir::new("menu-v");
    let ps = fakes(&d, &["fake-major", "fake-old"]);
    let r = drive(&ps, vec![key('v'), code(KeyCode::Down), code(KeyCode::Enter)], &paths(&d), 0);
    let out = r.out.unwrap();
    assert_eq!(out[0].1.version.as_deref(), Some("0.9"));
    let list = r.screens.iter().find(|s| s.contains("pick a version of fake-major")).unwrap();
    assert!(list.contains("installed") && list.contains("latest") && list.contains("4 versions"), "{list}");
    // Its panel starts with the row's title and name, as the main screen's does.
    assert!(list.lines().any(|l| l.trim_start().starts_with("Fake, new major version ") && l.trim_end().ends_with("  fake-major")), "{list}");
    // Esc goes back; a row with no versions says so.
    let r = drive(&ps, vec![key('v'), code(KeyCode::Esc), code(KeyCode::Down), key('v'), key('q')], &paths(&d), 0);
    assert!(r.out.is_none());
    assert!(r.screens.iter().any(|s| s.contains("fake-old can't pick a version")));
}

#[test]
fn u_asks_first_and_only_y_uninstalls() {
    let d = Dir::new("menu-u");
    let ps = fakes(&d, &["fake-major", "fake-old"]);
    let r = drive(&ps, vec![key('u'), key('y')], &paths(&d), 0);
    assert!(r.screens.iter().any(|s| s.contains("uninstall fake-major 1.0?")));
    assert!(r.raw.contains(&format!("{} y ", rgb(pal::RED, 48))), "the y of the question is filled in red");
    assert_eq!(r.out.unwrap()[0].1.action, Some(crate::check::Action::Uninstall));
    let r = drive(&ps, vec![key('u'), key('n'), code(KeyCode::Down), key('u'), key('q')], &paths(&d), 0);
    assert!(r.out.is_none());
    assert!(r.screens.iter().any(|s| s.contains("kept fake-major")));
    assert!(r.screens.iter().any(|s| s.contains("fake-old can't be uninstalled from here")));
}

#[test]
fn u_on_a_program_installed_twice_offers_the_fix_first() {
    use crate::copies::Removal;
    let d = Dir::new("menu-copies");
    let ps = fakes(&d, &["fake-shared"]);
    let r = drive(&ps, vec![key('u'), code(KeyCode::Enter)], &paths(&d), 0);
    assert!(r.screens[r.screens.len() - 2].contains("Fake is installed twice in the same folder · press u to fix"), "{}", r.screens[0]);
    let list = r.last();
    assert!(list.contains("❯  Clean up: uninstall both, then install 2.0 once") && list.contains("Uninstall Fake completely"), "{list}");
    let c = &r.out.unwrap()[0].1;
    assert_eq!((c.action, &c.removal), (Some(crate::check::Action::Uninstall), &Some(Removal::CleanUp { version: "2.0".into() })));
    // The old copy goes with one Enter. Another choice asks first, and any key but y keeps all.
    let mut ps_none = fakes(&d, &["fake-norepair"]);
    let ps = fakes(&d, &["fake-separate"]);
    let picked = |keys: Vec<KeyEvent>| drive(&ps, keys, &paths(&d), 0).out.map(|o| o[0].1.removal.clone().unwrap());
    let (down, enter) = (code(KeyCode::Down), code(KeyCode::Enter));
    let one = |version: &str, left: &str, repair: Option<&str>| {
        Some(Removal::One { version: version.into(), left: left.into(), repair: repair.map(|v| crate::copies::Repair { version: v.into(), args: Vec::new() }) })
    };
    assert_eq!(picked(vec![key('u'), enter]), one("1.0", "2.0", Some("2.0")));
    // Where the copy that stays can't be repaired, the old one asks too.
    let ps_list = std::mem::take(&mut ps_none);
    let r = drive(&ps_list, vec![key('u'), enter, key('n'), key('q')], &paths(&d), 0);
    assert!(r.out.is_none() && r.screens.iter().any(|s| s.contains("uninstall fake-norepair 1.0?")), "{}", r.last());
    assert_eq!(picked(vec![key('u'), down, enter, key('y')]), one("2.0", "1.0", None));
    assert_eq!(picked(vec![key('u'), down, enter, enter, key('q')]), None);
    assert_eq!(picked(vec![key('u'), down, down, down, enter, key('y')]), Some(Removal::All));
    assert_eq!(picked(vec![key('u'), code(KeyCode::Esc), key('q')]), None);
    // With no safe fix, nothing goes without the question.
    let ps = fakes(&d, &["fake-apart"]);
    let r = drive(&ps, vec![key('u'), enter, key('n'), key('q')], &paths(&d), 0);
    assert!(r.out.is_none());
    assert!(!r.raw.contains("press u to fix"));
    assert!(r.screens.iter().any(|s| s.contains("uninstall fake-apart completely?")));
}

#[test]
fn d_disables_a_row_which_stays_off_and_e_turns_it_back_on() {
    let d = Dir::new("menu-d");
    let ps = fakes(&d, &["fake-major", "fake-old"]);
    let p = paths(&d);
    let r = drive(&ps, vec![code(KeyCode::Down), key('d'), key('q')], &p, 0);
    assert!(r.last().contains("disabled fake-old"), "{}", r.last());
    assert_eq!(read_disabled(p.disabled.as_deref()).unwrap(), ["fake-old"]);
    // Next start: the row is gone, and e lists it.
    let r = drive(&ps, vec![key('e'), code(KeyCode::Esc), key('q')], &p, 0);
    assert!(!r.screens[0].contains("fake-old  "), "{}", r.screens[0]);
    assert!(r.screens[0].contains("enable (1 off)"));
    assert!(r.screens.iter().any(|s| s.contains("disabled providers") && s.contains("enable fake-old")));
    let r = drive(&ps, vec![key('e'), code(KeyCode::Enter), key('q')], &p, 0);
    assert!(read_disabled(p.disabled.as_deref()).unwrap().is_empty());
    assert!(r.last().contains("fake-old") && r.last().contains("1.1"), "{}", r.last());
    // A disabled list that won't parse is shown, and d leaves it as it is.
    let broken = "[\"fake-old\",";
    std::fs::write(p.disabled.as_ref().unwrap(), broken).unwrap();
    let r = drive(&ps, vec![code(KeyCode::Down), key('d'), key('q')], &p, 0);
    assert!(r.screens.iter().any(|s| s.contains("disabled.json doesn't parse: fix or delete it")));
    assert!(r.screens.iter().any(|s| s.contains("not saved: disabled.json doesn't parse")));
    assert_eq!(std::fs::read_to_string(p.disabled.as_ref().unwrap()).unwrap(), broken);
    // One that can't be read says so, not that it doesn't parse.
    std::fs::remove_file(p.disabled.as_ref().unwrap()).unwrap();
    std::fs::create_dir(p.disabled.as_ref().unwrap()).unwrap();
    let r = drive(&ps, vec![key('q')], &p, 0);
    assert!(r.screens.iter().any(|s| s.contains("disabled.json can't be read (")), "{}", r.screens[0]);
    std::fs::remove_dir(p.disabled.as_ref().unwrap()).unwrap();
    std::fs::write(p.disabled.as_ref().unwrap(), broken).unwrap();
    // The last row can't go.
    let one = fakes(&d, &["fake-old"]);
    let r = drive(&one, vec![key('d'), key('q')], &p, 0);
    assert!(r.last().contains("can't disable the last provider"));
}

#[test]
fn the_key_bar_wraps_whole_keys_and_cuts_none() {
    let d = Dir::new("menu-bar");
    let ps = fakes(&d, &["fake-old"]);
    let order = [
        "enter  update fake-old",
        "space select",
        "a all updates",
        "n none",
        "↑↓ move",
        "/ filter",
        "d disable",
        "e enable (0 off)",
        "r recheck",
        "l last run",
        "+ add programs",
        "q quit",
    ];
    let mut heights = Vec::new();
    for width in [30, 50, 80, 120] {
        let r = drive_sized(&ps, vec![key('q')], &paths(&d), width, 0, &mut Session::default());
        let s = r.last();
        let bar: Vec<&str> = s.lines().skip_while(|l| !l.contains("enter  update")).collect();
        let text = bar.join("\n");
        // Every key is whole and in order, and no line passes the window.
        let at: Vec<usize> = order.iter().map(|k| text.find(k).unwrap_or_else(|| panic!("{width}: {k} missing or cut: {s}"))).collect();
        assert!(at.is_sorted(), "{width}: {text}");
        // Trimmed, a line is without its indent of 2, which stays free at the right end too.
        assert!(!text.contains('…') && bar.iter().all(|l| l.trim().chars().count() <= width.min(MAX_W) - 4), "{width}: {text}");
        heights.push(bar.len());
    }
    assert!(heights.is_sorted_by(|a, b| a >= b) && heights[0] > heights[3] && heights[3] == 2, "a narrower window gives more lines: {heights:?}");
}

#[test]
fn the_key_enter_is_filled_and_the_line_keeps_its_own_background() {
    let s = Screen::new(80, 0);
    let bar = s.key_bar(&[(Key::Main, "enter", "go".into()), (Key::Strong, "esc", "back".into()), (Key::Quiet, "q", "quit".into())]);
    assert_eq!(crate::term::strip_ansi(&bar[0]).trim_end(), "   enter  go   esc back   q quit");
    // The fill starts before the key and ends after it, back to no background.
    let fill = rgb(pal::ACCENT, 48);
    let (before, after) = bar[0].split_once(&fill).expect("the key has a fill");
    assert!(!before.contains("enter") && after.starts_with(" enter \x1b[49m"), "{:?}", bar[0]);
    // On a line with a background, the fill ends by going back to it.
    let on_panel = s.line(&[filled("y", pal::RED), seg(" yes", pal::DIM)], Some(pal::PANEL_BG), 0);
    assert!(on_panel.contains(&format!("{} y {}", rgb(pal::RED, 48), rgb(pal::PANEL_BG, 48))), "{on_panel:?}");
    // Enter with nothing to do is filled in the faint colour.
    let off = s.key_bar(&[(Key::Off, "enter", "nothing matches".into())]);
    assert!(off[0].contains(&rgb(pal::FAINT, 48)) && !off[0].contains(&fill), "{:?}", off[0]);
}

#[test]
fn a_cell_of_two_colours_is_cut_and_padded_as_one() {
    let parts = [seg("1.0 → ", pal::DIM), bold("2.0", pal::GREEN)];
    let text = |segs: &[Seg]| segs.iter().map(|s| s.t.as_str()).collect::<String>();
    let whole = cells(&parts, 12);
    assert_eq!(text(&whole), "1.0 → 2.0   ");
    assert!(whole[0].t == "1.0 → " && whole[1].t == "2.0" && whole[1].b && whole[1].c == pal::GREEN, "each part keeps its text and colour");
    // Cut in the second part, then in the first: the width holds, with a column of space kept.
    assert_eq!(text(&cells(&parts, 9)), "1.0 → 2… ");
    let short = cells(&parts, 5);
    assert_eq!((text(&short).as_str(), short[1].t.as_str()), ("1.0… ", ""));
    assert_eq!(text(&cells(&[], 4)), "    ");
}

#[test]
fn a_narrow_window_drops_the_version_column_and_a_wide_one_stops_at_100() {
    let d = Dir::new("menu-widths");
    let ps = fakes(&d, &["fake-current", "fake-old", "fake-major"]);
    let r = drive_sized(&ps, vec![key('q')], &paths(&d), 50, 0, &mut Session::default());
    let s = r.last();
    assert!(!s.contains("VERSION") && !s.contains("INSTALLED") && s.contains("STATUS"), "{s}");
    assert!(s.contains(" update") && s.contains(" current") && s.contains("checked"), "rows keep their status and the title its time: {s}");
    assert!(s.contains("Version   "), "the details panel keeps the version: {s}");
    assert!(!s.contains("providers"), "the count of rows goes: {s}");
    let r = drive_sized(&ps, vec![key('q')], &paths(&d), 200, 0, &mut Session::default());
    let s = r.last();
    assert!(s.lines().all(|l| l.trim().chars().count() <= MAX_W), "{s}");
    // Centred: the title starts after a margin of (200 - 100) / 2, plus its own 2.
    let title = s.lines().find(|l| l.contains("3 providers")).unwrap();
    assert_eq!(title.find("update"), Some(52), "{title}");
}

#[test]
fn versions_take_two_columns_when_both_fit_and_one_when_not() {
    let d = Dir::new("menu-versions");
    // fake-long's versions need 23 and 13 columns: with the prefix, the names and the status, 68.
    let long = fakes(&d, &["fake-long", "fake-old"]);
    let r = drive_sized(&long, vec![key('q')], &paths(&d), 68, 0, &mut Session::default());
    let s = r.last();
    assert!(s.contains("INSTALLED              AVAILABLE    STATUS"), "{s}");
    let row = |s: &str, name: &str| s.lines().find(|l| l.contains(name) && l.contains("update")).unwrap_or_default().to_string();
    assert!(row(s, "fake-long").contains("3.21.0.65535 or older  4.0.3.65535  major update"), "{s}");
    assert!(row(s, "fake-old").contains("1.0                    1.1          update"), "{s}");
    // One column less, and the two become one "a → b" column, cut to the room the row has.
    let r = drive_sized(&long, vec![key('q')], &paths(&d), 67, 0, &mut Session::default());
    let s = r.last();
    assert!(s.contains("VERSION") && !s.contains("INSTALLED"), "{s}");
    assert!(row(s, "fake-old").contains("1.0 → 1.1"), "{s}");
    assert!(row(s, "fake-long").contains("3.21.0.65535 or older → 4.0.3.655… major update"), "{s}");
    assert!(s.contains("Version   3.21.0.65535 or older → 4.0.3.65535"), "the details panel has it whole: {s}");
}

#[test]
fn the_version_layout_follows_the_widest_values() {
    let c = |i: Option<&str>, l: &str, update: bool| Check { installed: i.map(Into::into), latest: Some(l.into()), update, select: true, ..Default::default() };
    let short = [c(Some("1.0"), "1.1", true), c(Some("2.0"), "2.0", false)];
    // Short versions: both columns are as wide as their headings, and fit from 60 columns.
    assert_eq!(Versions::pick(short.iter(), 10, 60), Versions::Two(11, 11));
    assert_eq!(Versions::pick(short.iter(), 10, 59), Versions::None);
    // A name column 8 wider leaves no room for two at 60: one column, as wide as "1.0 → 1.1".
    assert_eq!(Versions::pick(short.iter(), 18, 60), Versions::One(11));
    assert_eq!(Versions::pick(short.iter(), 18, 61), Versions::Two(11, 11));
    // A row not installed puts the version an install brings in the second column.
    let missing = [c(None, "3.0.0.0.0.0", false)];
    assert_eq!(Versions::pick(missing.iter(), 10, 100), Versions::Two(11, 13));
    assert_eq!(Versions::pick([].iter(), 10, 100), Versions::Two(11, 11));
}

#[test]
fn a_row_with_something_to_do_stands_out_and_a_new_major_version_is_amber() {
    let d = Dir::new("menu-rows");
    let ps = fakes(&d, &["fake-current", "fake-major", "fake-old", "check-throws"]);
    let r = drive(&ps, vec![code(KeyCode::Down), key('q')], &paths(&d), 0);
    let frame = r.raw.rsplit("\x1b[H").next().unwrap();
    let line = |name: &str| frame.lines().find(|l| l.contains(&format!("m{name}"))).unwrap_or_else(|| panic!("no row {name}: {}", r.last())).to_string();
    let (bold_on, bold_off) = ("\x1b[1m", "\x1b[22m");
    for name in ["fake-old", "fake-major", "check-throws"] {
        assert!(line(name).contains(&format!("{}{bold_on}{name}", rgb(pal::WHITE, 38))), "{name} is bold: {:?}", line(name));
    }
    assert!(line("fake-current").contains(&format!("{}{bold_off}fake-current", rgb(pal::TEXT, 38))), "{:?}", line("fake-current"));
    assert!(line("fake-current").contains(&format!("{}{bold_off}current", rgb(pal::FAINT, 38))), "{:?}", line("fake-current"));
    // The newer version and the status of a held row are amber; of a plain update, green.
    let plain = crate::term::strip_ansi(&line("fake-major"));
    assert!(plain.contains("major update !"), "a held row keeps the mark of its warning: {plain}");
    assert!(
        line("fake-major").contains(&format!("{}{bold_on}2.0", rgb(pal::AMBER, 38)))
            && line("fake-major").contains(&format!("{}{bold_off}major update", rgb(pal::AMBER, 38)))
    );
    assert!(
        line("fake-old").contains(&format!("{}{bold_on}1.1", rgb(pal::GREEN, 38)))
            && line("fake-old").contains(&format!("{}{bold_off}update", rgb(pal::GREEN, 38)))
    );
    // The cursor's row has its background, and the cursor the accent colour.
    assert!(
        line("fake-current").contains(&rgb(pal::ROW_BG, 48)) && line("fake-current").contains(&format!("{}{bold_on}❯", rgb(pal::ACCENT, 38))),
        "{:?}",
        line("fake-current")
    );
    assert!(!line("fake-old").contains(&rgb(pal::ROW_BG, 48)));
}

#[test]
fn the_panel_has_every_version_the_list_shows() {
    let d = Dir::new("menu-panel-version");
    // A row not installed: the version an install brings, also where the list has no columns.
    let ps = fakes(&d, &["fake-missing"]);
    for width in [100, 59] {
        let r = drive_sized(&ps, vec![key('q')], &paths(&d), width, 0, &mut Session::default());
        assert!(r.last().contains("Version   - → 3.0"), "{width}: {}", r.last());
    }
    // A row of several programs: both counts.
    let counts = Check { installed: Some("16 packages".into()), latest: Some("10 newer".into()), update: true, counts: true, ..Default::default() };
    assert_eq!(panel_version(&counts).iter().map(|p| p.t.as_str()).collect::<String>(), "16 packages, 10 newer");
    // The status of a held row is amber in the panel too, and so is a version line that wraps.
    let ps = fakes(&d, &["fake-major"]);
    let amber = format!("{}\x1b[22m", rgb(pal::AMBER, 38));
    let r = drive_sized(&ps, vec![key('q')], &paths(&d), 100, 0, &mut Session::default());
    let frame = r.raw.rsplit("\x1b[H").next().unwrap();
    assert!(frame.contains(&format!("{amber}update available")), "{}", r.last());
    let r = drive_sized(&ps, vec![key('q')], &paths(&d), 24, 0, &mut Session::default());
    let frame = r.raw.rsplit("\x1b[H").next().unwrap();
    assert!(frame.contains(&format!("{amber}1.0 →")), "{}", r.last());
}

#[test]
fn a_row_still_checking_shows_its_name_and_the_last_runs_warning() {
    // The folder's name is on screen, and the harness waits while a screen says "checking".
    let d = Dir::new("menu-not-back-yet");
    let ms = std::time::Duration::from_millis(20);
    // No last run: the panel has the name and nothing else yet.
    let r = drive_now(&fakes(&d, &["fake-slow"]), vec![key('q')], &paths(&d), ms);
    assert!(r.screens[0].lines().any(|l| l.trim_end().ends_with("fake-slow")), "{}", r.screens[0]);
    // A last run: a held row keeps the mark of its warning, faint like the rest of the row.
    let cache = d.0.join("last.json");
    std::fs::write(&cache, r#"{"fake-major":{"Installed":"1.0","Latest":"2.0","Update":true,"Select":false,"Warning":"major version 1 → 2"}}"#).unwrap();
    let p = Paths { cache: Some(cache), ..paths(&d) };
    let r = drive(&fakes(&d, &["fake-major"]), vec![key('q')], &p, 0);
    let first = r.raw.split("\x1b[H").nth(1).unwrap();
    let row = first.lines().find(|l| l.contains("mfake-major")).unwrap();
    assert!(crate::term::strip_ansi(row).contains("major update !") && !row.contains(&rgb(pal::AMBER, 38)), "{row:?}");
}

#[test]
fn the_title_counts_the_updates() {
    let d = Dir::new("menu-count");
    let count = |names: &[&str]| drive(&fakes(&d, names), vec![key('q')], &paths(&d), 0).last().lines().nth(1).unwrap_or_default().to_string();
    assert!(count(&["fake-current", "fake-major", "fake-old"]).contains("2 updates · checked"));
    assert!(count(&["fake-current", "fake-old"]).contains(" 1 update · checked"));
    // A failed check and a program not installed are not updates.
    assert!(count(&["fake-current", "fake-missing", "check-throws"]).contains("no updates · checked"));
}

#[test]
fn the_panel_starts_with_the_title_and_the_name_when_both_fit() {
    let d = Dir::new("menu-panel-title");
    let ps = fakes(&d, &["fake-long", "fake-major"]);
    // The panel's first lines, down to the version.
    let top = |ps: &[P], width: usize, keys: Vec<KeyEvent>| -> Vec<String> {
        let r = drive_sized(ps, keys, &paths(&d), width, 0, &mut Session::default());
        let lines: Vec<&str> = r.last().lines().collect();
        let end = lines.iter().position(|l| l.contains("Version   ")).unwrap();
        let start = lines[..end].iter().rposition(|l| l.trim().is_empty()).unwrap() + 1;
        lines[start..end].iter().map(|l| l.trim_end().to_string()).collect()
    };
    let major = vec![code(KeyCode::Down), key('q')];
    // The name ends two columns before the panel's edge, which is two before the window's.
    let wide = top(&ps, 80, major.clone());
    assert!(
        wide.len() == 1 && wide[0].starts_with("    Fake, new major version") && wide[0].ends_with("fake-major") && wide[0].chars().count() == 76,
        "{wide:?}"
    );
    // Title and name take 33 columns, the panel's margins 8: one line from a gap of 2.
    assert_eq!(top(&ps, 43, major.clone()), ["    Fake, new major version  fake-major"]);
    // No room for both on a line: the name goes below, and both wrap in a window narrower still.
    assert_eq!(top(&ps, 42, major.clone()), ["    Fake, new major version", "    fake-major"]);
    assert_eq!(top(&ps, 24, major), ["    Fake, new major", "    version", "    fake-major"]);
    // A row with no title of its own shows its name once.
    assert_eq!(top(&ps, 80, vec![key('q')]), ["    fake-long"]);
    // The list cuts a long name, so the panel has it whole, also where it can't share a line.
    let long = fakes(&d, &["fake-with-a-name-longer-than-its-column"]);
    let r = drive_sized(&long, vec![key('q')], &paths(&d), 60, 0, &mut Session::default());
    assert!(r.last().contains("fake-with-a-name-lon… "), "{}", r.last());
    assert_eq!(top(&long, 60, vec![key('q')]), ["    Fake, long name", "    fake-with-a-name-longer-than-its-column"]);
    assert_eq!(top(&long, 100, vec![key('q')])[0].split_whitespace().last(), Some("fake-with-a-name-longer-than-its-column"));
}

#[test]
fn the_panel_wraps_before_its_edge_and_cuts_nothing() {
    let d = Dir::new("menu-panel-wrap");
    let ps = fakes(&d, &["fake-major"]);
    // From the narrowest window there is: a word longer than a line breaks inside, and stays whole in the text.
    for width in 20..=70 {
        let r = drive_sized(&ps, vec![key('q')], &paths(&d), width, 0, &mut Session::default());
        let s = r.last();
        let panel: Vec<&str> = s.lines().skip_while(|l| !l.contains("Fake, new")).take_while(|l| !l.trim().is_empty()).collect();
        assert!(!panel.join(" ").contains('…'), "{width}: {s}");
        // Two columns of the panel stay free at the right, as at the left. At 20 columns the
        // text has 2, and a key with one letter of its text takes one of the free ones.
        let edge = width - if width == 20 { 3 } else { 4 };
        assert!(panel.iter().all(|l| l.trim_end().chars().count() <= edge), "{width}: {s}");
        let text: String = panel.join("").split_whitespace().collect();
        for whole in [
            "Fake,newmajorversion",
            "Version1.0→2.0",
            "Statusupdateavailable",
            "!majorversion1→2,oforreleasenotes;askipsit",
            "Keysoreleasenotesvpickaversionuuninstall",
        ] {
            assert!(text.contains(whole), "{width}: {whole} is not whole: {s}");
        }
    }
}

#[test]
fn a_key_wider_than_the_key_bar_wraps_under_itself() {
    let s = Screen::new(34, 0);
    let bar = s.key_bar(&[(Key::Main, "enter", "update microsoft-visual-studio-code-insiders".into()), (Key::Strong, "esc", "back".into())]);
    let plain: Vec<String> = bar.iter().map(|l| crate::term::strip_ansi(l).trim_end().to_string()).collect();
    // The text continues under itself, after the key's 8 columns, and the next key starts a line.
    assert_eq!(plain, ["   enter  update", "          microsoft-visual-studi", "          o-code-insiders", "  esc back"]);
    assert!(plain.iter().all(|l| l.chars().count() <= 32), "{plain:?}");
    // A key that fits is never wrapped, so one line holds as many as fit whole.
    let fits = Screen::new(34, 0).key_bar(&[(Key::Strong, "a", "all updates".into()), (Key::Strong, "n", "none".into()), (Key::Quiet, "q", "quit".into())]);
    let fits: Vec<String> = fits.iter().map(|l| crate::term::strip_ansi(l).trim_end().to_string()).collect();
    assert_eq!(fits, ["  a all updates   n none", "  q quit"], "q quit would end at column 33, past the 32 there are");
}

#[test]
fn rows_past_the_window_height_scroll_with_the_cursor() {
    let d = Dir::new("menu-scroll");
    let ps = fakes(&d, &["fake-current", "fake-major", "fake-old", "check-throws"]);
    let r = drive(&ps, vec![code(KeyCode::Up), key('q')], &paths(&d), 18);
    let s = r.last();
    assert!(s.contains("↑ 1 more"), "{s}");
    assert!(s.contains("❯") && s.contains("fake-old"), "{s}");
}

#[test]
fn a_row_of_several_programs_shows_only_the_newer_count() {
    let c = |i: &str, l: &str| Check { installed: Some(i.into()), latest: Some(l.into()), update: true, ..Default::default() };
    assert_eq!(version_text(&Check { counts: true, ..c("16 packages", "10 newer") }), "10 newer");
    // A version that looks like a count is still a version.
    assert_eq!(version_text(&c("1 alpha", "2 beta")), "1 alpha → 2 beta");
    assert_eq!(version_text(&c("2.47.1", "2.56.1.2")), "2.47.1 → 2.56.1.2");
    assert_eq!(version_text(&c("2.0.0 (2026-12-18)", "build 2026-12-19")), "2.0.0 (2026-12-18) → build 2026-12-19");
}

#[test]
fn wrapping_breaks_after_commas() {
    assert_eq!(wrap_commas("aa 1 → 2, bb 1 → 2, cc 1 → 2", 20), ["aa 1 → 2, bb 1 → 2,", "cc 1 → 2"]);
}

#[test]
fn after_a_run_only_the_rows_that_ran_are_checked_again() {
    let d = Dir::new("menu-session");
    let ps = fakes(&d, &["fake-current", "fake-old", "check-throws"]);
    let mut session = Session::default();
    drive_with(&ps, vec![key('q')], &paths(&d), 0, &mut session);
    let at = |session: &Session, n: &str| session.fresh[n].1;
    let kept = at(&session, "fake-current");
    session.forget(&["fake-old".to_string()]);
    assert!(!session.fresh.contains_key("fake-old"));
    session.flash = Some("fake-old updated · l shows the run".into());
    let r = drive_with(&ps, vec![key('q')], &paths(&d), 0, &mut session);
    let first = &r.screens[0];
    assert_eq!(at(&session, "fake-current"), kept, "a row that didn't run keeps its check");
    assert!(session.fresh.contains_key("fake-old"), "the row that ran was checked again");
    assert!(first.contains("fake-old updated · l shows the run"), "the run's results show at the top: {first}");
    assert!(session.checked_at.is_some(), "every row has a fresh check again");
}

#[test]
fn a_flash_holding_an_escape_sequence_reaches_the_screen_as_text() {
    let d = Dir::new("menu-flash-escape");
    let ps = fakes(&d, &["fake-current"]);
    // As a tool's error line could: retitle the window.
    let mut session = Session { flash: Some("winget: \x1b]0;pwned\x07failed".into()), ..Default::default() };
    let r = drive_with(&ps, vec![key('q')], &paths(&d), 0, &mut session);
    assert!(!r.raw.contains("\x1b]0;pwned"), "the sequence reached the console");
    assert!(r.screens[0].contains("winget: ]0;pwnedfailed"), "{}", r.screens[0]);
}

#[test]
fn a_long_message_wraps_under_the_title_and_is_never_cut() {
    let d = Dir::new("menu-flash-long");
    let ps = fakes(&d, &["fake-current"]);
    let msg = "couldn't list fake-current versions: winget lists 1.54.1.0 but won't install it over 1.49.9 on this PC";
    let mut session = Session { flash: Some(msg.into()), ..Default::default() };
    let r = drive_sized(&ps, vec![key('q')], &paths(&d), 60, 30, &mut session);
    let words: Vec<&str> = r.screens[0].split_whitespace().collect();
    assert!(words.join(" ").contains(msg), "{}", r.screens[0]);
}

#[test]
fn l_shows_the_last_run_until_a_key() {
    let d = Dir::new("menu-last-run");
    let ps = fakes(&d, &["fake-current"]);
    let r = drive(&ps, vec![key('l'), key('q')], &paths(&d), 0);
    assert!(r.screens.iter().any(|s| s.contains("no run yet in this session")));
    let log = d.0.join("run.log");
    std::fs::write(&log, "fake-old · 1 of 1 · 1.0 → 1.1\n  ✓ install fake-old\n").unwrap();
    let mut session = Session { last_log: Some(log), ..Default::default() };
    let r = drive_with(&ps, vec![key('l'), key('x'), key('q')], &paths(&d), 0, &mut session);
    assert!(r.out.is_none());
    let shown = r.raw.find("✓ install fake-old").expect("showed the log");
    assert!(r.raw[shown..].contains("NAME"), "drew the menu again after the key");
    assert!(!r.raw.contains("\x1b[?1049"), "stays on the menu's screen");
    // With its coloured copy beside it, l shows the colours, and nothing but colours.
    std::fs::write(crate::term::coloured_log(session.last_log.as_ref().unwrap()), "  \x1b[31m✗ failed\x1b[0m\x1b]0;pwned\x07\n").unwrap();
    let r = drive_with(&ps, vec![key('l'), key('x'), key('q')], &paths(&d), 0, &mut session);
    assert!(r.raw.contains("\x1b[31m✗ failed\x1b[0m"), "kept the colour");
    assert!(!r.raw.contains("pwned"), "dropped the title code and its text");
    // The log's own path is a link again, though only colours came back from the file.
    std::fs::write(crate::term::coloured_log(session.last_log.as_ref().unwrap()), "\x1b[2mLog: ~\\AppData\\run.log\x1b[0m\n").unwrap();
    let r = drive_with(&ps, vec![key('l'), key('x'), key('q')], &paths(&d), 0, &mut session);
    assert!(r.raw.contains("\x1b]8;;file:///") && r.raw.contains("AppData/run.log"), "{:?}", r.raw);
}

#[test]
fn a_long_last_run_line_wraps_on_the_l_screen() {
    let d = Dir::new("menu-last-run-wrap");
    let ps = fakes(&d, &["fake-current"]);
    let log = d.0.join("run.log");
    let reason = "it does not apply to your system or requirements, so this line runs far past the edge";
    std::fs::write(&log, format!("    {reason}\n")).unwrap();
    let mut session = Session { last_log: Some(log), ..Default::default() };
    let r = drive_sized(&ps, vec![key('l'), key('x'), key('q')], &paths(&d), 60, 20, &mut session);
    assert!(r.raw.contains("past the edge"), "the line's end is shown");
}

#[test]
fn the_l_screen_scrolls_and_only_another_key_leaves_it() {
    let d = Dir::new("menu-last-run-scroll");
    let ps = fakes(&d, &["fake-current"]);
    let log = d.0.join("run.log");
    std::fs::write(&log, (1..=60).map(|i| format!("line {i:02}\n")).collect::<String>()).unwrap();
    let mut session = Session { last_log: Some(log), ..Default::default() };
    let keys = vec![key('l'), code(KeyCode::Home), code(KeyCode::Down), code(KeyCode::PageDown), code(KeyCode::Up), code(KeyCode::End), key('x'), key('q')];
    let r = drive_sized(&ps, keys, &paths(&d), 60, 20, &mut session);
    let frames: Vec<&str> = r.raw.split("\x1b[H").filter(|f| f.contains("last run") && f.contains("line ")).collect();
    let first_line = |f: &str| f.split("line ").nth(1).map(|s| s[..2].to_string()).unwrap();
    // Opens at the end (16 lines fit), then Home, Down, PgDn (15), Up, End.
    let tops: Vec<String> = frames.iter().map(|f| first_line(f)).collect();
    assert_eq!(tops, ["45", "01", "02", "17", "16", "45"], "{tops:?}");
    assert!(r.screens.last().unwrap().contains("NAME"), "x went back to the menu");
}

fn cand(name: &str) -> crate::discover::Candidate {
    crate::discover::Candidate {
        name: name.into(),
        title: format!("{name} title"),
        detail: format!("Acme.{name} · 1.0"),
        toml: format!("[[provider]]\nname = \"{name}\"\n"),
    }
}

/// The discover picker driven by `keys`: what it returned and its last screen.
fn drive_pick(cands: &[crate::discover::Candidate], keys: &[KeyCode]) -> (Option<Vec<usize>>, String) {
    let (out, raw) = drive_pick_raw(cands, keys);
    (out, crate::term::strip_ansi(&raw))
}

/// `drive_pick` with the last screen as it was written, colours and all.
fn drive_pick_raw(cands: &[crate::discover::Candidate], keys: &[KeyCode]) -> (Option<Vec<usize>>, String) {
    drive_pick_as(cands, keys, Pick::Many)
}

/// `drive_pick_raw` for either kind of picker.
fn drive_pick_as(cands: &[crate::discover::Candidate], keys: &[KeyCode], how: Pick) -> (Option<Vec<usize>>, String) {
    let keys = RefCell::new(keys.iter().map(|&c| KeyEvent::new(c, KeyModifiers::NONE)).collect::<VecDeque<_>>());
    let last = Rc::new(RefCell::new(String::new()));
    let (l1, l2) = (last.clone(), last.clone());
    let start = std::time::Instant::now();
    let io = Io {
        next_key: Box::new(move |_| {
            fail_if_stuck(start, std::slice::from_ref(&*l2.borrow()));
            keys.borrow_mut().pop_front()
        }),
        write: Box::new(move |t| {
            if t.contains("\x1b[H") {
                *l1.borrow_mut() = t.to_string();
            }
        }),
        size: Box::new(|| (80, 24)),
        open: Box::new(|_| Ok(())),
    };
    let out = pick(cands, io, Path::new("C:/list/providers.toml"), how);
    let screen = last.borrow().clone();
    (out, screen)
}

#[test]
fn the_discover_picker_adds_the_selected_rows_or_the_one_under_the_cursor() {
    let c = [cand("acme"), cand("fabrikam"), cand("zed")];
    // Nothing selected: Enter adds the row under the cursor, and the panel shows what it adds.
    let (out, screen) = drive_pick(&c, &[KeyCode::Down, KeyCode::Enter]);
    assert_eq!(out, Some(vec![1]));
    assert!(screen.contains("enter  add fabrikam") && screen.contains("name = \"fabrikam\"") && screen.contains("Acme.fabrikam · 1.0"), "{screen}");
    // Space selects; a and n select all and none.
    let (out, screen) = drive_pick(&c, &[KeyCode::Char(' '), KeyCode::Down, KeyCode::Down, KeyCode::Char(' '), KeyCode::Enter]);
    assert_eq!(out, Some(vec![0, 2]));
    assert!(screen.contains("add 2 selected"), "{screen}");
    assert_eq!(drive_pick(&c, &[KeyCode::Char('a'), KeyCode::Enter]).0, Some(vec![0, 1, 2]));
    assert_eq!(drive_pick(&c, &[KeyCode::Char('a'), KeyCode::Char('n'), KeyCode::Up, KeyCode::Enter]).0, Some(vec![2]));
    assert_eq!(drive_pick(&c, &[KeyCode::Char(' '), KeyCode::Esc]).0, None);
}

#[test]
fn the_install_picker_gives_the_one_row_under_the_cursor() {
    let c = [cand("acme"), cand("fabrikam"), cand("zed")];
    let one = |keys: &[KeyCode]| {
        let (out, raw) = drive_pick_as(&c, keys, Pick::One);
        (out, crate::term::strip_ansi(&raw))
    };
    let (out, screen) = one(&[KeyCode::Down, KeyCode::Enter]);
    assert_eq!(out, Some(vec![1]));
    assert!(screen.contains("install a program") && screen.contains("enter  install ") && screen.contains("INSTALLS AND ADDS · fabrikam"), "{screen}");
    // Nothing selects here: space, a and n change nothing, and no key for them is shown.
    let (out, screen) = one(&[KeyCode::Char(' '), KeyCode::Char('a'), KeyCode::Down, KeyCode::Down, KeyCode::Char('n'), KeyCode::Enter]);
    assert_eq!(out, Some(vec![2]));
    assert!(!screen.contains("select") && !screen.contains('✓') && !screen.contains("add "), "{screen}");
    assert_eq!(one(&[KeyCode::Esc]).0, None);
}

/// A drawn line as its parts, each `colour[text]`: `*` after the colour for bold, and `/` with
/// the background the part is on. The spaces between parts are kept, so a column that moves
/// shows. The fill to the line's end is left out; `~` and its background stand for it.
fn look(line: &str) -> String {
    const NAMES: [(&str, &str); 11] = [
        ("white", pal::WHITE),
        ("text", pal::TEXT),
        ("dim", pal::DIM),
        ("faint", pal::FAINT),
        ("green", pal::GREEN),
        ("amber", pal::AMBER),
        ("red", pal::RED),
        ("accent", pal::ACCENT),
        ("onkey", pal::ON_KEY),
        ("row", pal::ROW_BG),
        ("panel", pal::PANEL_BG),
    ];
    let name = |code: &str, layer: u8| NAMES.iter().find(|(_, hex)| rgb(hex, layer) == format!("\x1b[{code}m")).map_or("?", |(n, _)| n);
    let (mut fg, mut bold, mut bg) = ("none", false, None);
    let mut pieces = line.split("\x1b[");
    // The margin, then each part as (what it looks like, its text).
    let mut out = pieces.next().unwrap_or("").to_string();
    let mut parts: Vec<(String, String)> = Vec::new();
    let mut fill = None;
    for piece in pieces {
        // The letter that ends a sequence says what it is; only `m` sets a colour.
        let end = piece.find(|c: char| c.is_ascii_alphabetic()).unwrap();
        let (code, text) = (&piece[..end], &piece[end + 1..]);
        match code {
            _ if !piece[end..].starts_with('m') => {}
            "0" => break,
            "1" => bold = true,
            "22" => bold = false,
            "49" => bg = None,
            c if c.starts_with("38;") => fg = name(c, 38),
            c if c.starts_with("48;") => bg = Some(name(c, 48)),
            c => panic!("an escape the menu does not write: {c}"),
        }
        if text.is_empty() {
            continue;
        }
        fill = bg;
        match text.trim().is_empty() {
            true => parts.push((String::new(), text.to_string())),
            false => parts.push((format!("{fg}{}{}", if bold { "*" } else { "" }, bg.map(|b| format!("/{b}")).unwrap_or_default()), text.to_string())),
        }
    }
    // Spaces at the line's end are its fill, whatever part they came in.
    while parts.last().is_some_and(|(_, t)| t.trim().is_empty()) {
        parts.pop();
    }
    if let Some((_, t)) = parts.last_mut() {
        *t = t.trim_end().to_string();
    }
    for (how, text) in parts {
        out += &if how.is_empty() { text } else { format!("{how}[{text}]") };
    }
    out.trim_end().to_string() + &fill.map(|b| format!("~{b}")).unwrap_or_default()
}

/// A frame as the looks of its lines, without what differs from run to run: the time of the
/// check, the folder of the list, and the spinner's step.
fn frame_look(frame: &str) -> String {
    // What follows the frame in the same write (the window's title) is not part of it.
    let frame = frame.split("\x1b]").next().unwrap_or("");
    let all = frame.lines().map(look).collect::<Vec<_>>().join("\n");
    let all = regex::Regex::new(r"\d\d:\d\d").unwrap().replace_all(&all, "HH:MM");
    let all = regex::Regex::new(r"list: [^\]]*").unwrap().replace_all(&all, "list: PATH");
    regex::Regex::new("[⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏]").unwrap().replace_all(&all, "⠋").trim_matches('\n').to_string()
}

/// Every screen of the menu in each of its states, by name, as `frame_look` gives it.
fn drawn_looks() -> Vec<(&'static str, String)> {
    let d = Dir::new("menu-looks");
    let five = fakes(&d, &["fake-current", "fake-major", "fake-old", "fake-missing", "check-throws"]);
    let frame = |raw: &str, marker: &str| {
        frame_look(raw.rsplit("\x1b[H").find(|f| f.contains(marker)).unwrap_or_else(|| panic!("no frame with {marker}: {}", crate::term::strip_ansi(raw))))
    };
    let sized = |ps: &[P], keys: Vec<KeyEvent>, width: usize| drive_sized(ps, keys, &paths(&d), width, 0, &mut Session::default()).raw;
    let (down, esc) = (code(KeyCode::Down), code(KeyCode::Esc));
    let mut out = Vec::new();
    let palette = [pal::WHITE, pal::TEXT, pal::DIM, pal::FAINT, pal::GREEN, pal::AMBER, pal::RED, pal::ACCENT, pal::ON_KEY, pal::ROW_BG, pal::PANEL_BG];
    out.push(("the colours: white text dim faint green amber red accent onkey row panel", palette.join(" ")));
    out.push(("nothing selected, the cursor on a failed check", frame(&sized(&five, vec![key('q')], 100), "5 providers")));
    out.push(("one selected, the cursor on a row not installed", frame(&sized(&five, vec![key(' '), down, down, down, key('q')], 100), "5 providers")));
    let three = fakes(&d, &["fake-current", "fake-long", "fake-major"]);
    out.push(("one version column, the cursor on a new major version", frame(&sized(&three, vec![down, down, key('q')], 67), "3 providers")));
    out.push(("no version column, the name below the title", frame(&sized(&fakes(&d, &["fake-current", "fake-major"]), vec![down, key('q')], 42), "1 update")));
    out.push(("no updates", frame(&sized(&fakes(&d, &["fake-current"]), vec![key('q')], 100), "1 provider")));
    let typing = sized(&five, vec![key('/'), key('o'), key('z'), code(KeyCode::Enter), esc, key('q')], 100);
    out.push(("a filter that matches", frame(&typing, "/ o▏")));
    out.push(("a filter that matches nothing", frame(&typing, "nothing matches")));
    out.push(("the uninstall question", frame(&sized(&five, vec![down, down, key('u'), key('n'), key('q')], 100), "uninstall fake-major 1.0?")));
    let twice = sized(&fakes(&d, &["fake-shared"]), vec![key('u'), esc, key('q')], 100);
    out.push(("a program installed twice", frame(&twice, "press u to fix")));
    out.push(("a program's copies", frame(&twice, "copies of")));
    out.push(("a row's versions", frame(&sized(&five, vec![down, down, key('v'), esc, key('q')], 100), "pick a version of")));
    out.push(("the disabled rows", frame(&sized(&five, vec![key('d'), key('d'), key('e'), esc, key('q')], 100), "disabled providers")));
    // The rows disabled above come back.
    std::fs::remove_file(d.0.join("disabled.json")).unwrap();
    out.push(("nothing selected, the cursor on a row not installed", frame(&sized(&five, vec![down, down, down, key('q')], 100), "5 providers")));
    // The last frame of a run of keys.
    let last = |raw: &str| frame_look(raw.rsplit("\x1b[H").next().unwrap());
    out.push(("a message in the title", last(&sized(&five, vec![down, code(KeyCode::Enter), key('q')], 100))));
    out.push(("a message below the title", last(&sized(&five, vec![down, code(KeyCode::Enter), key('q')], 30))));
    // A window too short for the list, and for a row's versions.
    let short = |keys: Vec<KeyEvent>, height: usize| drive_sized(&five, keys, &paths(&d), 100, height, &mut Session::default()).raw;
    out.push(("a list longer than the window", last(&short(vec![down, down, key('q')], 16))));
    out.push(("versions longer than the window", frame(&short(vec![down, down, key('v'), down, esc, key('q')], 12), "pick a version of")));
    // A row that failed in the last run has a warning and is no new major version.
    let failed = |keys: Vec<KeyEvent>, width: usize| {
        let mut session = Session::default();
        session.failed.insert("fake-old".into(), "boom".into());
        drive_sized(&fakes(&d, &["fake-major", "fake-old"]), keys, &paths(&d), width, 0, &mut session).raw
    };
    out.push(("a warning on a plain update", last(&failed(vec![down, key('q')], 100))));
    out.push(("a version that wraps, of a new major version", last(&failed(vec![key('q')], 24))));
    out.push(("a version that wraps, of a plain update", last(&failed(vec![down, key('q')], 24))));
    out.push(("a plain version that wraps", last(&sized(&fakes(&d, &["fake-current"]), vec![key('q')], 20))));
    out.push(("a row whose latest version is unknown", last(&sized(&fakes(&d, &["fake-unknown"]), vec![key('q')], 100))));
    out.push(("versions of a row that has the latest", frame(&sized(&fakes(&d, &["fake-newest"]), vec![key('v'), esc, key('q')], 100), "pick a version of")));
    // The widest window in which this version wraps is 26 columns.
    out.push(("a version in two colours on the last line it fits", last(&sized(&fakes(&d, &["fake-major"]), vec![key('q')], 27))));
    // No result yet.
    let waiting = sized(&fakes(&d, &["fake-long", "fake-wait"]), vec![key('q')], 67);
    out.push(("one version column, a row with no result yet", frame(&waiting, "checking 1 of 2")));
    let r = drive(&fakes(&d, &["fake-wait"]), vec![key('q')], &paths(&d), 0);
    out.push(("a row with no result yet", frame_look(r.raw.split("\x1b[H").nth(1).unwrap())));
    // The last run's result, while its check is still out.
    let cache = d.0.join("last.json");
    let last = r#"{"fake-wait":{"Title":"Fake, waiting","Installed":"16 packages","Latest":"10 newer","Update":true,"Counts":true,"Detail":"three of them are pinned","Warning":"close it first"}}"#;
    std::fs::write(&cache, last).unwrap();
    let p = Paths { cache: Some(cache), ..paths(&d) };
    let r = drive(&fakes(&d, &["fake-wait"]), vec![key('q')], &p, 0);
    out.push(("the last run's result of a row of several programs", frame_look(r.raw.split("\x1b[H").nth(1).unwrap())));
    // The last run's log.
    let log = d.0.join("run.log");
    std::fs::write(&log, "fake-old · 1 of 1\n").unwrap();
    let mut session = Session { last_log: Some(log), ..Default::default() };
    let r = drive_with(&fakes(&d, &["fake-current"]), vec![key('l'), key('x'), key('q')], &paths(&d), 0, &mut session);
    out.push(("the last run's log", frame(&r.raw, "any key goes back")));
    let (_, raw) = drive_pick_raw(&[cand("acme"), cand("fabrikam")], &[KeyCode::Char(' '), KeyCode::Down, KeyCode::Esc]);
    out.push(("the picker", frame(&raw, "add programs")));
    let listed = crate::discover::Candidate { toml: String::new(), ..cand("fabrikam") };
    let (_, raw) = drive_pick_as(&[cand("acme"), listed.clone()], &[KeyCode::Esc], Pick::One);
    out.push(("the picker of one program to install", frame(&raw, "install a program")));
    let (_, raw) = drive_pick_as(&[cand("acme"), listed], &[KeyCode::Down, KeyCode::Esc], Pick::One);
    out.push(("the picker on a program the list has", frame(&raw, "install a program")));
    // A fresh row of several programs, in the list's two layouts and in the panel.
    let s = Screen::new(60, 0);
    let counts =
        Check { installed: Some("16 packages".into()), latest: Some("10 newer".into()), update: true, counts: true, select: true, ..Default::default() };
    let lines = [Versions::Two(13, 11).cells(Some(&counts), true), Versions::One(11).cells(Some(&counts), true), panel_version(&counts)];
    out.push(("a row of several programs", lines.iter().map(|l| look(&s.line(l, None, 0))).collect::<Vec<_>>().join("\n")));
    // A key wider than the bar, and Enter with nothing to do.
    let bar = Screen::new(34, 0)
        .key_bar(&[(Key::Main, "enter", "update microsoft-visual-studio-code-insiders".into()), (Key::Off, "enter", "nothing matches".into())]);
    out.push(("a key that wraps", bar.iter().map(|l| look(l)).collect::<Vec<_>>().join("\n")));
    out
}

#[test]
fn a_run_has_the_menus_colours() {
    use crate::term;
    for (run, menu) in [(term::RED, pal::RED), (term::GREEN, pal::GREEN), (term::YELLOW, pal::AMBER), (term::DIM, pal::DIM), (term::FAINT, pal::FAINT)] {
        assert_eq!(run, rgb(menu, 38));
    }
    for (run, menu) in [(term::BOLD, pal::WHITE), (term::GREEN_BOLD, pal::GREEN), (term::ACCENT_BOLD, pal::ACCENT)] {
        assert_eq!(run, rgb(menu, 38).replace("[38;", "[1;38;"));
    }
}

#[test]
fn every_colour_has_a_light_one() {
    let palette = [pal::WHITE, pal::TEXT, pal::DIM, pal::FAINT, pal::GREEN, pal::AMBER, pal::RED, pal::ACCENT, pal::ON_KEY, pal::ROW_BG, pal::PANEL_BG];
    let dark: Vec<String> = palette.iter().map(|c| rgb(c, 38)).chain([crate::term::TRACK.to_string()]).collect();
    let listed: Vec<String> = crate::theme::PAIRS.iter().map(|(d, _)| format!("\x1b[38;2;{d}m")).collect();
    assert_eq!(dark, listed);
    // A whole frame, with its bolds and backgrounds, keeps no dark colour.
    let d = Dir::new("menu-light");
    let ps = fakes(&d, &["check-throws", "fake-current", "fake-major", "fake-missing", "fake-old"]);
    let frame = drive_sized(&ps, vec![key('q')], &paths(&d), 100, 30, &mut Session::default()).raw;
    let light = crate::theme::to_light(&frame);
    assert_ne!(light, frame);
    for (was, now) in crate::theme::PAIRS {
        assert!(!light.contains(&format!("8;2;{was}m")), "{was} is still in the light frame");
        assert_eq!(frame.matches(&format!("8;2;{was}m")).count(), light.matches(&format!("8;2;{now}m")).count(), "{was} -> {now}");
    }
    assert_eq!(crate::term::strip_ansi(&light), crate::term::strip_ansi(&frame));
}

// Every line of every screen, with its colours, bolds, marks and columns, against looks.txt.
// After a change of the look that is meant, run this test with UPDATE_LOOKS=1: it writes the
// file again and fails, so a variable left set never gives a green run. Read the file's diff.
#[test]
fn every_screen_keeps_its_look() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/menu/looks.txt");
    let got: String = drawn_looks().iter().map(|(name, frame)| format!("=== {name}\n{frame}\n\n")).collect();
    if std::env::var("UPDATE_LOOKS").as_deref() == Ok("1") {
        std::fs::write(path, &got).unwrap();
        panic!("wrote looks.txt again: read its diff, then run the test without UPDATE_LOOKS");
    }
    let want = include_str!("looks.txt");
    let screens = |all: &str| all.split("=== ").map(|s| s.trim().to_string()).collect::<Vec<_>>();
    let (got, want) = (screens(&got), screens(want));
    for (g, w) in got.iter().zip(&want) {
        assert!(
            g == w,
            "this screen looks different. Now:\n{g}\nIn looks.txt:\n{w}\nIf the change is meant, run this test with UPDATE_LOOKS=1 and read the diff of looks.txt."
        );
    }
    assert_eq!(got.len(), want.len(), "looks.txt holds another number of screens");
}

/// Sends `keys` at once, without waiting for checks, each after `gap`.
fn drive_now(ps: &[P], keys: Vec<KeyEvent>, paths: &Paths, gap: std::time::Duration) -> Run {
    drive_in(ps, keys, paths, gap, &mut Session::default())
}

/// `drive_now` within a session, as the menu comes back after a run.
fn drive_in(ps: &[P], keys: Vec<KeyEvent>, paths: &Paths, gap: std::time::Duration, session: &mut Session) -> Run {
    let screens = Rc::new(RefCell::new(Vec::<String>::new()));
    let (s1, s2) = (screens.clone(), screens.clone());
    let keys = RefCell::new(VecDeque::from(keys));
    let start = std::time::Instant::now();
    // A gated fake check (fake-counted) ends once the last key is sent, however slow the machine.
    let gate = paths.config.with_file_name("gate");
    let io = Io {
        next_key: Box::new(move |wait| {
            fail_if_stuck(start, &s1.borrow());
            std::thread::sleep(gap.min(wait));
            let k = keys.borrow_mut().pop_front();
            if keys.borrow().is_empty() {
                let _ = std::fs::write(&gate, "");
            }
            k
        }),
        write: Box::new(move |t| {
            if t.contains("\x1b[H") {
                s2.borrow_mut().push(crate::term::strip_ansi(t));
            }
        }),
        size: Box::new(|| (100, 40)),
        open: Box::new(|_| Ok(())),
    };
    let out = show(ps, io, paths, session);
    let screens = screens.borrow().clone();
    Run { out, screens, opened: vec![], raw: String::new() }
}

#[test]
fn esc_stops_a_wait_for_a_slow_check_and_enter_after_it_runs() {
    let d = Dir::new("menu-wait");
    let ps = fakes(&d, &["fake-slow"]);
    let start = std::time::Instant::now();
    let ms = std::time::Duration::from_millis(20);
    // Enter while the check runs, then Esc: back to the menu, nothing runs, then q.
    let r = drive_now(&ps, vec![code(KeyCode::Enter), code(KeyCode::Esc), key('q')], &paths(&d), ms);
    assert!(r.out.is_none());
    assert!(r.screens.iter().any(|s| s.contains("waiting for the check of fake-slow")));
    assert!(r.screens.iter().any(|s| s.contains("stopped waiting; nothing ran")));
    // Enter alone waits for the check, then runs the row with it.
    let r = drive_now(&ps, vec![code(KeyCode::Enter)], &paths(&d), ms);
    let out = r.out.unwrap();
    assert_eq!(out[0].1.latest.as_deref(), Some("1.1"));
    assert!(start.elapsed() < std::time::Duration::from_secs(2));
}

// The fake kind, and so its check count, is in debug builds only.
#[test]
fn a_check_still_running_when_the_menu_leaves_is_the_one_it_comes_back_to() {
    let d = Dir::new("menu-carried");
    let ps = fakes(&d, &["fake-carried", "fake-current"]);
    let gap = std::time::Duration::from_millis(20);
    let check = |latest: &str| Check {
        name: "fake-carried".into(),
        installed: Some("1.0".into()),
        latest: Some(latest.into()),
        update: latest != "1.0",
        select: true,
        ..Default::default()
    };
    // As a run leaves it: an older check kept as fresh, and a newer one still running, whose
    // result is already on its way.
    let mut session = Session::default();
    session.fresh.insert("fake-carried".into(), (check("1.0"), Instant::now()));
    session.running.insert("fake-carried".into(), 7);
    let (tx, rx) = mpsc::channel();
    tx.send((7, check("1.1"))).unwrap();
    session.channel = Some((tx, rx));
    session.next_ticket = 7;
    let r = drive_in(&ps, vec![code(KeyCode::F(12)), code(KeyCode::F(12)), key('q')], &paths(&d), gap, &mut session);
    assert!(r.last().contains("1.0 → 1.1"), "the running check's result shows: {}", r.last());
    // r, then leaving while that check runs: its fresh check goes, and its ticket stays.
    drive_in(&ps, vec![key('r'), key('q')], &paths(&d), gap, &mut session);
    assert!(!session.fresh.contains_key("fake-carried"));
    assert!(session.running.contains_key("fake-carried"));
}

#[test]
fn r_drops_the_saved_winget_list_and_opening_the_menu_keeps_it() {
    let d = Dir::new("menu-r-list");
    let ps = fakes(&d, &["fake-current"]);
    let list = d.0.join("winget-list.json");
    let paths = Paths { winget_list: Some(list.clone()), ..paths(&d) };
    let kept = |keys: Vec<KeyEvent>| {
        std::fs::write(&list, "{}").unwrap();
        drive(&ps, keys, &paths, 0);
        list.exists()
    };
    assert!(kept(vec![key('q')]));
    assert!(!kept(vec![key('r'), key('q')]));
    // While the one row is still checking there is nothing to start.
    std::fs::write(&list, "{}").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut session = Session { channel: Some((tx, rx)), next_ticket: 7, ..Default::default() };
    session.running.insert("fake-current".into(), 7);
    drive_in(&ps, vec![key('r'), key('q')], &paths, std::time::Duration::ZERO, &mut session);
    assert!(list.exists());
}

// The fake kind, and so its check count, is in debug builds only.
#[cfg(debug_assertions)]
#[test]
fn a_row_disabled_and_enabled_while_checking_keeps_its_one_check() {
    let d = Dir::new("menu-recheck");
    let ps = fakes(&d, &["fake-counted", "fake-current"]);
    // fake-counted's check ends only once every key is sent (its gate), so a slow machine can't
    // let a key arrive after it, which would rightly check again. 50 ms between keys shows that.
    let ms = std::time::Duration::from_millis(50);
    // A repeated r while the check runs must not start a second one.
    let mut keys = vec![key('d'), key('e'), code(KeyCode::Enter)];
    keys.extend(std::iter::repeat_n(key('r'), 5));
    keys.push(code(KeyCode::Enter));
    let r = drive_now(&ps, keys, &paths(&d), ms);
    // Read before the assert: one that failed holding the lock would fail every later fake check.
    let counted = providers::fake::CHECKS.lock().unwrap_or_else(|e| e.into_inner()).get("fake-counted").copied();
    assert_eq!(counted, Some(1));
    assert!(r.out.as_ref().is_some_and(|o| o[0].1.latest.as_deref() == Some("1.1")));

    // d on the only row still checking: the title gets its time, not "checked " and nothing.
    let d = Dir::new("menu-last-check");
    let ps = fakes(&d, &["fake-counted", "fake-current"]);
    let keys = vec![code(KeyCode::Down), code(KeyCode::Up), code(KeyCode::Down), code(KeyCode::Up), key('d'), code(KeyCode::Down), key('q')];
    let r = drive_now(&ps, keys, &paths(&d), ms);
    let titled = regex::Regex::new(r"update  1 provider +no updates · checked \d\d:\d\d").unwrap();
    assert!(titled.is_match(r.last()), "{}", r.last());
}

#[test]
fn a_list_scrolls_as_little_as_keeps_the_cursor_in_view() {
    // 10 rows, 3 on screen.
    assert_eq!(scroll(0, 5, 3, 10), 3, "down past the bottom: the cursor is the last row shown");
    assert_eq!(scroll(4, 2, 3, 10), 2, "up past the top: the cursor is the first");
    assert_eq!(scroll(4, 5, 3, 10), 4, "in view: no move");
    assert_eq!(scroll(9, 9, 3, 10), 7, "never past the end");
    assert_eq!(scroll(5, 0, 3, 2), 0, "a short list doesn't scroll");
}
