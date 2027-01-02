# Usage

## Install

Download `update.exe` from the [latest release](https://github.com/mjfwebb/update/releases/latest) into a folder on your PATH. Needs Windows 10 or 11. Rows of the `winget` kinds need winget, which comes with Windows 11 and current Windows 10; the other kinds work without it.

To check the download first, get `update.exe.minisig` too, and run this with the repo's `release.pub` (minisign 2 or later):

```
minisign -Vm update.exe -x update.exe.minisig -p release.pub
```

`gh attestation verify update.exe -R mjfwebb/update` checks that GitHub Actions built it from this repo. Releases after 0.1.0 also have that attestation as a file, `update.exe.intoto.jsonl` (add `--bundle update.exe.intoto.jsonl` to check against it instead of GitHub's copy), and carry their list of crates, so `cargo audit bin update.exe` checks them for known holes.

To build it instead, with PowerShell 7 and a Rust toolchain:

```
pwsh -File install.ps1 [-Bin <folder>] [-Completion]
```

This puts `update.exe` in `~\bin` (or `-Bin`) and adds that folder to your PATH. `-Completion` adds Tab completion of program names to your PowerShell profile and `~/.bashrc`.

Other package managers are used when they are installed: scoop (with git), npm, cargo, go, Chocolatey, pipx, uv, rustup, pnpm and gh.

## Commands

```
update                        menu: pick what to update
update <name>... [-f]         check and install those (-f, --force: even when current)
update <name>@<version>       install that version (also with other names)
update -a, --all              install every update the menu's a key would pick
update -l, --list             check every provider and print a table
update --versions <name>      list the versions <name>@<version> can pick
update -i, --install <word>...  install new programs and add them: a name, a winget id, npm:<package> or <tool>:<package>, each with @<version> if wanted
update --clean-up <name>      leave one copy of a program that is installed twice
update --add-command <name>   make <name> run a program that winget left under another name
update --discover [--print]   find installed programs your list lacks, and add the ones you pick
update --completions <shell>  print Tab completion for powershell or bash, for a profile to load
update --version              print this program's version
update -h, --help             print this
```

A bare word is always a program: its name from your list, or with `--install` one your list lacks. Everything else is a flag.

`-f` alone opens the menu, and the rows you select there install even when current. With no console, `--discover` prints the rows it would add, as `--print` does. When winget gives no list (it isn't installed, or it failed) or can't reach its own source, `--discover` and `+` say so and offer what was found.

`--install` takes one word for each program, and works through them in the order given: one that fails, or finds nothing, doesn't stop the next, and Esc twice during an install stops them all. A word given twice is looked for once. A word may end in `@<version>` (`Git.Git@2.47.0`, `npm:typescript@5.4.5`, `git@2.47.0`): the program it finds is then installed at that version. For a winget or npm program, a version it never had, or one that can't be checked against its versions, installs nothing and adds no row; one that is already installed keeps the version it has; and the row that is added names no version, so later runs update the program as they do any other row. A winget id (`Bitwarden.Bitwarden`, in any case) or `npm:<package>` installs that program and adds its row to the end of your list. Any other word is searched for in winget's own source, and in the npm registry for a package of exactly that name, and you pick one of what was found. With no console, or when the npm package is all that was found, the matches are printed with the word that installs each. Your list changes only after the install worked, so one that fails or is cancelled leaves it as it was. A program already installed only gets its row. One your list already has is installed when it isn't, and gets no second row; that holds for a package a `winget-group` row covers too.

A word with the prefix, in small letters, of a tool whose packages are all one row of your list installs one package with that tool's own command: `scoop:ripgrep` (`scoop install`), `cargo:bat` (`cargo install --locked`), `pipx:ruff`, `uv:ruff` (`uv tool install`), `pnpm:typescript` (`pnpm add -g`), `choco:git` (`choco install -y`), `go:golang.org/x/tools/cmd/stringer` (`go install`, at `@latest`) and `gh:owner/gh-name` (`gh extension install`). The tool's row (`kind = "scoop"` and so on) is added to the end of your list when no row there has that kind. The word must be a plain package name of the tool (for `pipx:` and `uv:` with `-` in place of a dot). It may end in `@<version>` too (`cargo:bat@0.24.0`, `go:golang.org/x/tools/cmd/stringer@v0.24.0`, `gh:owner/gh-name@v1.0.0` for a tag): the version goes to the tool as it is written, in the tool's own way of asking for one, and the tool says when it has none such. A package the tool already has is replaced or kept by the tool's own rule (cargo, uv, pnpm and go replace it; pipx, gh and scoop keep it). Later, the row of cargo, pipx, pnpm and go moves the package to the newest version all the same, uv and gh keep it at the version asked for, and scoop and Chocolatey decide by their own rules. The tool's output shows only when it fails, and Esc doesn't stop it (Ctrl+C does).

`--clean-up` is for a winget program whose row says it is installed more than once. It says what it will do and waits for a `y`; [Installed twice](#installed-twice) says what that is.

Exit codes: 1 when an install failed, a check failed under `--all`, a name is not in your list, `--install` found no program, couldn't use the version a word asked for, was given a word its tool can't take, or couldn't add the row of one it installed, `--clean-up` knows no safe fix, `--add-command` added nothing and the command isn't there already, or your list doesn't load; 2 for a mistake in the command line, when `--install` needs you to pick a program and printed the choices instead, when `--clean-up` has no console to ask on, or when the menu has no console and no Windows Terminal to open in.

## Keys

| Key | Does |
| --- | --- |
| ↑↓ or j/k | move; PgUp, PgDn, Home and End jump |
| `/` | filter by name or title |
| space | select a row |
| `a` / `n` | select every update except new major versions / none; with a filter, `a` picks from the rows shown, and `n` clears every row |
| Enter | install the selected rows, or the row under the cursor |
| `v` | pick a version, older ones too (winget and npm rows) |
| `o` | open the release notes |
| `u` | uninstall, after `y` (winget and npm rows); for a program installed more than once, pick what to remove |
| `d` / `e` | disable a row / enable one again |
| `r` | check again, with a fresh list from winget |
| `l` | show the last run's log |
| `+` | find installed programs your list lacks, and add them |
| `q` or Esc | quit; Ctrl+C also quits the menu |

During a run, Esc twice cancels it. Keys typed while `--discover`, `+` or `--install` looks for programs are dropped before the picker opens. Keys typed during a run are not kept for the menu, and for 5 s after an Esc there the menu ignores Esc, so one meant for the run doesn't quit.

The colours follow the console's background: a dark set, or a light set on a light background. Where the program can't find out the background, as in a Git Bash window of its own, a run from the command line uses the terminal's own colours, and the menu is dark. `UPDATE_THEME=light` or `UPDATE_THEME=dark` picks a set by hand.

A row with an update or a failed check has its name in bold. An amber `major update` is a new major version, which `a` leaves out. An amber `!` on a row is a warning. The details panel says what it is.

## Installed twice

A winget program can be listed twice by Windows, and its row then has an amber `!`. `u` opens what can be done, with the safe fix first when there is one. Enter runs a fix that leaves nothing broken at once; the other choices ask for a `y`.

- **In the same folder**, such as 7-Zip from its `.exe` setup and then from winget's MSI: the copies share their files, so removing one would break the other. Clean up uninstalls every copy and installs the program once, for the same user or the whole PC as before, at the version the menu names. It first checks that winget has that version for this PC, and removes nothing when it hasn't, or when winget's version changed since you picked it. If the program comes back in another folder than it was in, the run says so. A row with `extra`, `verb` or `keep_line_in` has no clean-up, as its install needs more than winget's own. The program is gone in between, so let the run finish: after a cancel, install it again from its row (Enter, or `v` when the row still shows a version). Settings the uninstaller removes, such as file associations, may need setting again.
- **In folders of their own**, such as an old 32-bit Audacity beside the 64-bit one: the older copy is uninstalled, and the newer one is then installed over itself at its own version. The two can share a Start menu shortcut and file types, which the old uninstaller takes from both. That repair needs the very setup the newer copy came from: when that was an MSI, when winget no longer has that version as the same kind of setup for the same architecture, when the .exe files in its folder don't tell the architecture, or when the row has `extra`, `verb` or `keep_line_in`, the older copy goes without it, after a `y`. A Start menu shortcut that is lost all the same is named in the run; lost file types are not checked. With three copies or more there is no fix to run at once: you pick each one to remove.
- **When update can't tell** where a copy is, when only some of the copies share a folder, when one copy's folder is inside another's, or when winget can't tell the versions apart, only uninstalling every copy is offered.

`a` and `--all` never remove a copy. `copies = "keep"` on the row turns the warning off, for copies you want.

## A command that isn't found

winget can leave a program under another name than its command: Codex then runs as `codex-x86_64-pc-windows-msvc`, and `codex` isn't found. The install warns about it, and `update --add-command codex` adds the command, for a program that winget installed for your user only. The command follows the program through later updates and goes with its uninstall. After an upgrade by winget itself it still runs the old version, until the next `update` that opens the menu or installs something.

## Your list

Your list is `%APPDATA%\update\providers.toml`. The first run makes it from [`providers.example.toml`](../providers.example.toml). Edits are live at the next start. `UPDATE_CONFIG` names another file.

A program winget knows needs only:

```toml
[[provider]]
name = "jq"
title = "jq"
kind = "winget"
id = "jqlang.jq"
```

| Kind | For |
| --- | --- |
| `winget` | one winget package |
| `winget-group` | several winget packages as one row, such as runtimes |
| `scoop` | every scoop app |
| `npm` | one global npm package |
| `cargo-tools` | every `cargo install` tool |
| `go-tools` | every `go install` tool |
| `choco` | every Chocolatey package |
| `pipx` | every pipx tool |
| `uv-tools` | every `uv tool install` tool |
| `rustup` | every Rust toolchain, and rustup |
| `pnpm` | every global pnpm package |
| `gh-extensions` | every GitHub CLI extension |
| `installer` | a program from a GitHub release or a download page |
| `zip` | a program shipped as a zip |

The header of [`providers.example.toml`](../providers.example.toml) lists every setting, and [`examples.toml`](examples.toml) has rows to copy for programs that need some of them. Some useful ones:

- `any_major = true`: the program numbers by year, so a new major version is an ordinary update.
- `close_processes`: programs that must be closed before a winget install.
- `copies = "keep"`: no warning when a winget program is installed more than once.
- `stop_tasks`: scheduled tasks stopped during a winget install or uninstall, and started again after. If update can't tell which ones were running, it starts them all again.

After each install or update, a shortcut that is new on your desktop goes to the Recycle Bin, and the run names it. That is any shortcut newer than the command, so also one you make yourself while it runs. Icons you already have stay. [How it works](how-it-works.md#runs) names the exceptions. Installers for the whole PC use the desktop that all users share: if your account may not delete there, the run says that the icon stayed. To keep new icons, put `desktop_icons = true` at the top of your list, above the first `[[provider]]`.

A setting the kind doesn't read is an error, so a typo never goes unnoticed.

Keep one row for each package: when two `winget` or two `npm` rows are for the same one, both show a warning, as each installs it with its own settings only. A `winget-group` row leaves out a package that has a `winget` row of its own, also when you disabled that row with `d`.

## Reporting a bug

Open an issue with the output of `update --version`, what you ran, and the log of the run (the newest `.log` in `%LOCALAPPDATA%\update\logs`). Leave out anything from your list you don't want public. A security problem goes privately instead, as [SECURITY.md](../SECURITY.md) says.
