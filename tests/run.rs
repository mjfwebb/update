//! Runs and the command line, end to end with the built program and fake providers.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use update::check::Check;
use update::providers::{self, P};
use update::run::{self, Ended, Opts};

const EXE: &str = env!("CARGO_BIN_EXE_update");

const FAKES: &str = r#"
self_update = false

# The built program's own runs leave this PC's desktop alone.
desktop_icons = true

[[provider]]
name = "fake-current"
kind = "fake"
installed = "2.0"
latest = "2.0"
list = ["2.0", "1.5", "1.4.2"]
marker = "MARKER"

[[provider]]
name = "fake-old"
kind = "fake"
installed = "1.0"
latest = "1.1"
marker = "MARKER"

# Named like the built-in self-update row, which a run puts last.
[[provider]]
name = "update"
kind = "fake"
installed = "1.0"
latest = "1.1"
marker = "MARKER"

[[provider]]
name = "fake-hang"
kind = "fake"
installed = "1.0"
latest = "1.1"
sleep_ms = 30000
marker = "MARKER"

[[provider]]
name = "fake-slow"
kind = "fake"
installed = "1.0"
latest = "1.1"
sleep_ms = 600
marker = "MARKER"

[[provider]]
name = "install-throws"
kind = "fake"
installed = "1.0"
latest = "1.1"
fail_install = "exit code 1603"

[[provider]]
name = "fake-orphan"
kind = "fake"
installed = "1.0"
latest = "1.1"
sleep_ms = 30000
orphan = true
marker = "MARKER"

[[provider]]
name = "fake-absent"
kind = "fake"
latest = "1.0"
marker = "MARKER"

[[provider]]
name = "fake-absent-broken"
kind = "fake"
latest = "1.0"
fail_install = "exit code 1603"

[[provider]]
name = "install-panics"
kind = "fake"
installed = "1.0"
latest = "1.1"
panic_install = true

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
name = "fake-apart"
kind = "fake"
installed = "2.0"
latest = "2.0"
twice = "unknown"
marker = "MARKER"
"#;

/// A run writes its log through one log for the whole process, so runs take turns.
static ONE_RUN: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn run_updates(ps: &[P], checks: Option<Vec<Check>>, o: &Opts, keys: &mut dyn FnMut() -> Option<KeyEvent>) -> run::Outcome {
    let _g = ONE_RUN.lock().unwrap_or_else(|e| e.into_inner());
    run::run_updates(ps, checks, o, keys)
}

struct Env {
    dir: PathBuf,
}

