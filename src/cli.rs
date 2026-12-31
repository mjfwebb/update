//! The command line. A bare word is always a program (`name` or `name@version` from the list, or
//! with `--install` one the list lacks), and everything else this program does is a flag, so no
//! name in a list can clash with a command.

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Cmd {
    Menu {
        force: bool,
    },
    /// `name` or `name@version` words.
    Install {
        words: Vec<String>,
        force: bool,
    },
    All,
    List,
    Versions(String),
    /// Leaves one copy of a program installed more than once.
    CleanUp(String),
    /// Adds a command that winget left under another name.
    AddCommand(String),
    /// Programs the list lacks, each by a word to search for, a winget id, `npm:<package>` or
    /// `<tool>:<package>`.
    /// At least one word, and none twice.
    InstallNew(Vec<String>),
    Discover {
        print: bool,
    },
    Completions(String),
    Version,
    Help,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flag {
    All,
    List,
    Versions,
    Install,
    CleanUp,
    AddCommand,
    Discover,
    Print,
    Completions,
    Force,
    Version,
    Help,
}

/// Every flag with its spellings, the long one first. Completion offers the long ones.
pub const FLAGS: &[(Flag, &[&str])] = &[
    (Flag::All, &["--all", "-a"]),
    (Flag::List, &["--list", "-l"]),
    (Flag::Versions, &["--versions"]),
    (Flag::Install, &["--install", "-i"]),
    (Flag::CleanUp, &["--clean-up"]),
    (Flag::AddCommand, &["--add-command"]),
    (Flag::Discover, &["--discover"]),
    (Flag::Print, &["--print"]),
    (Flag::Completions, &["--completions"]),
    (Flag::Force, &["--force", "-f", "-Force"]),
    (Flag::Version, &["--version"]),
    (Flag::Help, &["--help", "-h", "/?"]),
];

/// The flag `word` spells, if any.
pub fn flag(word: &str) -> Option<Flag> {
    FLAGS.iter().find(|(_, names)| names.contains(&word)).map(|(f, _)| *f)
}

pub fn long(f: Flag) -> &'static str {
    FLAGS.iter().find(|(x, _)| *x == f).map(|(_, names)| names[0]).unwrap_or_default()
}

/// Whether `f` picks what the run does, rather than changing how (`--force`, `--print`).
pub fn is_command(f: Flag) -> bool {
    !matches!(f, Flag::Force | Flag::Print)
}

