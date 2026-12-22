//! Scheduled tasks that a row stops before its install and starts again after, such as a
//! helper that holds a driver open, which the installer can't replace while it runs.

use crate::{step, sys, tool};
use anyhow::{Result, bail};

/// Characters Task Scheduler refuses in a task's name, besides the folder separator.
const BAD: &[char] = &['/', ':', '*', '?', '"', '<', '>', '|'];

/// A name is `\Folder\Task`, or a bare `Task` in the root folder.
pub fn check_names(names: &[String]) -> Result<()> {
    for n in names {
        let (_, leaf) = split(n);
        if leaf.trim().is_empty() || n.contains(BAD) || n.chars().any(char::is_control) || n.contains(r"\\") {
            bail!("stop_tasks: \"{n}\" is not a task name, which looks like \\Folder\\Task");
        }
    }
    Ok(())
}

/// The folder, with its closing backslash as Task Scheduler writes it, and the task's name.
fn split(name: &str) -> (String, &str) {
    match name.rfind('\\') {
        Some(i) => {
            let dir = &name[..=i];
            (if dir.starts_with('\\') { dir.to_string() } else { format!("\\{dir}") }, &name[i + 1..])
        }
        None => ("\\".into(), name),
    }
}

/// The variable that carries the tasks to the scripts, as JSON: the scripts hold no name, so no
/// name can end a string in them or run as code.
const VAR: &str = "UPDATE_TASKS";

/// The scripts' shared start: `$a`, the tasks, each with its folder `p` and name `n`, and `$get`,
/// which finds one through Task Scheduler's COM interface. That interface takes a name as it is
/// (the ScheduledTasks cmdlets read `[` and `]` in one as a pattern) and gives the state as a
/// number, whatever the language of Windows. Windows PowerShell's ConvertFrom-Json passes a list
/// on as one object, so ForEach-Object takes it apart.
const READ: &str = "$a = @($env:UPDATE_TASKS | ConvertFrom-Json | ForEach-Object { $_ }); \
    $svc = New-Object -ComObject Schedule.Service; $svc.Connect(); \
    $get = { param($t) $f = $t.p.TrimEnd([char]92); if (-not $f) { $f = [string][char]92 }; $svc.GetFolder($f).GetTask($t.n) }; ";

/// Stops each running task (state 4) in turn and waits up to 10 s for it to end, printing
/// "done <index>" for each; on the first failure prints "error: <why>" and exits 1.
const STOP: &str = "try { for ($i = 0; $i -lt $a.Count; $i++) { $t = & $get $a[$i]; \
    if ($t.State -eq 4) { $t.Stop(0); \
      for ($w = 0; $w -lt 50 -and (& $get $a[$i]).State -eq 4; $w++) { Start-Sleep -Milliseconds 200 }; \
      if ((& $get $a[$i]).State -eq 4) { throw ($a[$i].n + ' is still running 10 s after it was stopped') }; \
      'done ' + $i } } } \
  catch { 'error: ' + $_.Exception.Message; exit 1 }";

/// Starts every task, going on past a failure: "done <index>" for each started, "error: <why>"
/// for each that wasn't, and exit 1 if any failed.
const START: &str = "$bad = 0; for ($i = 0; $i -lt $a.Count; $i++) { \
    try { $null = (& $get $a[$i]).Run($null); 'done ' + $i } \
    catch { 'error: ' + $a[$i].n + ': ' + $_.Exception.Message; $bad = 1 } }; exit $bad";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    Stop,
    Start,
}

/// What a script did: the indexes of the tasks it stopped or started, and its error.
type Done = (Vec<usize>, Option<String>);

/// Reads a script's output.
pub(crate) fn parse(code: i32, out: &[String]) -> Done {
    let done = out.iter().filter_map(|l| l.trim().strip_prefix("done ")?.parse().ok()).collect();
    let errors: Vec<&str> = out.iter().filter_map(|l| l.trim().strip_prefix("error: ")).collect();
    let error = match (code, errors.is_empty()) {
        (0, true) => None,
        (_, true) => Some(format!("PowerShell failed (exit code {code})")),
        _ => Some(errors.join("; ")),
    };
    (done, error)
}