impl Env {
    fn new(tag: &str) -> Env {
        let dir = std::env::temp_dir().join(format!("update-it-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("marker.txt").to_string_lossy().replace('\\', "\\\\");
        std::fs::write(dir.join("providers.toml"), FAKES.replace("MARKER", &marker)).unwrap();
        Env { dir }
    }
    fn config(&self) -> PathBuf {
        self.dir.join("providers.toml")
    }
    fn opts(&self, force: bool) -> Opts {
        Opts {
            force,
            exe: EXE.into(),
            config: self.config(),
            log_dir: self.dir.join("logs"),
            versions: self.dir.join("versions.json"),
            winget_list: self.dir.join("winget-list.json"),
            keep_startup: false,
            desktop: None,
            links: None,
            from_menu: false,
        }
    }
    fn providers(&self, names: &[&str]) -> Vec<P> {
        let all = providers::load(&self.config()).unwrap();
        names.iter().map(|n| all.iter().find(|p| p.meta().name == *n).unwrap().clone()).collect()
    }
    fn marks(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("marker.txt")).unwrap_or_default().lines().map(str::to_string).collect()
    }
    fn log(&self) -> String {
        let f = std::fs::read_dir(self.dir.join("logs")).unwrap().flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "log")).unwrap();
        std::fs::read_to_string(f).unwrap()
    }
    /// The program with this test's providers and its own %LOCALAPPDATA%.
    fn cli(&self, args: &[&str]) -> (i32, String) {
        let out =
            Command::new(EXE).args(args).env("UPDATE_CONFIG", self.config()).env("LOCALAPPDATA", &self.dir).env("UPDATE_NO_REFRESH", "1").output().unwrap();
        (out.status.code().unwrap_or(-1), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn no_keys() -> Option<KeyEvent> {
    None
}

fn esc() -> KeyEvent {
    KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)
}

/// The looks for a key since the search for commands, which comes after the installs.
static LOOKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn one_missing(_: &[String]) -> Vec<(String, update::portable::Link)> {
    LOOKS.store(1, std::sync::atomic::Ordering::SeqCst);
    let link = update::portable::Link { link: r"C:\none\Links\tool.exe".into(), target: r"C:\none\p\tool-x64.exe".into() };
    vec![("Acme.Tool".into(), link)]
}

/// The first look after the search finds no key, and the question is then asked. Its answer is Esc.
fn esc_once_asked() -> Option<KeyEvent> {
    let n = LOOKS.load(std::sync::atomic::Ordering::SeqCst);
    LOOKS.store(n + n.min(1), std::sync::atomic::Ordering::SeqCst);
    (n > 1).then(esc)
}

#[test]
fn a_stop_key_read_by_the_question_about_a_command_is_told_to_the_menu() {
    let e = Env::new("offer");
    let offers = update::links::Offers { file: e.dir.join("links.json"), find: one_missing };
    let o = Opts { links: Some(offers), ..e.opts(false) };
    let out = run_updates(&e.providers(&["fake-old"]), None, &o, &mut esc_once_asked);
    assert!(out.ok && !out.cancelled);
    assert!(out.stop_at.is_some(), "or the next Esc would quit the menu");
    assert!(e.log().contains("not added this time"), "{}", e.log());
}

#[test]
fn installs_what_is_behind_and_skips_what_is_current() {
    let e = Env::new("basic");
    let out = run_updates(&e.providers(&["fake-current", "fake-old"]), None, &e.opts(false), &mut no_keys);
    assert!(out.ok && !out.cancelled);
    assert_eq!(e.marks(), ["fake-old@1.1"]);
    let log = e.log();
    assert!(log.contains("✓ install fake-old"), "{log}");
    assert!(log.contains("up to date, skipped"), "{log}");
    assert!(log.contains("fake-current · 1 of 2 · 2.0\n"), "a current program shows one version: {log}");
    assert!(log.contains("fake-old · 2 of 2 · 1.0 → 1.1"), "{log}");
    // --force installs the current one too.
    let out = run_updates(&e.providers(&["fake-current"]), None, &e.opts(true), &mut no_keys);
    assert!(out.ok);
    assert_eq!(e.marks(), ["fake-old@1.1", "fake-current@2.0"]);
}

#[test]
fn the_update_row_runs_last_whatever_its_place() {
    let e = Env::new("self-last");
    let out = run_updates(&e.providers(&["update", "fake-old"]), None, &e.opts(false), &mut no_keys);
    assert!(out.ok);
    assert_eq!(e.marks(), ["fake-old@1.1", "update@1.1"]);
}

#[test]
fn an_install_that_dies_or_lost_its_row_fails_and_the_next_still_runs() {
    let e = Env::new("child");
    let out = run_updates(&e.providers(&["install-panics", "fake-old"]), None, &e.opts(false), &mut no_keys);
    assert!(!out.ok);
    assert!(out.stop_at.is_none(), "no stop key was pressed");
    assert_eq!(e.marks(), ["fake-old@1.1"]);
    assert_eq!(out.results[0].1, Ended::Failed("the install panicked: fake panic in install".into()));
    // The list changes between the check and the install: the child doesn't find the row.
    let ps = e.providers(&["fake-old", "fake-current"]);
    let config = std::fs::read_to_string(e.config()).unwrap();
    std::fs::write(e.config(), config.replace("name = \"fake-old\"", "name = \"renamed\"")).unwrap();
    let out = run_updates(&ps, None, &e.opts(true), &mut no_keys);
    assert!(!out.ok);
    assert_eq!(out.results[0].1, Ended::Failed("no provider named fake-old".into()));
    assert_eq!(out.results[1].1, Ended::Updated);
}

#[test]
fn a_program_not_installed_installs_only_with_force() {
    let e = Env::new("absent");
    let out = run_updates(&e.providers(&["fake-absent"]), None, &e.opts(false), &mut no_keys);
    assert!(out.ok);
    assert_eq!(out.results[0].1, Ended::NotInstalled);
    assert!(e.marks().is_empty());
    assert!(e.log().contains("not installed, skipped (--force installs it)"));
    let out = run_updates(&e.providers(&["fake-absent"]), None, &e.opts(true), &mut no_keys);
    assert_eq!(out.results[0].1, Ended::Updated);
    assert_eq!(e.marks(), ["fake-absent@1.0"]);
    // The menu's Enter on the row asks for the install without --force.
    let ps = e.providers(&["fake-absent"]);
    let mut c = providers::run_check(ps[0].as_ref());
    c.action = Some(update::check::Action::Install);
    assert_eq!(run_updates(&ps, Some(vec![c]), &e.opts(false), &mut no_keys).results[0].1, Ended::Updated);
    assert_eq!(e.marks(), ["fake-absent@1.0", "fake-absent@1.0"]);
}

#[test]
fn a_failing_install_fails_the_run_and_says_why() {
    let e = Env::new("fail");
    let out = run_updates(&e.providers(&["install-throws", "fake-old"]), None, &e.opts(false), &mut no_keys);
    assert!(!out.ok);
    // The next one still runs.
    assert_eq!(e.marks(), ["fake-old@1.1"]);
    let log = e.log();
    assert!(log.contains("✗ install install-throws") && log.contains("exit code 1603"), "{log}");
    assert!(log.lines().any(|l| l.starts_with("install-throws") && l.contains("failed: exit code 1603")), "{log}");
}

#[test]
fn a_picked_version_or_an_uninstall_runs_even_when_current() {
    let e = Env::new("pick");
    let ps = e.providers(&["fake-current"]);
    let mut c = providers::run_check(ps[0].as_ref());
    c.version = Some("1.5".into());
    assert!(run_updates(&ps, Some(vec![c.clone()]), &e.opts(false), &mut no_keys).ok);
    c.version = None;
    c.action = Some(update::check::Action::Uninstall);
    assert!(run_updates(&ps, Some(vec![c]), &e.opts(false), &mut no_keys).ok);
    assert_eq!(e.marks(), ["fake-current@1.5", "fake-current:uninstalled"]);
    assert!(e.log().contains("→ 1.5 (picked)"));
}

#[test]
fn copies_are_cleaned_up_by_the_removal_picked() {
    let e = Env::new("copies");
    let names = ["fake-shared", "fake-separate", "fake-apart"];
    let ps = e.providers(&names);
    let mut checks: Vec<Check> = ps.iter().map(|p| providers::run_check(p.as_ref())).collect();
    for c in &mut checks {
        let copies = c.copies.clone().unwrap();
        c.removal = Some(copies.fix().unwrap_or(&copies.choices[0]).removal.clone());
        c.action = Some(update::check::Action::Uninstall);
    }
    let out = run_updates(&ps, Some(checks), &e.opts(false), &mut no_keys);
    assert_eq!(e.marks(), ["fake-shared:cleaned 2.0", "fake-separate:removed 1.0", "fake-apart:uninstalled all"]);
    let ended: Vec<Ended> = out.results.into_iter().map(|(_, r)| r).collect();
    assert_eq!(ended, [Ended::CleanedUp, Ended::CleanedUp, Ended::Uninstalled]);
    let log = e.log();
    assert!(log.contains("2.0 → clean up") && log.contains("2.0 → remove 1.0"), "{log}");
}

#[test]
fn clean_up_says_what_it_would_do_and_does_nothing_without_a_console() {
    let e = Env::new("clean-up-cli");
    let (code, out) = e.cli(&["--clean-up", "fake-shared"]);
    assert_eq!(code, 2, "{out}");
    assert!(out.contains("installed twice in the same folder.") && out.contains("then install 2.0 once"), "{out}");
    let (code, out) = e.cli(&["--clean-up", "fake-apart"]);
    assert!(code == 1 && out.contains("no fix update can pick"), "{code} {out}");
    let (code, out) = e.cli(&["--clean-up", "fake-old"]);
    assert!(code == 0 && out.contains("nothing to clean up"), "{code} {out}");
    assert_eq!(e.cli(&["--clean-up", "nope"]).0, 1);
    assert!(e.marks().is_empty());
}

fn pid_alive(pid: u32) -> bool {
    update::sys::processes().iter().any(|p| p.pid == pid)
}

#[test]
fn a_run_that_did_not_end_well_drops_the_saved_winget_list() {
    let e = Env::new("winget-list");
    let list = e.opts(false).winget_list;
    let kept = |name: &str, keys: &mut dyn FnMut() -> Option<KeyEvent>| {
        std::fs::write(&list, "{}").unwrap();
        let ended = run_updates(&e.providers(&[name]), None, &e.opts(false), keys).results.remove(0).1;
        (ended, list.exists())
    };
    assert_eq!(kept("fake-old", &mut no_keys), (Ended::Updated, true));
    let (ended, there) = kept("install-throws", &mut no_keys);
    assert!(ended.failed() && !there, "{ended:?}");
    assert_eq!(kept("fake-hang", &mut || Some(esc())), (Ended::Cancelled, false));
}

#[test]
fn esc_twice_stops_the_install_skips_the_rest_and_leaves_no_process() {
    let e = Env::new("cancel");
    let started = Instant::now();
    let mut sent = 0;
    let marks = e.dir.join("marker.txt");
    let mut keys = || {
        // Once the install says it is running, press Esc twice.
        if sent < 2 && std::fs::read_to_string(&marks).is_ok_and(|m| m.contains(":pid:")) {
            sent += 1;
            return Some(esc());
        }
        None
    };
    let out = run_updates(&e.providers(&["fake-hang", "fake-old"]), None, &e.opts(false), &mut keys);
    assert!(out.cancelled && out.ok);
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
    let pid: u32 = e.marks()[0].rsplit(':').next().unwrap().parse().unwrap();
    assert!(!pid_alive(pid), "the install process {pid} still runs");
    assert!(!e.marks().iter().any(|m| m.starts_with("fake-old")));
    let log = e.log();
    assert!(log.contains("skipped (cancelled)") && log.contains("■ cancelled"), "{log}");
}

#[test]
fn a_cancel_also_ends_what_the_install_started_after_its_parent_exited() {
    let e = Env::new("orphan");
    let marks = e.dir.join("marker.txt");
    let mut sent = 0;
    let mut keys = || {
        if sent < 2 && std::fs::read_to_string(&marks).is_ok_and(|m| m.contains(":pid:")) {
            sent += 1;
            return Some(esc());
        }
        None
    };
    let out = run_updates(&e.providers(&["fake-orphan"]), None, &e.opts(false), &mut keys);
    assert!(out.cancelled);
    let orphan: u32 = e.marks().iter().find_map(|m| m.strip_prefix("fake-orphan:orphan:")).unwrap().parse().unwrap();
    let alive = pid_alive(orphan);
    if alive {
        let _ = std::process::Command::new("taskkill.exe").args(["/F", "/PID", &orphan.to_string()]).output();
    }
    assert!(!alive, "the process {orphan} the install started still runs");
}

#[test]
fn a_second_esc_cancels_the_next_program_when_the_first_one_ended_between() {
    let e = Env::new("esc-across");
    let marks = e.dir.join("marker.txt");
    let mut sent = 0;
    let mut keys = || {
        let seen = |name: &str| std::fs::read_to_string(&marks).is_ok_and(|m| m.contains(&format!("{name}:pid:")));
        if (sent == 0 && seen("fake-slow")) || (sent == 1 && seen("fake-hang")) {
            sent += 1;
            return Some(esc());
        }
        None
    };
    let out = run_updates(&e.providers(&["fake-slow", "fake-hang"]), None, &e.opts(false), &mut keys);
    assert!(out.cancelled);
    assert_eq!(out.results, [("fake-slow".to_string(), Ended::Updated), ("fake-hang".to_string(), Ended::Cancelled)]);
}

#[test]
fn one_esc_only_warns_and_the_install_goes_on() {
    let e = Env::new("one-esc");
    let marks = e.dir.join("marker.txt");
    let mut sent = false;
    let mut keys = || {
        if !sent && std::fs::read_to_string(&marks).is_ok_and(|m| m.contains(":pid:")) {
            sent = true;
            return Some(esc());
        }
        None
    };
    let out = run_updates(&e.providers(&["fake-slow"]), None, &e.opts(false), &mut keys);
    assert!(out.ok && !out.cancelled);
    assert!(out.stop_at.is_some(), "the screen after the run is told of the Esc");
    assert!(e.marks().iter().any(|m| m == "fake-slow@1.1"));
    assert!(e.log().contains("press Esc again within 5 s"));
}

#[test]
fn the_install_child_gets_its_parents_theme() {
    let e = Env::new("child-theme");
    // This process's theme, for the time of one install: the other tests here read no colour.
    update::theme::take("light");
    let out = run_updates(&e.providers(&["fake-slow"]), None, &e.opts(false), &mut no_keys);
    update::theme::take("plain");
    assert!(out.ok);
    assert!(e.marks().iter().any(|m| m == "fake-slow:theme:light"), "{:?}", e.marks());
}

#[test]
fn the_install_child_is_told_whether_the_run_is_centred() {
    let e = Env::new("child-centred");
    for (from_menu, centred) in [(true, "fake-slow:centred:true"), (false, "fake-slow:centred:false")] {
        let out = run_updates(&e.providers(&["fake-slow"]), None, &Opts { from_menu, ..e.opts(true) }, &mut no_keys);
        assert!(out.ok);
        assert_eq!(e.marks().iter().rfind(|m| m.contains(":centred:")).map(String::as_str), Some(centred), "{:?}", e.marks());
    }
    // As an argument: a program the install leaves running would keep a variable, and a run
    // started from it later would be centred with no menu.
    let in_env = format!("fake-slow:centred-in-env:{}", std::env::var_os("UPDATE_CENTRED").is_some());
    assert!(e.marks().iter().filter(|m| m.contains(":centred-in-env:")).all(|m| *m == in_env), "{:?}", e.marks());

    // A run from the command line with that variable left in its environment is not centred.
    let centred_marks = || e.marks().into_iter().filter(|m| m.contains(":centred:")).collect::<Vec<_>>();
    let before = centred_marks().len();
    let out = Command::new(EXE)
        .args(["fake-slow", "--force"])
        .env("UPDATE_CENTRED", "1")
        .env("UPDATE_CONFIG", e.config())
        .env("LOCALAPPDATA", &e.dir)
        .env("UPDATE_NO_REFRESH", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(centred_marks()[before..], ["fake-slow:centred:false"], "{:?}", e.marks());
}

#[test]
fn the_install_child_takes_a_parent_that_names_no_theme() {
    let e = Env::new("child-args");
    // An older parent, a newer one with a theme, and one with a list after it: all get past the
    // count of arguments, to the handle that is no number here.
    for args in [
        &["__install", "x", "no-handle", "x.log"][..],
        &["__install", "x", "no-handle", "x.log", "light"],
        &["__install", "x", "no-handle", "x.log", "dark", "more"],
    ] {
        let (code, out) = e.cli(args);
        assert!(code != 0 && out.contains("the result handle isn't a number") && !out.contains("usage"), "{args:?}: {out}");
    }
    let (code, out) = e.cli(&["__install", "x", "no-handle"]);
    assert!(code != 0 && out.contains("usage"), "{out}");
}

#[test]
fn list_prints_a_table_without_the_disabled_rows() {
    let e = Env::new("list");
    std::fs::create_dir_all(e.dir.join("update")).unwrap();
    std::fs::write(e.dir.join(r"update\disabled.json"), r#"["fake-hang"]"#).unwrap();
    let (code, out) = e.cli(&["-l"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("disabled, not checked: fake-hang"), "{out}");
    assert!(out.lines().any(|l| l.starts_with("fake-old") && l.contains("update available")), "{out}");
    assert!(out.lines().any(|l| l.starts_with("fake-current") && l.contains("up to date")), "{out}");
    assert!(!out.lines().any(|l| l.starts_with("fake-hang")), "{out}");
}

#[test]
fn all_installs_what_a_would_pick_and_leaves_a_new_major_version() {
    let e = Env::new("all");
    let config = std::fs::read_to_string(e.config()).unwrap();
    let major = "[[provider]]\nname = \"fake-major\"\nkind = \"fake\"\ninstalled = \"1.0\"\nlatest = \"2.0\"\n";
    let keep = ["fake-current", "fake-old", "fake-absent"];
    let rows: Vec<&str> =
        config.split("[[provider]]").filter(|r| r.contains("self_update") || keep.iter().any(|k| r.contains(&format!("name = \"{k}\"")))).collect();
    std::fs::write(e.config(), format!("{}{major}", rows.join("[[provider]]"))).unwrap();
    let (code, out) = e.cli(&["-a"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(e.marks(), ["fake-old@1.1"], "{out}");
    assert!(out.contains("not installed by --all (update <name> installs it): fake-major"), "{out}");
    let (code, out) = e.cli(&["--all"]);
    assert_eq!(code, 0, "{out}");
}

#[test]
fn an_unknown_flag_or_a_clash_exits_2_with_the_help() {
    let e = Env::new("usage");
    for (args, why) in [(&["fake-old", "--forse"][..], "unknown option --forse"), (&["-l", "-a"][..], "--list and --all don't go together")] {
        let (code, out) = e.cli(args);
        assert_eq!(code, 2, "{out}");
        assert!(out.contains(why) && out.contains("update -l, --list"), "{out}");
    }
    assert!(e.marks().is_empty(), "nothing ran");
    let (code, out) = e.cli(&["fake-old", "--version"]);
    assert!(code == 2 && out.contains("--versions <name>"), "{out}");
    let (code, out) = e.cli(&["--completions", "fish"]);
    assert!(code == 2 && out.contains("no completion for \"fish\"") && out.contains("update -l, --list"), "{out}");
}

#[test]
fn version_completions_and_tab_answers_come_from_the_exe() {
    let e = Env::new("small");
    let (code, out) = e.cli(&["--version"]);
    assert!(code == 0 && out.trim() == format!("update {}", env!("CARGO_PKG_VERSION")), "{out}");
    let (code, out) = e.cli(&["--completions", "bash"]);
    assert!(code == 0 && out.contains("complete -F"), "{out}");
    // Tab: the word comes as "=word", the glue's way past Windows PowerShell dropping "".
    let (code, out) = e.cli(&["__complete", "=fake-o"]);
    assert_eq!((code, out.lines().collect::<Vec<_>>()), (0, vec!["fake-old", "fake-orphan"]), "{out}");
    let (_, out) = e.cli(&["__complete", "=", "fake-old"]);
    assert!(!out.lines().any(|l| l == "fake-old"), "a name typed isn't offered again: {out}");
}

#[test]
fn all_exits_1_when_a_check_fails() {
    let e = Env::new("all-check");
    let config = std::fs::read_to_string(e.config()).unwrap();
    let rows: Vec<&str> = config.split("[[provider]]").filter(|r| r.contains("self_update") || r.contains("name = \"fake-current\"")).collect();
    let throws = "[[provider]]\nname = \"check-throws\"\nkind = \"fake\"\nfail_check = \"page layout changed\"\n";
    std::fs::write(e.config(), format!("{}{throws}", rows.join("[[provider]]"))).unwrap();
    let (code, out) = e.cli(&["-a"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("page layout changed"), "{out}");
}

#[test]
fn update_by_name_installs_and_fails_with_exit_1() {
    let e = Env::new("names");
    let (code, out) = e.cli(&["fake-old"]);
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains('\x1b'), "no colours or links in a pipe: {out:?}");
    assert!(out.contains("fake-old · 1 of 1 · 1.0 → 1.1") && out.contains("Log: "), "{out}");
    assert_eq!(e.marks(), ["fake-old@1.1"]);
    let (code, _) = e.cli(&["install-throws"]);
    assert_eq!(code, 1);
    let (code, out) = e.cli(&["nope"]);
    assert_eq!(code, 1);
    assert!(out.contains("no provider named nope. Known: fake-absent, fake-absent-broken, fake-apart, fake-current"), "{out}");
    // An error goes to the console as text, whatever it quotes.
    let (_, out) = e.cli(&["a\x1b]0;pwned\x07"]);
    assert!(out.contains("no provider named a]0;pwned") && !out.contains('\x1b'), "{out:?}");
    assert!(Path::new(&e.dir.join(r"update\logs")).is_dir());
}

#[test]
fn a_first_run_makes_the_users_list_from_the_example() {
    let e = Env::new("first-run");
    let run = || {
        let out = Command::new(EXE).arg("nope").env_remove("UPDATE_CONFIG").env("APPDATA", &e.dir).env("LOCALAPPDATA", &e.dir).output().unwrap();
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let made = e.dir.join(r"update\providers.toml");
    let err = run();
    assert!(err.contains("from the example list") && err.contains("no provider named nope"), "{err}");
    assert_eq!(std::fs::read_to_string(&made).unwrap(), update::providers::EXAMPLE);
    // Made once: the user's edits stay.
    std::fs::write(&made, "[[provider]]\nname = \"mine\"\nkind = \"fake\"\n").unwrap();
    let err = run();
    assert!(!err.contains("from the example list") && err.contains("Known: mine"), "{err}");
}

#[test]
fn discover_goes_on_where_winget_is_not_installed() {
    let e = Env::new("nowinget");
    // A PATH and a home folder that hold no tool at all.
    let out = Command::new(EXE)
        .args(["--discover", "--print"])
        .env("UPDATE_CONFIG", e.config())
        .env("LOCALAPPDATA", &e.dir)
        .env("APPDATA", &e.dir)
        .env("USERPROFILE", &e.dir)
        .env("PATH", &e.dir)
        .output()
        .unwrap();
    let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(0), "{stdout}{stderr}");
    assert!(stderr.contains("winget's programs are left out: winget isn't installed"), "{stderr}");
    assert!(stdout.contains("Your list already covers every program found."), "{stdout}");
}

/// An offer of `update --install`: a fake program with these settings, as a row the list lacks,
/// or (with no settings) the row `name` the list has.
fn offer(e: &Env, name: &str, settings: Option<&str>) -> update::install_new::Offer {
    let marker = e.dir.join("marker.txt").to_string_lossy().replace('\\', "\\\\");
    let toml = settings.map(|s| format!("[[provider]]\nname = \"{name}\"\nkind = \"fake\"\nmarker = \"{marker}\"\n{s}")).unwrap_or_default();
    let row = update::discover::Candidate { name: name.into(), title: name.into(), detail: String::new(), toml };
    let listed = if settings.is_none() { update::install_new::Listed::Row } else { update::install_new::Listed::No };
    update::install_new::Offer { row, listed, word: format!("Acme.{name}") }
}

/// The tool runner of a test that has no `<tool>:<package>` word.
fn no_tool(exe: &str, _: &[String]) -> anyhow::Result<(i32, Vec<String>)> {
    panic!("{exe} was run")
}

/// Installs an offer: how it ended, and what it said.
fn install_offer_ended(e: &Env, o: &update::install_new::Offer, keys: &mut dyn FnMut() -> Option<KeyEvent>) -> (update::install_new::End, String) {
    install_offer_at(e, o, None, keys).unwrap()
}

/// Installs an offer at a version, or at the latest with none.
fn install_offer_at(
    e: &Env,
    o: &update::install_new::Offer,
    version: Option<&str>,
    keys: &mut dyn FnMut() -> Option<KeyEvent>,
) -> anyhow::Result<(update::install_new::End, String)> {
    let _g = ONE_RUN.lock().unwrap_or_else(|e| e.into_inner());
    let mut said = Vec::new();
    let end = update::install_new::install_offer(&e.config(), o, version, &e.opts(false), keys, &mut |l| said.push(l))?;
    Ok((end, said.join("\n")))
}

/// Installs an offer that nobody cancels: the exit code, and what it said.
fn install_offer(e: &Env, o: &update::install_new::Offer, keys: &mut dyn FnMut() -> Option<KeyEvent>) -> (i32, String) {
    let (end, said) = install_offer_ended(e, o, keys);
    assert!(!end.cancelled, "{said}");
    (end.code, said)
}

#[test]
fn a_new_program_is_installed_and_its_row_added() {
    let e = Env::new("install-new");
    let before = std::fs::read_to_string(e.config()).unwrap();
    let new = offer(&e, "fake-new", Some("latest = \"1.0\"\n"));
    let (code, said) = install_offer(&e, &new, &mut no_keys);
    assert_eq!((code, said), (0, format!("Installed Acme.fake-new. Added it to {} as fake-new.", e.config().display())));
    assert_eq!(e.marks(), ["fake-new@1.0"]);
    assert_eq!(std::fs::read_to_string(e.config()).unwrap(), format!("{before}\n{}", new.row.toml));
    assert!(providers::load(&e.config()).unwrap().iter().any(|p| p.meta().name == "fake-new"));

    // One already installed only gets its row.
    let here = offer(&e, "fake-here", Some("installed = \"2.0\"\nlatest = \"3.0\"\n"));
    let (code, said) = install_offer(&e, &here, &mut no_keys);
    assert_eq!((code, said), (0, format!("Already installed: Acme.fake-here. Added it to {} as fake-here.", e.config().display())));
    assert_eq!(e.marks(), ["fake-new@1.0"]);
    assert!(std::fs::read_to_string(e.config()).unwrap().ends_with(&here.row.toml));
}

#[test]
fn a_new_program_is_installed_at_the_version_asked_for() {
    let e = Env::new("install-version");
    let before = std::fs::read_to_string(e.config()).unwrap();
    let versions = "latest = \"3.0\"\nlist = [\"3.0\", \"2.1\", \"2.0\"]\n";
    let at = |o: &update::install_new::Offer, v: &str| install_offer_at(&e, o, Some(v), &mut no_keys);

    // A version the program never had: nothing is installed, and the list is as it was.
    let new = offer(&e, "fake-v", Some(versions));
    assert_eq!(at(&new, "2.5").unwrap_err().to_string(), "fake-v has no version 2.5. Nearest: 2.1, 2.0");
    assert!(e.marks().is_empty());
    assert_eq!(std::fs::read_to_string(e.config()).unwrap(), before);

    let (end, said) = at(&new, "2.0").unwrap();
    assert_eq!((end.code, said), (0, format!("Installed Acme.fake-v. Added it to {} as fake-v.", e.config().display())));
    assert_eq!(e.marks(), ["fake-v@2.0"]);
    // With no version it is the latest.
    let (code, _) = install_offer(&e, &offer(&e, "fake-w", Some(versions)), &mut no_keys);
    assert_eq!((code, e.marks().last().map(String::as_str)), (0, Some("fake-w@3.0")));

    // One that is installed keeps its version, and the line says what changes it: not listed
    // yet, listed, and covered by a group row that can't. A version it never had is refused
    // before its row is added, and the version it has needs no line.
    let here = offer(&e, "fake-here", Some("installed = \"1.0\"\nlatest = \"3.0\"\nlist = [\"3.0\", \"2.0\", \"1.0\"]\n"));
    assert_eq!(at(&here, "2.5").unwrap_err().to_string(), "fake-here has no version 2.5. Nearest: 2.0");
    assert_eq!(std::fs::read_to_string(e.config()).unwrap().matches("fake-here").count(), 0);
    let (end, said) = at(&offer(&e, "fake-same", Some("installed = \"1.0\"\nlist = [\"2.0\", \"1.0\"]\n")), "1.0").unwrap();
    assert_eq!((end.code, said), (0, format!("Already installed: Acme.fake-same. Added it to {} as fake-same.", e.config().display())));
    let (end, said) = at(&here, "2.0").unwrap();
    assert!(end.code == 0 && said.ends_with("as fake-here.\nIts version was left as it is: update fake-here@2.0 installs that one."), "{said}");
    let current = offer(&e, "fake-current", None);
    assert_eq!(at(&current, "0.5").unwrap_err().to_string(), "fake-current has no version 0.5. Nearest: 2.0, 1.5, 1.4.2");
    let (end, said) = at(&current, "1.5").unwrap();
    assert_eq!(
        (end.code, said.as_str()),
        (
            0,
            "Acme.fake-current is already installed, and in your list as fake-current.\nIts version was left as it is: update fake-current@1.5 installs that one."
        )
    );
    let (end, said) = at(&current, "2.0").unwrap();
    assert_eq!((end.code, said.as_str()), (0, "Acme.fake-current is already installed, and in your list as fake-current."));
    let covered = update::install_new::Offer {
        row: update::discover::Candidate { toml: String::new(), ..offer(&e, "fake-current", None).row },
        listed: update::install_new::Listed::Group(here.row.clone()),
        ..here.clone()
    };
    let (end, said) = at(&covered, "2.0").unwrap();
    assert_eq!((end.code, said.as_str()), (0, "Already installed: Acme.fake-here, which your row fake-current covers.\nIts version was left as it is."));
    assert_eq!(e.marks().len(), 2, "{:?}", e.marks());

    // A program that lists no versions can't be asked for one: a listed row that isn't installed.
    assert_eq!(at(&offer(&e, "fake-absent", None), "0.9").unwrap_err().to_string(), "fake-absent lists no versions, so it can't be installed at 0.9");
    assert_eq!(e.marks().len(), 2, "{:?}", e.marks());
    assert!(std::fs::read_to_string(e.config()).unwrap().starts_with(&before));
}

#[test]
fn the_list_changes_only_after_the_install_worked() {
    let e = Env::new("install-new-fails");
    let before = std::fs::read_to_string(e.config()).unwrap();
    let unchanged = || assert_eq!(std::fs::read_to_string(e.config()).unwrap(), before);
    let (code, said) = install_offer(&e, &offer(&e, "fake-broken", Some("latest = \"1.0\"\nfail_install = \"exit code 1603\"\n")), &mut no_keys);
    assert_eq!((code, said.as_str()), (1, "Acme.fake-broken was not installed, and your list is as it was."));
    unchanged();
    assert_eq!(install_offer(&e, &offer(&e, "fake-unknown", Some("fail_check = \"no answer\"\n")), &mut no_keys).0, 1);
    unchanged();

    // While an install runs the list is as it was, so whatever ends the install leaves it so:
    // Esc twice here, and as well Ctrl+C or a closed window, which no code runs after.
    let marks = e.dir.join("marker.txt");
    let (mut sent, mut seen_running) = (0, false);
    let mut keys = || {
        if sent < 2 && std::fs::read_to_string(&marks).is_ok_and(|m| m.contains(":list-in-env:")) {
            assert_eq!(std::fs::read_to_string(e.config()).unwrap(), before, "the list changed during the install");
            seen_running = true;
            sent += 1;
            return Some(esc());
        }
        None
    };
    // A cancelled install is told apart from a failed one: the words after it are then left.
    let (end, _) = install_offer_ended(&e, &offer(&e, "fake-long", Some("latest = \"1.0\"\nsleep_ms = 30000\n")), &mut keys);
    assert_eq!(end, update::install_new::End { code: 1, cancelled: true });
    assert!(seen_running);
    unchanged();
    // The list in temp is gone after the install, so nothing the install starts may inherit its
    // path: the install's environment names the list this process's own does, or none.
    let mine = std::env::var_os("UPDATE_CONFIG").unwrap_or_default();
    assert!(e.marks().iter().any(|m| *m == format!("fake-long:list-in-env:{}", mine.to_string_lossy())), "{:?}", e.marks());
    assert!(!e.marks().iter().any(|m| m.starts_with("fake-long@")), "{:?}", e.marks());

    // A row that doesn't load is never added, and nothing runs.
    let bad = offer(&e, "fake-bad", Some("no_such_setting = 1\n"));
    {
        let _g = ONE_RUN.lock().unwrap_or_else(|e| e.into_inner());
        assert!(update::install_new::install_offer(&e.config(), &bad, None, &e.opts(false), &mut no_keys, &mut |_| {}).is_err());
    }
    unchanged();

    // A row the list can't take after all (its name was taken meanwhile): the program is
    // installed, the list is as it was, and the row is shown so nothing is lost.
    let taken = offer(&e, "fake-current", Some("latest = \"1.0\"\n"));
    let (code, said) = install_offer(&e, &taken, &mut no_keys);
    assert_eq!(code, 1);
    assert!(
        said.starts_with("Installed Acme.fake-current, but its row couldn't be added to your list: ") && said.ends_with(taken.row.toml.trim_end()),
        "{said}"
    );
    assert!(e.marks().iter().any(|m| m == "fake-current@1.0"), "{:?}", e.marks());
    unchanged();
}

#[test]
fn a_program_the_list_has_is_installed_only_when_it_is_not() {
    let e = Env::new("install-listed");
    let before = std::fs::read_to_string(e.config()).unwrap();
    let (code, said) = install_offer(&e, &offer(&e, "fake-current", None), &mut no_keys);
    assert_eq!((code, said.as_str()), (0, "Acme.fake-current is already installed, and in your list as fake-current."));
    assert!(e.marks().is_empty());
    let (code, said) = install_offer(&e, &offer(&e, "fake-absent", None), &mut no_keys);
    assert_eq!((code, said.as_str()), (0, "Installed fake-absent, which your list already had."));
    assert_eq!(e.marks(), ["fake-absent@1.0"]);
    assert_eq!(install_offer(&e, &offer(&e, "fake-absent-broken", None), &mut no_keys).0, 1);
    assert_eq!(std::fs::read_to_string(e.config()).unwrap(), before);
}

#[test]
fn a_program_a_group_row_covers_is_installed_and_gets_no_row() {
    let e = Env::new("install-group");
    let before = std::fs::read_to_string(e.config()).unwrap();
    // The picker shows the covering row; the row of its own is what installs.
    let covered = |own: update::install_new::Offer| update::install_new::Offer {
        row: update::discover::Candidate { toml: String::new(), ..offer(&e, "fake-current", None).row },
        listed: update::install_new::Listed::Group(own.row),
        ..own
    };
    let (code, said) = install_offer(&e, &covered(offer(&e, "fake-member", Some("latest = \"1.0\"\n"))), &mut no_keys);
    assert_eq!((code, said.as_str()), (0, "Installed Acme.fake-member, which your row fake-current covers."));
    assert_eq!(e.marks(), ["fake-member@1.0"]);
    // Installed already: nothing runs.
    let (code, said) = install_offer(&e, &covered(offer(&e, "fake-there", Some("installed = \"1.0\"\nlatest = \"2.0\"\n"))), &mut no_keys);
    assert_eq!((code, said.as_str()), (0, "Already installed: Acme.fake-there, which your row fake-current covers."));
    assert_eq!(install_offer(&e, &covered(offer(&e, "fake-broken", Some("latest = \"1.0\"\nfail_install = \"exit code 1603\"\n"))), &mut no_keys).0, 1);
    assert_eq!(e.marks(), ["fake-member@1.0"]);
    assert_eq!(std::fs::read_to_string(e.config()).unwrap(), before);
}

#[test]
fn a_word_that_finds_nothing_or_several_installs_nothing() {
    use update::install_new::{Io, Matches, run};
    let e = Env::new("install-word");
    let before = std::fs::read_to_string(e.config()).unwrap();
    let pkg = |name: &str, id: &str| update::winget::Package {
        id: id.into(),
        version: "1.0".into(),
        available: String::new(),
        name: name.into(),
        source: "winget".into(),
    };
    let nothing = |_: &str| Ok(Matches::default());
    let two = |_: &str| Ok(Matches { winget: vec![pkg("Acme Tool", "Acme.Tool"), pkg("Acme Tool CLI", "Acme.Tool.CLI")], ..Default::default() });
    let down = |_: &str| Err(anyhow::anyhow!("winget isn't installed"));
    // An npm package alone, with winget searched or not: never put under the picker's cursor.
    let npm_alone = |_: &str| Ok(Matches { npm: Some(("tool".into(), "1.0".into())), ..Default::default() });
    let npm_without_winget = |_: &str| {
        Ok(Matches { npm: Some(("tool".into(), "1.0".into())), left_out: Some("winget's programs are left out: no winget".into()), ..Default::default() })
    };
    let go = |search: &dyn Fn(&str) -> anyhow::Result<Matches>, choose: Option<&mut update::install_new::Choose>| {
        // Owned by the closure that fills it, so it borrows nothing the picker's closure does.
        let said = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (mut keys, lines) = (no_keys, said.clone());
        let mut say = move |l: String| lines.borrow_mut().push(l);
        let code = run(&e.config(), "tool", &e.opts(false), Io { search, choose: choose.map(|c| &mut *c), next_key: &mut keys, tool: &no_tool, say: &mut say });
        code.map(|c| (c, said.borrow().join("\n")))
    };
    assert_eq!(go(&nothing, None).unwrap(), (1, "Looking for tool...\nFound no program for tool.".into()));
    // A word with a version is looked for without it, and one with an @ and no version is refused.
    let asked = std::cell::RefCell::new(Vec::new());
    let noting = |w: &str| {
        asked.borrow_mut().push(w.to_string());
        Ok(Matches::default())
    };
    for (word, code) in [("tool@1.0", Some(1)), ("npm:@acme/tool@1.0", Some(1)), ("tool@", None)] {
        let (mut keys, mut said) = (no_keys, Vec::new());
        let end = run(&e.config(), word, &e.opts(false), Io { search: &noting, choose: None, next_key: &mut keys, tool: &no_tool, say: &mut |l| said.push(l) });
        assert_eq!(end.as_ref().ok().copied(), code, "{word}: {end:?} {said:?}");
    }
    assert_eq!(*asked.borrow(), ["tool", "npm:@acme/tool"]);
    // No console to ask on: each choice with the word that installs it.
    let (code, said) = go(&two, None).unwrap();
    assert_eq!(code, 2);
    assert!(said.ends_with("words on the left:\n  Acme.Tool      Acme Tool\n  Acme.Tool.CLI  Acme Tool CLI"), "{said}");
    // The picker shows both, and Esc there installs nothing.
    let mut seen = 0;
    let mut none = |rows: &[update::discover::Candidate]| {
        seen = rows.len();
        None
    };
    assert_eq!(go(&two, Some(&mut none)).unwrap(), (0, "Looking for tool...\nInstalled nothing.".into()));
    assert_eq!(seen, 2);
    let mut asked = false;
    let mut first_row = |_: &[update::discover::Candidate]| {
        asked = true;
        Some(0)
    };
    let (code, said) = go(&npm_alone, Some(&mut first_row)).unwrap();
    assert!(code == 2 && said.ends_with("  npm:tool  tool"), "{said}");
    // Why winget's programs are missing is said where it is read, not behind a picker.
    let (code, said) = go(&npm_without_winget, Some(&mut first_row)).unwrap();
    assert!(code == 2 && said.contains("\nwinget's programs are left out: no winget\n") && said.ends_with("  npm:tool  tool"), "{said}");
    assert!(!asked, "the picker opened on an npm package alone");
    assert!(go(&down, None).is_err());
    assert_eq!(std::fs::read_to_string(e.config()).unwrap(), before);
    assert!(e.marks().is_empty());

    // Several words: each gets its turn, and an error is said with its word.
    // A tool word runs its tool and is searched for by nobody; the next word still gets its turn.
    let ran = std::cell::RefCell::new(Vec::new());
    let tool = |exe: &str, args: &[String]| {
        ran.borrow_mut().push(format!("{exe} {}", args.join(" ")));
        Ok((3, vec!["no such tool".to_string()]))
    };
    let mut lines = Vec::new();
    let code = update::install_new::run_all(
        &e.config(),
        &["uv:ruff".to_string(), "a".to_string()],
        &e.opts(false),
        Io {
            search: &|w: &str| if w == "a" { Ok(Matches::default()) } else { panic!("{w} was searched for") },
            choose: None,
            next_key: &mut no_keys,
            tool: &tool,
            say: &mut |l| lines.push(l),
        },
    );
    assert_eq!(code.unwrap(), 1);
    assert_eq!(lines.join("\n"), "Running uv tool install ruff...\nuv:ruff: uv exited with code 3: no such tool\n\nLooking for a...\nFound no program for a.");
    assert_eq!(*ran.borrow(), ["uv tool install ruff"]);

    // The choices that are printed keep the version asked for.
    let words = ["a".to_string(), "b".to_string(), "c@1.5".to_string()];
    let by_word = |w: &str| match w {
        "a" => Ok(Matches::default()),
        "b" => Err(anyhow::anyhow!("winget isn't installed")),
        _ => two(w),
    };
    let said = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let (mut keys, lines) = (no_keys, said.clone());
    let mut say = move |l: String| lines.borrow_mut().push(l);
    let code = update::install_new::run_all(
        &e.config(),
        &words,
        &e.opts(false),
        Io { search: &by_word, choose: None, next_key: &mut keys, tool: &no_tool, say: &mut say },
    )
    .unwrap();
    let said = said.borrow().join("\n");
    assert_eq!(code, 1, "{said}");
    assert!(
        said.starts_with(
            "Looking for a...\nFound no program for a.\n\nLooking for b...\nb: winget isn't installed\n\nLooking for c...\nc could be any of these."
        ) && said.ends_with("\n  Acme.Tool@1.5      Acme Tool\n  Acme.Tool.CLI@1.5  Acme Tool CLI"),
        "{said}"
    );
    // One word alone: its error is the caller's.
    let one = update::install_new::run_all(
        &e.config(),
        &words[1..2],
        &e.opts(false),
        Io { search: &by_word, choose: None, next_key: &mut keys, tool: &no_tool, say: &mut say },
    );
    assert_eq!(one.unwrap_err().to_string(), "winget isn't installed");

    let (code, out) = e.cli(&["--install"]);
    assert!(code == 2 && out.contains("usage: update --install <word>..."), "{out}");
    // Through the program: a word that is no npm package name, then one more that is none.
    let (code, out) = e.cli(&["--install", "npm:../a", "npm:../b"]);
    assert!(code == 1 && out.contains("npm:../a: ../a is no npm package name") && out.contains("npm:../b: ../b is no npm package name"), "{out}");
    // A word npm would install from a folder or a URL never reaches it.
    let (code, out) = e.cli(&["--install", "npm:../tool"]);
    assert!(code == 1 && out.contains("../tool is no npm package name"), "{out}");
    // A word with a tool's prefix goes to that tool's rules, a version with it too, and none of
    // them is searched for.
    let (code, out) = e.cli(&["--install", "scoop:../a", "pnpm:@acme/../b", "choco:git@--force"]);
    assert!(
        code == 1
            && out.contains("scoop:../a: ../a is no scoop package name")
            && out.contains("pnpm:@acme/../b: @acme/../b is no pnpm package name")
            && out.contains("choco:git@--force: --force is no version choco can be asked for")
            && !out.contains("Looking for"),
        "{out}"
    );
    assert_eq!(std::fs::read_to_string(e.config()).unwrap(), before);
}

#[test]
fn a_version_is_listed_and_picked_from_the_command_line() {
    let e = Env::new("cli-pick");
    let (code, out) = e.cli(&["--versions", "fake-current"]);
    assert_eq!((code, out.lines().collect::<Vec<_>>()), (0, vec!["2.0  ← installed", "1.5", "1.4.2"]), "{out}");
    let (code, out) = e.cli(&["fake-current@1.5", "fake-old"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("2.0 → 1.5 (picked)"), "{out}");
    assert_eq!(e.marks(), ["fake-current@1.5", "fake-old@1.1"]);
    // The saved list prints at once, and the run moved its installed mark.
    let (_, out) = e.cli(&["--versions", "fake-current"]);
    assert_eq!(out.lines().collect::<Vec<_>>(), ["2.0", "1.5  ← installed", "1.4.2"], "{out}");
    let (code, out) = e.cli(&["fake-current@1.4"]);
    assert_eq!(code, 1);
    assert!(out.contains("fake-current has no version 1.4. Nearest: 1.4.2"), "{out}");
}

#[test]
fn a_check_that_fails_becomes_the_rows_error() {
    let e = Env::new("check");
    std::fs::write(e.config(), "[[provider]]\nname = \"x\"\nkind = \"fake\"\nfail_check = \"page layout changed\"\n").unwrap();
    let ps = e.providers(&["x"]);
    let c: Check = providers::run_check(ps[0].as_ref());
    assert_eq!(c.error.as_deref(), Some("page layout changed"));
    let out = run_updates(&ps, Some(vec![c]), &e.opts(true), &mut no_keys);
    assert!(!out.ok);
    assert!(e.log().contains("✗ check failed: page layout changed"));
}

#[test]
fn the_check_and_result_never_sit_in_temp_and_a_big_check_gets_through() {
    let e = Env::new("pipes");
    let marks = e.dir.join("marker.txt");
    let mine = format!("update-install-{}-", std::process::id());
    let mut seen = Vec::new();
    let mut keys = || {
        // While the slow install runs, look for the folder that held check.json and result.txt.
        if std::fs::read_to_string(&marks).is_ok_and(|m| m.contains(":pid:")) {
            let all = std::fs::read_dir(std::env::temp_dir()).unwrap().flatten();
            seen.extend(all.map(|d| d.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with(&mine)));
        }
        None
    };
    let ps = e.providers(&["fake-slow"]);
    // Far more than a pipe holds, so the parent's write has to wait for the child's read.
    let mut c = providers::run_checks(&ps).remove(0);
    c.data = serde_json::json!({ "pad": "x".repeat(400_000) });
    let out = run_updates(&ps, Some(vec![c]), &e.opts(false), &mut keys);
    assert!(out.ok, "{:?}", out.results);
    assert_eq!(out.results[0].1, Ended::Updated);
    assert!(seen.is_empty(), "a temp folder held the install's files: {seen:?}");
}

/// The icons on a desktop of the test's own.
fn icons(dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

#[test]
fn an_install_adds_no_desktop_icon_unless_the_list_says_so() {
    let e = Env::new("icons");
    let desktop = e.dir.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    std::fs::write(desktop.join("Mine.lnk"), "").unwrap();
    // The fake's marker is the icon its install makes.
    let icon = desktop.join("App.lnk").to_string_lossy().replace('\\', "\\\\");
    std::fs::write(
        e.config(),
        format!("[[provider]]\nname = \"app\"\nkind = \"fake\"\ninstalled = \"1.0\"\nlatest = \"1.1\"\nlist = [\"1.1\"]\nmarker = \"{icon}\"\n"),
    )
    .unwrap();
    assert!(!providers::list(&e.config()).unwrap().desktop_icons);
    let clean = Some(update::desktop::Desktop::new(vec![desktop.clone()], |f| std::fs::remove_file(f)));
    let ps = e.providers(&["app"]);

    let out = run_updates(&ps, None, &Opts { desktop: clean.clone(), ..e.opts(false) }, &mut no_keys);
    assert!(out.ok, "{:?}", out.results);
    assert_eq!(icons(&desktop), ["Mine.lnk"]);
    assert!(e.log().contains("removed from the desktop: App (desktop_icons = true"), "{}", e.log());

    // An uninstall adds no program, so it leaves the desktop as it finds it.
    let mut c = providers::run_checks(&ps).remove(0);
    c.action = Some(update::check::Action::Uninstall);
    let out = run_updates(&ps, Some(vec![c]), &Opts { desktop: clean.clone(), ..e.opts(false) }, &mut no_keys);
    assert_eq!(out.results[0].1, Ended::Uninstalled);
    assert_eq!(icons(&desktop), ["App.lnk", "Mine.lnk"]);
    std::fs::remove_file(desktop.join("App.lnk")).unwrap();

    // The setting on: the icon stays, and a later run with it off leaves the one that was there.
    let out = run_updates(&ps, None, &e.opts(false), &mut no_keys);
    assert!(out.ok, "{:?}", out.results);
    assert_eq!(icons(&desktop), ["App.lnk", "Mine.lnk"]);
    let out = run_updates(&ps, None, &Opts { desktop: clean, ..e.opts(true) }, &mut no_keys);
    assert!(out.ok, "{:?}", out.results);
    assert_eq!(icons(&desktop), ["App.lnk", "Mine.lnk"]);
}

#[test]
fn an_icon_of_the_users_that_comes_back_during_the_next_install_stays() {
    let e = Env::new("late-icon");
    let desktop = e.dir.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    let mine = desktop.join("Mine.lnk");
    std::fs::write(&mine, "").unwrap();
    let path = |f: &std::path::Path| f.to_string_lossy().replace('\\', "\\\\");
    let row = |name: &str, marker: &std::path::Path| {
        format!("[[provider]]\nname = \"{name}\"\nkind = \"fake\"\ninstalled = \"1.0\"\nlatest = \"1.1\"\nmarker = \"{}\"\n", path(marker))
    };
    std::fs::write(e.config(), row("a", &e.dir.join("a.txt")) + &row("b", &mine)).unwrap();
    // The icon goes during a's install; b's install writes it again.
    let mut went = false;
    let mut keys = || {
        if !went {
            std::fs::remove_file(&mine).unwrap();
            went = true;
        }
        None
    };
    let clean = update::desktop::Desktop::new(vec![desktop.clone()], |f| std::fs::remove_file(f));
    let out = run_updates(&e.providers(&["a", "b"]), None, &Opts { desktop: Some(clean), ..e.opts(false) }, &mut keys);
    assert!(out.ok, "{:?}", out.results);
    assert!(std::fs::read_to_string(&mine).unwrap().contains("b@1.1"));
}

#[test]
fn a_tools_package_adds_no_desktop_icon_either() {
    let e = Env::new("tool-icons");
    let desktop = e.dir.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    let opts = Opts { desktop: Some(update::desktop::Desktop::new(vec![desktop.clone()], |f| std::fs::remove_file(f))), ..e.opts(false) };
    // Also when the tool fails after it made one.
    for code in [0, 1] {
        let tool = |_: &str, _: &[String]| {
            std::fs::write(desktop.join("App.lnk"), "").unwrap();
            Ok((code, vec!["done".to_string()]))
        };
        let mut said = Vec::new();
        let io = update::install_new::Io { search: &|_| unreachable!(), choose: None, next_key: &mut no_keys, tool: &tool, say: &mut |l| said.push(l) };
        let r = update::install_new::run_all(&e.config(), &["choco:app".to_string()], &opts, io);
        assert_eq!(r.is_ok(), code == 0, "{r:?}");
        assert!(icons(&desktop).is_empty());
        assert!(said.last().unwrap().starts_with("removed from the desktop: App ("), "{said:?}");
    }
}

#[test]
fn an_icon_that_comes_back_with_the_next_word_stays() {
    let e = Env::new("word-icons");
    let desktop = e.dir.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    let mine = desktop.join("Mine.lnk");
    std::fs::write(&mine, "").unwrap();
    let opts = Opts { desktop: Some(update::desktop::Desktop::new(vec![desktop.clone()], |f| std::fs::remove_file(f))), ..e.opts(false) };
    // The first word's install takes the icon, the second's writes it again.
    let tool = |_: &str, _: &[String]| {
        if mine.exists() {
            std::fs::remove_file(&mine).unwrap()
        } else {
            std::fs::write(&mine, "").unwrap()
        }
        Ok((0, vec!["done".to_string()]))
    };
    let io = update::install_new::Io { search: &|_| unreachable!(), choose: None, next_key: &mut no_keys, tool: &tool, say: &mut |_| {} };
    let words = ["choco:a".to_string(), "choco:b".to_string()];
    assert_eq!(update::install_new::run_all(&e.config(), &words, &opts, io).unwrap(), 0);
    assert_eq!(icons(&desktop), ["Mine.lnk"]);
}

#[test]
fn a_command_whose_program_is_gone_goes_before_a_run_and_not_for_a_list() {
    // Such a run leaves the commands alone.
    if update::sys::is_elevated() {
        return;
    }
    let e = Env::new("links");
    let folder = e.dir.join("p");
    std::fs::create_dir(&folder).unwrap();
    let link = folder.join("tool.exe");
    std::fs::write(&link, "").unwrap();
    let made = serde_json::json!({ "made": [{
        "id": "Update.Test.NoSuchPackage",
        "command": "tool",
        "link": link,
        "target": folder.join("tool-x64.exe"),
        "file": update::sys::file_id(&link).unwrap(),
    }] });
    std::fs::create_dir_all(e.dir.join("update")).unwrap();
    std::fs::write(e.dir.join(r"update\links.json"), made.to_string()).unwrap();
    e.cli(&["--list"]);
    assert!(link.exists());
    let (code, out) = e.cli(&["fake-current"]);
    assert_eq!(code, 0, "{out}");
    assert!(!folder.exists(), "{out}");
}