/// The command `args` asks for, or the reason it can't be read.
pub fn parse(args: &[String]) -> Result<Cmd, String> {
    let (mut names, mut flags, mut shell, mut unknown) = (Vec::new(), Vec::new(), None, None);
    let mut it = args.iter().peekable();
    while let Some(a) = it.next() {
        if !a.starts_with('-') && a != "/?" {
            names.push(a.clone());
            continue;
        }
        let Some(f) = flag(a) else {
            unknown.get_or_insert_with(|| a.clone());
            continue;
        };
        if f == Flag::Completions {
            // A flag in the shell's place is that flag, so `--completions --help` still helps.
            if it.peek().is_some_and(|w| !w.starts_with('-')) {
                shell = it.next().cloned();
            }
        }
        if !flags.contains(&f) {
            flags.push(f);
        }
    }
    if flags.contains(&Flag::Help) {
        return Ok(Cmd::Help);
    }
    if let Some(a) = unknown {
        return Err(format!("unknown option {a}"));
    }
    let force = flags.contains(&Flag::Force);
    let cmds: Vec<Flag> = flags.iter().copied().filter(|&f| is_command(f)).collect();
    if let [a, b, ..] = cmds[..] {
        return Err(format!("{} and {} don't go together", long(a), long(b)));
    }
    if flags.contains(&Flag::Print) && cmds.first() != Some(&Flag::Discover) {
        return Err("--print goes with --discover".into());
    }
    let alone = |f: Flag| match (names.first(), force) {
        (Some(_), _) if f == Flag::Version => Err("--version prints this program's version; --versions <name> lists a program's".to_string()),
        (Some(n), _) => Err(format!("{} takes no program name, but {n} was given", long(f))),
        (None, true) => Err(format!("--force doesn't go with {}", long(f))),
        (None, false) => Ok(()),
    };
    let Some(&cmd) = cmds.first() else {
        return Ok(if names.is_empty() { Cmd::Menu { force } } else { Cmd::Install { words: names, force } });
    };
    if cmd == Flag::Versions {
        return match (&names[..], force) {
            ([n], false) => Ok(Cmd::Versions(n.clone())),
            _ => Err("usage: update --versions <name>".into()),
        };
    }
    if cmd == Flag::CleanUp {
        return match (&names[..], force) {
            ([n], false) => Ok(Cmd::CleanUp(n.clone())),
            _ => Err("usage: update --clean-up <name>".into()),
        };
    }
    if cmd == Flag::AddCommand {
        return match (&names[..], force) {
            ([n], false) if !n.is_empty() => Ok(Cmd::AddCommand(n.clone())),
            _ => Err("usage: update --add-command <name>".into()),
        };
    }
    if cmd == Flag::Install {
        if names.is_empty() || force || names.iter().any(|n| n.is_empty()) {
            return Err("usage: update --install <word>...".into());
        }
        // A word given twice is looked for once. Only the same letters are the same word: an
        // npm package name is exact, and every word is also looked up as one.
        let mut words: Vec<String> = Vec::new();
        for n in names {
            if !words.contains(&n) {
                words.push(n);
            }
        }
        return Ok(Cmd::InstallNew(words));
    }
    alone(cmd)?;
    if cmd == Flag::Completions && shell.is_none() {
        return Err("--completions needs a shell: powershell or bash".into());
    }
    Ok(match cmd {
        Flag::All => Cmd::All,
        Flag::List => Cmd::List,
        Flag::Discover => Cmd::Discover { print: flags.contains(&Flag::Print) },
        Flag::Completions => Cmd::Completions(shell.unwrap_or_default()),
        Flag::Version => Cmd::Version,
        Flag::Versions | Flag::Install | Flag::CleanUp | Flag::AddCommand | Flag::Force | Flag::Print | Flag::Help => {
            unreachable!("not a command, or handled above")
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(line: &str) -> Result<Cmd, String> {
        parse(&line.split_whitespace().map(String::from).collect::<Vec<_>>())
    }

    #[test]
    fn bare_words_are_programs_and_commands_are_flags() {
        assert_eq!(p(""), Ok(Cmd::Menu { force: false }));
        assert_eq!(p("-f"), Ok(Cmd::Menu { force: true }));
        let words = vec!["node".to_string(), "jq@1.7".to_string()];
        assert_eq!(p("node jq@1.7 --force"), Ok(Cmd::Install { words, force: true }));
        // A program may be called list: it is a name, never the command.
        assert_eq!(p("list"), Ok(Cmd::Install { words: vec!["list".into()], force: false }));
        assert_eq!(p("-l"), Ok(Cmd::List));
        assert_eq!(p("--list"), Ok(Cmd::List));
        assert_eq!(p("-a"), Ok(Cmd::All));
        assert_eq!(p("--versions node"), Ok(Cmd::Versions("node".into())));
        assert_eq!(p("node --versions"), Ok(Cmd::Versions("node".into())));
        assert_eq!(p("--clean-up 7zip"), Ok(Cmd::CleanUp("7zip".into())));
        assert_eq!(p("--add-command codex"), Ok(Cmd::AddCommand("codex".into())));
        assert_eq!(p("--install bitwarden"), Ok(Cmd::InstallNew(vec!["bitwarden".into()])));
        assert_eq!(p("npm:@acme/tool -i"), Ok(Cmd::InstallNew(vec!["npm:@acme/tool".into()])));
        // Several words, in the order given, and one given twice only once. A word in other
        // letters is another word, whatever the two are.
        assert_eq!(p("--install jq Git.Git jq npm:tool Git.Git"), Ok(Cmd::InstallNew(vec!["jq".into(), "Git.Git".into(), "npm:tool".into()])));
        let kept = |line: &str| match p(line) {
            Ok(Cmd::InstallNew(words)) => words.join(" "),
            other => panic!("{other:?}"),
        };
        for line in
            ["-i jq JQ", "-i JSONStream jsonstream", "-i npm:JSONStream npm:jsonstream", "-i npm:tool NPM:tool", "-i NPM:tool npm:tool", "-i npm:tool tool"]
        {
            assert_eq!(kept(line), line[3..], "{line}");
        }
        assert_eq!(p("--discover --print"), Ok(Cmd::Discover { print: true }));
        assert_eq!(p("--completions bash"), Ok(Cmd::Completions("bash".into())));
        assert_eq!(p("--version"), Ok(Cmd::Version));
        assert_eq!(p("node --bogus --help"), Ok(Cmd::Help), "help wins over anything");
        assert_eq!(p("/?"), Ok(Cmd::Help));
    }

    #[test]
    fn a_line_that_means_two_things_or_nothing_is_refused() {
        let err = |line: &str| p(line).unwrap_err();
        assert_eq!(err("node --forse"), "unknown option --forse");
        assert_eq!(err("--list --all"), "--list and --all don't go together");
        assert!(err("node --version").contains("--versions <name>"));
        assert_eq!(err("-a node"), "--all takes no program name, but node was given");
        assert_eq!(err("-a -f"), "--force doesn't go with --all");
        assert_eq!(err("--versions"), "usage: update --versions <name>");
        assert_eq!(err("--versions a b"), "usage: update --versions <name>");
        for line in ["--clean-up", "--clean-up a b", "--clean-up a -f"] {
            assert_eq!(err(line), "usage: update --clean-up <name>");
        }
        for line in ["--add-command", "--add-command a b", "--add-command a -f"] {
            assert_eq!(err(line), "usage: update --add-command <name>");
        }
        assert!(parse(&["--add-command".to_string(), String::new()]).is_err());
        assert_eq!(err("--install"), "usage: update --install <word>...");
        assert_eq!(parse(&["--install".to_string(), String::new()]), Err("usage: update --install <word>...".into()));
        assert_eq!(err("--install a -f"), "usage: update --install <word>...");
        assert_eq!(err("--install a --list"), "--install and --list don't go together");
        assert_eq!(err("--print"), "--print goes with --discover");
        assert!(err("--completions").contains("needs a shell"));
        assert_eq!(err("--completions -l"), "--completions and --list don't go together");
        assert_eq!(p("--completions --help"), Ok(Cmd::Help));
    }

    #[test]
    fn every_flag_has_a_long_spelling_first() {
        for (f, names) in FLAGS {
            assert!(names[0].starts_with("--"), "{f:?}");
            assert_eq!(flag(names[0]), Some(*f));
        }
    }

    #[test]
    fn the_usage_doc_shows_the_help_as_the_program_prints_it() {
        let doc = include_str!("../docs/usage.md").replace("\r\n", "\n");
        assert!(doc.contains(&format!("```\n{}\n```", crate::HELP)), "docs/usage.md's Commands block differs from HELP");
        // Every long flag is in the help, so the doc names them all too.
        for (_, names) in FLAGS {
            assert!(crate::HELP.contains(names[0]), "{} is missing from HELP", names[0]);
        }
    }
}