/// The longest a script may run: PowerShell's start, then the 10 s a stop waits for each task.
fn limit(op: Op, count: usize) -> std::time::Duration {
    let each = if op == Op::Stop { 12 } else { 2 };
    std::time::Duration::from_secs(30 + each * count as u64)
}

/// Runs a script; an error when its output can't be read: PowerShell didn't start, or ran past
/// its limit.
fn powershell(op: Op, names: &[String]) -> Result<Done> {
    let tasks: Vec<serde_json::Value> = names
        .iter()
        .map(|n| {
            let (p, leaf) = split(n);
            serde_json::json!({ "p": p, "n": leaf })
        })
        .collect();
    let mut c = std::process::Command::new(sys::windows_powershell());
    c.args(["-NoProfile", "-NonInteractive", "-Command", &format!("{READ}{}", if op == Op::Stop { STOP } else { START })]);
    c.env(VAR, serde_json::Value::Array(tasks).to_string());
    let (code, out) = tool::with_limit(limit(op, names.len()), || tool::capture(c))?;
    Ok(parse(code, &out))
}

/// Stops the running tasks of `names`, runs `f`, and starts those tasks again, whether `f`
/// worked or not. A task that wasn't running stays stopped. When a task can't be stopped, `f`
/// doesn't run, and the tasks stopped before it start again. When the stop's output can't be
/// read, update can't tell which tasks it stopped, so every task starts again.
pub fn stopped_around(names: &[String], f: impl FnOnce() -> Result<()>) -> Result<()> {
    stopped_around_with(names, &powershell, f)
}

/// The stop step's note, for a stop of `count` tasks. After a failed stop, a task not in
/// `stopped` may still be running, so "not running" is said only of a stop that worked.
fn stop_note(stopped: &[String], count: usize, failed: bool) -> Option<String> {
    match (stopped.is_empty(), failed) {
        (false, _) => Some(format!("stopped {}", stopped.join(", "))),
        (true, false) => Some(if count == 1 { "was not running" } else { "none was running" }.into()),
        (true, true) => None,
    }
}

