# update

One menu to update everything on a Windows PC: winget packages, scoop apps, npm globals, cargo and Go tools, and programs that ship their own installer or zip.

- **One list, one key.** Every program you care about is a row; `a` picks every update, Enter installs.
- **Safe by default.** A new major version is shown but never picked for you. Installers and zips are checked against their publisher's signature before they run. Programs you turned off at sign-in stay off after an update.
- **Cancel any time.** Esc twice stops a run and everything it started.
- **Keeps itself current.** `update` updates itself from signed releases of this repo.

```
  update · pick what to update                              4 providers · checked 02:14

        NAME        VERSION            STATUS
   [ ]  git         2.47.1 → 2.48.0    update
   [ ]  jq          1.7.1              current
 ❯ [ ]  node        22.11.0 → 22.12.0  update
   [ ]  powershell  7.4.6 → 7.5.0      update

    DETAILS · node
    Node.js (via nvm)
    Version:  22.11.0 → 22.12.0
    Status:   update available

  enter update node   space select        a all updates       n none
  ↑↓ move             / filter            d disable           e enable (0 off)
  r recheck           l last run          + add programs      q quit
```

## Install

Needs Windows 10 or 11 with winget. Download `update.exe` from the [latest release](../../releases/latest) into a folder on your PATH.

To check the download first, get `update.exe.minisig` too and run `minisign -Vm update.exe -p release.pub` with this repo's `release.pub` (minisign 2 or later).

Or build it with PowerShell 7 and a Rust toolchain:

```
pwsh -File install.ps1 [-Bin <folder>] [-Completion]
```

This builds `update.exe` into `~\bin` (or `-Bin`) and adds that folder to your PATH. `-Completion` adds Tab completion of program names to your PowerShell profile and `~/.bashrc`.

## First run

Run `update`. The first run makes your list, `%APPDATA%\update\providers.toml`, from [`providers.example.toml`](providers.example.toml). Press `+` in the menu (or run `update --discover`) to find programs installed on this PC that the list lacks, and pick the ones to add.

Other package managers are used when they are installed: scoop (with git) for `scoop` rows, npm for `npm`, cargo for `cargo-tools` and go for `go-tools`. A row whose tool is missing shows as not installed.

## Commands

```
update                        menu: pick what to update
update <name>... [-f]         check and install those (-f, --force: even when current)
update <name>@<version>       install that version (also with other names)
update -a, --all              install every update the menu's a key would pick
update -l, --list             check every provider and print a table
update --versions <name>      list the versions <name>@<version> can pick
update --discover [--print]   find installed programs your list lacks, and add the ones you pick
update --completions <shell>  print Tab completion for powershell or bash, for a profile to load
update --version              print this program's version
update -h, --help             print this
```

A bare word is always a program's name from your list, and everything else is a flag. `update <name>` and `update --all` exit 1 when an install failed, and 2 on a mistake in the command line. `--all` leaves out a new major version; `update <name>` installs it.

## Keys

| Key | Does |
| --- | --- |
| ↑↓ or j/k | move; PgUp, PgDn, Home and End jump |
| `/` | filter by name or title; Enter keeps the filter, Esc clears it |
| space | select a row; `a` selects every update except new major versions, `n` none |
| Enter | install the selected rows, or the row under the cursor |
| `v` | pick a version to install, older ones too (winget and npm rows) |
| `o` | open the release notes |
| `u` | uninstall, after `y` (winget and npm rows) |
| `d` / `e` | disable a row / enable one again |
| `r` | check again |
| `l` | show the last run's log |
| `+` | add programs found on this PC |
| `q` or Esc | quit; Ctrl+C quits from any screen |

A run happens on the menu's screen. Esc twice within 5 s cancels it: the install and everything it started are ended, and the rest are skipped. A row that shows an amber `!` has a warning; the details panel below the list says what it is.

## Your list

Each program is a `[[provider]]` with a `name`, a `title`, a `kind` and the kind's settings. A program winget knows needs only:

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
| `installer` | a program from a GitHub release or a download page, checked against its signer |
| `zip` | a program shipped as a zip, checked against its signer |

The header of [`providers.example.toml`](providers.example.toml) lists every kind's settings. A few that come up often:

- `any_major = true`: the program numbers by year, so a new major version is an ordinary update.
- `close_processes`: programs that must be closed before a winget install.
- `stop_tasks`: scheduled tasks stopped during a winget install and started again after, such as a helper that holds a driver open.

A setting the kind doesn't read is an error when the list loads, so a typo never goes unnoticed. Edits are live at the next start. `UPDATE_CONFIG` names another list file.

## More

- [How it works](docs/how-it-works.md): runs and cancelling, self-update, the files it keeps
- [Contributing](CONTRIBUTING.md): code layout, tests, adding a kind, releases

## Reporting a bug

Open an issue with the output of `update --version`, what you ran, and the log of the run (the newest `.log` file in `%LOCALAPPDATA%\update\logs`). Leave out anything from your list you don't want public.

## License

MIT, see [LICENSE](LICENSE).
