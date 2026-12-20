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

/// A PowerShell string that holds `s` as it is.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Each task's folder and name in turn, as one flat PowerShell list that the scripts read two at
/// a time: a list of pairs with only one pair would flatten into that pair.
fn flat(names: &[String]) -> String {
    let items: Vec<String> = names
        .iter()
        .flat_map(|n| {
            let (dir, leaf) = split(n);
            [quote(&dir), quote(leaf)]
        })
        .collect();
    format!("$a = @({}); for ($k = 0; $k -lt $a.Count; $k += 2) {{ $p = $a[$k]; $n = $a[$k + 1]; ", items.join(", "))
}

/// Stops each running task and waits up to 10 s for it to end. Prints "stopped <task>" for each,
/// or "error: <why>" and exits 1. The script holds no double quote, so it passes as one argument.
fn stop_script(names: &[String]) -> String {
    format!(
        "try {{ {}\
           $t = Get-ScheduledTask -TaskPath $p -TaskName $n -ErrorAction Stop; \
           if ($t.State -eq 'Running') {{ \
             Stop-ScheduledTask -InputObject $t -ErrorAction Stop; \
             for ($i = 0; $i -lt 50 -and (Get-ScheduledTask -TaskPath $p -TaskName $n).State -eq 'Running'; $i++) {{ Start-Sleep -Milliseconds 200 }}; \
             'stopped ' + $p + $n }} }} }} \
         catch {{ 'error: ' + $_.Exception.Message; exit 1 }}",
        flat(names)
    )
}

fn start_script(names: &[String]) -> String {
    format!(
        "try {{ {}Start-ScheduledTask -TaskPath $p -TaskName $n -ErrorAction Stop }} }} \
         catch {{ 'error: ' + $_.Exception.Message; exit 1 }}",
        flat(names)
    )
}

/// Runs `script`; its "stopped" lines, or its error.
fn powershell(script: &str) -> Result<Vec<String>> {
    let mut c = std::process::Command::new(sys::windows_powershell());
    c.args(["-NoProfile", "-NonInteractive", "-Command", script]);
    let (code, out) = tool::capture(c)?;
    if code != 0 {
        let why = out.iter().find_map(|l| l.strip_prefix("error: ")).unwrap_or("PowerShell failed");
        bail!("{}", why.trim());
    }
    Ok(out.iter().filter_map(|l| l.strip_prefix("stopped ").map(str::to_string)).collect())
}

/// Stops the running tasks of `names`, runs `f`, and starts those tasks again, whether `f`
/// worked or not. A task that wasn't running stays stopped. A task that can't be stopped keeps
/// `f` from running.
pub fn stopped_around(names: &[String], f: impl FnOnce() -> Result<()>) -> Result<()> {
    if names.is_empty() {
        return f();
    }
    let stopped = step::step(&format!("stop the scheduled task{} {}", if names.len() == 1 { "" } else { "s" }, names.join(", ")), || {
        let s = powershell(&stop_script(names))?;
        step::note(if s.is_empty() { "was not running".to_string() } else { format!("stopped {}", s.join(", ")) });
        Ok(s)
    })?;
    let done = f();
    if !stopped.is_empty() {
        let started = step::step(&format!("start {} again", stopped.join(", ")), || powershell(&start_script(&stopped)).map(|_| ()));
        // The install's own error says more; a start that failed is in the log either way.
        done?;
        return started;
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_a_folder_and_a_task() {
        assert_eq!(split(r"\My apps\SensorWatch Board"), (r"\My apps\".to_string(), "SensorWatch Board"));
        assert_eq!(split(r"My apps\Board"), (r"\My apps\".to_string(), "Board"));
        assert_eq!(split("Board"), (r"\".to_string(), "Board"));
        let names = |n: &[&str]| check_names(&n.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert!(names(&[r"\My apps\SensorWatch Board", "Board", "it's"]).is_ok());
        for bad in [r"\My apps\", "", "a\"b", r"a\\b", "a:b", "a\nb"] {
            assert!(names(&[bad]).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_scripts_quote_every_name_and_hold_no_double_quote() {
        let n = vec![r"\My apps\Tom's helper".to_string()];
        let s = stop_script(&n);
        assert!(s.contains(r"$a = @('\My apps\', 'Tom''s helper');"), "{s}");
        assert!(!s.contains('"') && !start_script(&n).contains('"'));
    }

    /// Makes a task of its own, starts it, and checks that it is stopped and started again.
    /// Ignored: it changes Task Scheduler. `cargo test -- --ignored a_real_task`.
    #[test]
    #[ignore]
    fn a_real_task_stops_and_starts_again() {
        let name = r"\update-test\sleeper".to_string();
        let ps = |s: &str| {
            let mut c = std::process::Command::new(sys::windows_powershell());
            c.args(["-NoProfile", "-NonInteractive", "-Command", s]);
            tool::capture(c).unwrap().1.join(" ")
        };
        let state = || ps(r"(Get-ScheduledTask -TaskPath '\update-test\' -TaskName sleeper).State");
        ps(
            r"Register-ScheduledTask -TaskPath '\update-test\' -TaskName sleeper -Force -Action (New-ScheduledTaskAction -Execute ping.exe -Argument '-n 60 127.0.0.1') | Out-Null; Start-ScheduledTask -TaskPath '\update-test\' -TaskName sleeper",
        );
        assert_eq!(state(), "Running");
        let mut seen = String::new();
        stopped_around(std::slice::from_ref(&name), || {
            seen = state();
            Ok(())
        })
        .unwrap();
        let after = state();
        ps(
            r"Stop-ScheduledTask -TaskPath '\update-test\' -TaskName sleeper; Unregister-ScheduledTask -TaskPath '\update-test\' -TaskName sleeper -Confirm:$false",
        );
        assert_eq!((seen.as_str(), after.as_str()), ("Ready", "Running"));
    }
}