fn stopped_around_with(names: &[String], run: &dyn Fn(Op, &[String]) -> Result<Done>, f: impl FnOnce() -> Result<()>) -> Result<()> {
    if names.is_empty() {
        return f();
    }
    let mut stopped = Vec::new();
    let stop = step::step(&format!("stop the scheduled task{} {}", if names.len() == 1 { "" } else { "s" }, names.join(", ")), || {
        let (done, error) = match run(Op::Stop, names) {
            Ok(d) => d,
            Err(e) => {
                stopped = names.to_vec();
                bail!("{}; can't tell which tasks were running, so all of them start again", step::reason(&e));
            }
        };
        stopped = done.iter().filter_map(|&i| names.get(i).cloned()).collect();
        if let Some(n) = stop_note(&stopped, names.len(), error.is_some()) {
            step::note(n);
        }
        match error {
            Some(e) => bail!("{e}"),
            None => Ok(()),
        }
    });
    let done = stop.and_then(|()| f());
    let started = if stopped.is_empty() {
        Ok(())
    } else {
        step::step(&format!("start {} again", stopped.join(", ")), || match run(Op::Start, &stopped)?.1 {
            Some(e) => bail!("{e}"),
            None => Ok(()),
        })
    };
    // The install's own error says more; a start that failed is in the log either way.
    done?;
    started
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn a_name_is_a_folder_and_a_task() {
        assert_eq!(split(r"\My apps\SensorWatch Board"), (r"\My apps\".to_string(), "SensorWatch Board"));
        assert_eq!(split(r"My apps\Board"), (r"\My apps\".to_string(), "Board"));
        assert_eq!(split("Board"), (r"\".to_string(), "Board"));
        let names = |n: &[&str]| check_names(&n.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert!(names(&[r"\My apps\SensorWatch Board", "Board", "it's", "Tom’s", "Backup [daily]"]).is_ok());
        for bad in [r"\My apps\", "", "a\"b", r"a\\b", "a:b", "a\nb"] {
            assert!(names(&[bad]).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_scripts_hold_no_name_and_no_double_quote() {
        for s in [STOP, START, READ] {
            assert!(!s.contains('"'), "{s}");
        }
        assert!(READ.contains(VAR));
    }

    #[test]
    fn a_scripts_output_gives_what_it_did_and_why_it_stopped() {
        let lines = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(parse(0, &lines(&["done 0", "done 2"])), (vec![0, 2], None));
        assert_eq!(parse(1, &lines(&["done 0", "error: not found"])), (vec![0], Some("not found".into())));
        assert_eq!(parse(1, &lines(&["error: a: x", "done 1", "error: c: y"])), (vec![1], Some("a: x; c: y".into())));
        assert_eq!(parse(1, &[]), (vec![], Some("PowerShell failed (exit code 1)".into())));
    }

    /// A pretend Task Scheduler: what each call was given, and what it answers.
    struct Fake {
        calls: RefCell<Vec<(Op, Vec<String>)>>,
        stop: Option<Done>,
        start: Option<String>,
    }

    impl Fake {
        fn new(stop: Done, start: Option<&str>) -> Fake {
            Fake { calls: RefCell::new(Vec::new()), stop: Some(stop), start: start.map(String::from) }
        }
        /// A stop whose output can't be read, as one past its limit.
        fn unread() -> Fake {
            Fake { stop: None, ..Fake::new((vec![], None), None) }
        }
        fn run(&self, op: Op, names: &[String]) -> Result<Done> {
            self.calls.borrow_mut().push((op, names.to_vec()));
            match op {
                Op::Stop => self.stop.clone().ok_or_else(|| anyhow::anyhow!("powershell took longer than 54 s, so it was stopped")),
                Op::Start => Ok(((0..names.len()).collect(), self.start.clone())),
            }
        }
    }

    fn names() -> Vec<String> {
        vec![r"\a\one".into(), r"\a\two".into()]
    }

    #[test]
    fn a_stop_that_fails_skips_the_install_and_starts_what_it_stopped() {
        let _steps = step::test_lock();
        let fake = Fake::new((vec![0], Some("two: not found".into())), None);
        let mut ran = false;
        let e = stopped_around_with(&names(), &|op, n| fake.run(op, n), || {
            ran = true;
            Ok(())
        })
        .unwrap_err();
        assert!(!ran);
        assert!(e.to_string().contains("two: not found"), "{e}");
        assert_eq!(fake.calls.borrow().last().unwrap(), &(Op::Start, vec![r"\a\one".to_string()]));
    }

    #[test]
    fn the_installs_error_wins_over_a_start_that_failed() {
        let _steps = step::test_lock();
        let fake = Fake::new((vec![0, 1], None), Some("one: denied"));
        let e = stopped_around_with(&names(), &|op, n| fake.run(op, n), || bail!("installer failed")).unwrap_err();
        assert_eq!(e.to_string(), "installer failed");
        assert_eq!(fake.calls.borrow().len(), 2, "started again after the failed install");
        // An install that worked reports the start that didn't.
        let fake = Fake::new((vec![1], None), Some("two: denied"));
        let e = stopped_around_with(&names(), &|op, n| fake.run(op, n), || Ok(())).unwrap_err();
        assert!(e.to_string().contains("two: denied"), "{e}");
    }

    #[test]
    fn a_stop_that_cant_be_read_skips_the_install_and_starts_every_task() {
        let _steps = step::test_lock();
        let fake = Fake::unread();
        let mut ran = false;
        let e = stopped_around_with(&names(), &|op, n| fake.run(op, n), || {
            ran = true;
            Ok(())
        })
        .unwrap_err();
        assert!(!ran);
        assert!(e.to_string().contains("took longer"), "{e}");
        assert!(e.to_string().contains("all of them start again"), "{e}");
        assert_eq!(fake.calls.borrow().last().unwrap(), &(Op::Start, names()));
    }

    #[test]
    fn a_failed_stop_never_says_a_task_was_not_running() {
        let a = vec![r"\a\one".to_string()];
        assert_eq!(stop_note(&[], 1, false).as_deref(), Some("was not running"));
        assert_eq!(stop_note(&[], 2, false).as_deref(), Some("none was running"));
        assert_eq!(stop_note(&[], 2, true), None);
        assert_eq!(stop_note(&a, 2, true).as_deref(), Some(r"stopped \a\one"));
        assert_eq!(stop_note(&a, 2, false).as_deref(), Some(r"stopped \a\one"));
    }

    #[test]
    fn the_limit_covers_the_wait_for_every_task() {
        // The stop script waits up to 10 s for each task to end.
        for n in [1, 5, 40] {
            assert!(limit(Op::Stop, n) > std::time::Duration::from_secs(10 * n as u64 + 20), "{n}");
        }
        assert!(limit(Op::Start, 1) >= std::time::Duration::from_secs(30));
    }

    #[test]
    fn a_task_that_was_not_running_is_not_started() {
        let _steps = step::test_lock();
        let fake = Fake::new((vec![], None), None);
        stopped_around_with(&names(), &|op, n| fake.run(op, n), || Ok(())).unwrap();
        assert_eq!(fake.calls.borrow().iter().map(|c| c.0).collect::<Vec<_>>(), [Op::Stop]);
    }

    /// Makes three tasks of its own, starts them, and checks that the first two are stopped around
    /// the install and started again, that the third (a name a pattern would match) keeps running,
    /// and that a missing task leaves them running. Ignored: it changes Task Scheduler.
    /// `cargo test -- --ignored a_real_task`.
    #[test]
    #[ignore]
    fn a_real_task_stops_and_starts_again() {
        let _steps = step::test_lock();
        let ps = |s: &str| {
            let mut c = std::process::Command::new(sys::windows_powershell());
            c.args(["-NoProfile", "-NonInteractive", "-Command", s]);
            tool::capture(c).unwrap().1.join(" ")
        };
        // Through COM, as the scripts do: the cmdlets read [1] in a name as a pattern.
        let com = |t: &str, then: &str| {
            ps(&format!("$s = New-Object -ComObject Schedule.Service; $s.Connect(); $t = $s.GetFolder('\\update-test').GetTask('{t}'); {then}"))
        };
        let tasks = ["sleeper", "sleep[1]", "sleep1"];
        for t in tasks {
            ps(&format!(
                "Register-ScheduledTask -TaskPath '\\update-test\\' -TaskName '{t}' -Force -Action (New-ScheduledTaskAction -Execute ping.exe -Argument '-n 60 127.0.0.1') | Out-Null"
            ));
            com(t, "$null = $t.Run($null)");
        }
        // 3 is ready, 4 running.
        let state = |t: &str| com(t, "$t.State");
        let names = vec![r"\update-test\sleeper".to_string(), r"\update-test\sleep[1]".to_string()];
        let mut seen = Vec::new();
        let ok = stopped_around(&names, || {
            seen = tasks.iter().map(|t| state(t)).collect();
            Ok(())
        });
        let after: Vec<String> = tasks.iter().map(|t| state(t)).collect();
        let mut missing = names.clone();
        missing.push(r"\update-test\missing".into());
        let refused = stopped_around(&missing, || Ok(()));
        let after_refused: Vec<String> = tasks.iter().map(|t| state(t)).collect();
        for t in tasks {
            com(t, "$t.Stop(0); $s.GetFolder('\\update-test').DeleteTask('{t}', 0)".replace("{t}", t).as_str());
        }
        ok.unwrap();
        // sleep1 would match sleep[1] as a pattern; it must keep running.
        assert_eq!(seen, ["3", "3", "4"]);
        assert_eq!(after, ["4", "4", "4"]);
        assert!(refused.is_err());
        assert_eq!(after_refused, ["4", "4", "4"]);
    }
}
