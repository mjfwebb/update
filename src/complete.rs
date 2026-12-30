//! Tab completion. What to offer is worked out here, in `candidates`, so each shell needs only a
//! few lines of glue that pass the words typed to `update __complete` and show what it prints.
//! `update --completions <shell>` prints that glue, for a profile to load.

use crate::cli::{self, Flag};
use anyhow::{Result, bail};

const SHELLS: &[&str] = &["powershell", "bash"];

/// The words to offer for `current`, after the words already typed before it.
pub fn candidates(names: &[String], typed: &[String], current: &str) -> Vec<String> {
    if typed.last().is_some_and(|w| cli::flag(w) == Some(Flag::Completions)) {
        return SHELLS.iter().map(|s| s.to_string()).filter(|s| s.starts_with(&current.to_lowercase())).collect();
    }
    let flags: Vec<Flag> = typed.iter().filter_map(|w| cli::flag(w)).collect();
    let cmd = flags.iter().copied().find(|&f| cli::is_command(f));
    let named = typed.iter().filter(|w| !w.starts_with('-')).count();
    let force = flags.contains(&Flag::Force);
    let mut out: Vec<&str> = Vec::new();
    if current.starts_with('-') {
        match cmd {
            Some(Flag::Discover) => out.push("--print"),
            Some(_) => {}
            // Names or --force: a run of those names, or of the menu.
            None if named > 0 || force => {
                out.push("--force");
                if named == 1 && !force {
                    out.push("--versions");
                }
            }
            None => out.extend(cli::FLAGS.iter().map(|(f, n)| (*f, n[0])).filter(|(f, _)| *f != Flag::Print).map(|(_, n)| n)),
        }
    } else if cmd.is_none() || (matches!(cmd, Some(Flag::Versions | Flag::CleanUp)) && named == 0) {
        out.extend(names.iter().map(String::as_str));
    }
    let lower = current.to_lowercase();
    // A flag typed in any spelling (-f for --force) isn't offered again.
    let given = |w: &str| typed.iter().any(|t| t == w) || cli::flag(w).is_some_and(|f| flags.contains(&f));
    out.into_iter().filter(|w| w.to_lowercase().starts_with(&lower) && !given(w)).map(String::from).collect()
}

const POWERSHELL: &str = r#"Register-ArgumentCompleter -Native -CommandName update, update.exe -ScriptBlock {
    param($word, $ast, $cursor)
    $typed = @($ast.CommandElements | Select-Object -Skip 1 | Where-Object { $_.Extent.EndOffset -lt $cursor } | ForEach-Object { "$_" })
    update.exe __complete "=$word" @typed | ForEach-Object {
        [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_)
    }
}
"#;

const BASH: &str = r#"_update_complete() {
    local IFS=$'\n'
    COMPREPLY=($(update.exe __complete "=${COMP_WORDS[COMP_CWORD]}" "${COMP_WORDS[@]:1:COMP_CWORD-1}"))
}
complete -F _update_complete update update.exe
"#;

/// The glue for one shell.
pub fn script(shell: &str) -> Result<&'static str> {
    match shell {
        "powershell" | "pwsh" => Ok(POWERSHELL),
        "bash" => Ok(BASH),
        _ => bail!("no completion for {shell:?}: use powershell or bash"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn names_complete_by_prefix_and_each_is_offered_once() {
        let names = v(&["acme", "acorn", "zed-x"]);
        assert_eq!(candidates(&names, &[], ""), names);
        assert_eq!(candidates(&names, &[], "AC"), v(&["acme", "acorn"]));
        assert_eq!(candidates(&names, &v(&["acme"]), "ac"), v(&["acorn"]));
        assert_eq!(candidates(&names, &v(&["acme"]), ""), v(&["acorn", "zed-x"]));
    }

    #[test]
    fn flags_are_offered_where_they_can_go() {
        let names = v(&["acme", "acorn"]);
        let all = candidates(&names, &[], "--");
        assert_eq!(
            all,
            v(&["--all", "--list", "--versions", "--install", "--clean-up", "--add-command", "--discover", "--completions", "--force", "--version", "--help"])
        );
        assert_eq!(candidates(&names, &v(&["acme"]), "-"), v(&["--force", "--versions"]));
        assert_eq!(candidates(&names, &v(&["acme", "acorn"]), "-"), v(&["--force"]));
        assert_eq!(candidates(&names, &v(&["--force"]), "-"), Vec::<String>::new());
        assert_eq!(candidates(&names, &v(&["acme", "-f"]), "-"), Vec::<String>::new(), "-f is --force");
        assert_eq!(candidates(&names, &v(&["-l"]), ""), Vec::<String>::new(), "--list takes no names");
        assert_eq!(candidates(&names, &v(&["--all"]), "-"), Vec::<String>::new());
        assert_eq!(candidates(&names, &v(&["--discover"]), "-"), v(&["--print"]));
        assert_eq!(candidates(&names, &v(&["--versions"]), "a"), names);
        assert_eq!(candidates(&names, &v(&["--versions", "acme"]), ""), Vec::<String>::new());
        assert_eq!(candidates(&names, &v(&["--clean-up"]), "a"), names);
        assert_eq!(candidates(&names, &v(&["--clean-up", "acme"]), ""), Vec::<String>::new());
        assert_eq!(candidates(&names, &v(&["--add-command"]), "a"), Vec::<String>::new(), "a command isn't a program's name");
        assert_eq!(candidates(&names, &v(&["--install"]), "a"), Vec::<String>::new(), "--install takes a program the list lacks");
        assert_eq!(candidates(&names, &v(&["--completions"]), "p"), v(&["powershell"]));
    }

    #[test]
    fn each_shell_has_glue_that_calls_back() {
        for shell in SHELLS {
            // "=": Windows PowerShell 5.1 drops an empty argument; cli_complete takes it off.
            assert!(script(shell).unwrap().contains("update.exe __complete \"="));
        }
        assert!(script("fish").is_err());
    }
}
