# update

One command to update the programs listed in `providers.toml`. A Rust program for Windows.

```
update                        menu: pick what to update
update <name>... [-f]         install those providers (-f, --force: even when current)
update <name>@<version>       install that version (works alongside other names)
update -a, --all              install every update the menu's a key would pick
update -l, --list             check every provider and print a table
update --versions <name>      list the versions you can pick
update --discover [--print]   find installed programs your list lacks, and add the ones you pick
update --completions <shell>  print Tab completion for powershell or bash, for a profile to load
update --version              print this program's version
```

A bare word is always a provider's name, so a provider can be called anything; everything else is a flag. An unknown flag, or two that don't go together, exits 2 with the help. `update <name>` and `update --all` exit 1 when an install failed; `--all` skips a new major version, which `update <name>` installs. `update` from a pipe exits 2 when there is no Windows Terminal to open the menu in. Output that isn't a console gets no colours.

## The menu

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

| Key | Does |
| --- | --- |
| ↑↓ or j/k | move; PgUp, PgDn, Home and End jump |
| `/` | filter the rows by name or title as you type; Enter keeps the filter, Esc clears it |
| space | select a row; `a` selects every update shown except new major versions, `n` none |
| Enter | update the selected rows, or the row under the cursor when none is selected (an up-to-date row only says so, and a row not installed is installed at its latest version; `v` picks a version) |
| `o` | open the row's release notes (a web link only; `notes = false` turns it off for a winget row) |
| `v` | pick a version to install, older ones too (winget and npm rows) |
| `u` | uninstall, after `y` (winget and npm rows; `uninstall = false` turns it off) |
| `d` / `e` | disable a row (no longer checked or listed) / enable one again |
| `r` | check again |
| `l` | show the log of this session's last run; the wheel, arrows, PgUp, PgDn, Home and End scroll it |
| `+` | add programs found here to your list (the `--discover` picker) |
| `q` or Esc | quit (Esc clears a filter first); Ctrl+C quits from any screen |

Rows show a one-word status, with an amber `!` for a warning; the details panel has the full text and the row's own keys. The layout is at most 100 columns, centred in a wider window; below 60 columns the version column goes.

Until a row's check comes back it shows the last result, faint. Enter on a row still being checked waits for its check, and Esc stops the wait. A program a check runs gets 3 minutes before it is stopped and the row shows the error; anything it leaves running ends with it. After a run only the rows that ran are checked again; other checks are kept for 10 minutes.

A run from the menu happens on the menu's screen, so quitting leaves the shell's history as it was. Esc or Ctrl+C twice within 5 s cancels it: the install and every process it started are ended (it may be left half updated), and the rest are skipped. An installer that asked for admin rights is the exception: Windows runs it apart, so it keeps running. Each install runs in its own child process (`update __install`) in a Windows job, so it can be ended. In a run, the `update` row goes last, since it replaces the exe the other installs run from. An update keeps your start-at-sign-in choices: whatever was off in Task Manager's Startup apps before it, or not there at all, is turned off again after it, and the run says so. A first install keeps the installer's choice.

Without a console (from a pipe or a tool that captures output), `update` opens the menu in a new Windows Terminal tab, or switches to the open one.

## Install

Needs Windows 10 or 11 with winget and Windows PowerShell (part of Windows). Windows Terminal is used to open the menu from a pipe. Each kind needs its own tool: scoop and git for `scoop`, npm for `npm`, cargo for `cargo-tools` (it installs cargo-binstall itself), and go for `go-tools`. A row whose tool is missing shows as not installed; scoop without git still reads its folders, and warns that its buckets couldn't be refreshed.

Download `update.exe` from the latest release into a folder on your PATH. To check it first, get `update.exe.minisig` too and run `minisign -Vm update.exe -p release.pub` with this repo's `release.pub` (a post-quantum key, which needs minisign 2 or later). Or build it, with PowerShell 7 and a Rust toolchain:

```
pwsh -File install.ps1 [-Bin <folder>] [-Completion]
```

`install.ps1` builds `update.exe` into `~\bin` (or `-Bin`) and adds that folder to your PATH if it is missing. `-Completion` adds Tab completion of provider names to your PowerShell profile and `~/.bashrc`. Rust changes need `install.ps1` again.

Your list of programs is `%APPDATA%\update\providers.toml`. The first run makes it from `providers.example.toml`. `update --discover` (or `+` in the menu) finds the programs winget, npm, scoop, cargo and Go have installed that the list lacks, and adds the ones you pick to its end; `--print` prints the rows instead. Edit the list by hand for anything else; edits are live at the next start. `UPDATE_CONFIG` names another file. A `providers.toml` next to the exe is never used.

update updates itself: the built-in `update` row installs the latest release of the repo named by `repository` in `Cargo.toml`. A release has `update.exe` and `update.exe.minisig`, a minisign signature made with a post-quantum (SLH-DSA) key. The row runs a download only when that signature checks against one of the two public keys built into the program (`release.pub` and `release-next.pub`) and its trusted comment names the version it expects, then checks that the new exe reports that version. The verified file is written beside the running exe as `update.exe.new` and run from there, never from TEMP. It installs only a version strictly newer than the running one by semver, so a pre-release of the running version is refused. The running exe moves aside as `update.exe.old`, which the next start deletes. `self_update = false` at the top of your list turns the row off.

A release is made by pushing a tag `v<version>` (plain `x.y.z`, no `-` or `+` suffix) that matches `Cargo.toml` and is on `main`: `.github/workflows/release.yml` runs the format, lint, test and dependency checks and builds `update.exe` in jobs without the key. Then a job in the `release` environment signs it with the `MINISIGN_KEY` secret, checks the signature against `release.pub` or `release-next.pub`, attests its build and publishes it. Keep the secret in that environment, with a required reviewer, so a tag alone never reaches it.

Key rotation: `release.pub` is the current key and `release-next.pub` is a standby whose secret the owner keeps offline, never in GitHub. Both are built into every release, and a download passes when either signed it. If the secret of `release.pub` leaks, sign the next release with the standby's secret (put it in `MINISIGN_KEY`). Installed copies accept it because they carry both keys. That release also swaps the files: the standby's public half becomes `release.pub`, and a new key's public half becomes `release-next.pub`, whose secret is again kept offline. Later releases are signed with the new current key. Until the swap ships, anyone with the leaked secret can still sign a release, so ship it first.

## Providers

Each `[[provider]]` has a `name`, a `title`, a `kind` and the kind's settings; the header of `providers.example.toml` lists them all. A program winget knows needs only:

```toml
[[provider]]
name = "jq"
title = "jq"
kind = "winget"
id = "jqlang.jq"
```

| Kind | Checks | Installs |
| --- | --- | --- |
| `winget` | `winget list`, or Windows' program list with `registry_name` | `winget upgrade --silent`; an MSI that needs admin rights runs again as administrator. `keep_line_in` carries a config line (such as a database path) into a new major version's config |
| `winget-group` | every package matching `ids` or `id_patterns` | each package behind, one step each |
| `scoop` | scoop's folders, after pulling buckets older than 15 minutes | `scoop update`, then `scoop cleanup --cache` |
| `npm` | `npm ls -g` and `npm view` | `npm i -g <package>@latest` |
| `cargo-tools` | crates.io, for each `cargo install` | `cargo binstall --locked` |
| `go-tools` | the Go module proxy, for each exe in `~\go\bin` | `go install <pkg>@latest` |
| `installer` | the latest GitHub release, or the newest https installer link on a page | checks the signer (the whole name, as a regex), stops named processes, runs the installer (an `.exe` or `.msi`; any other file type is refused) |
| `zip` | a zip at a fixed https URL, by its ETag | unpacks beside the folder it installs (the exe's) and checks it there: every program file (any file that starts with `MZ`: .exe, .dll, .node) must be signed by the signer (the whole name, as a regex), and every other file must be a `.txt` or `.md` or listed in the row's `unsigned_files`, or the install fails. It then stops what runs from that folder, swaps its folder (keeping `<folder>.prev`, and putting the old one back if the swap fails), restarts its task |

A row whose program isn't installed says `not installed`: `a` skips it, and `update <name> --force` installs it. For `winget` rows, `close_processes` or `close_folder` name what must not run during an install (the check warns, the install stops early), and `stop_tasks` names scheduled tasks, such as `'\My apps\Sensor helper'`, that the install or uninstall stops and starts again after (a task that wasn't running stays stopped). A new major version of a `winget` or `installer` row is offered but skipped by `a`; `any_major = true` is for programs numbered by year. An `installer` row stops its `stop_processes` itself. A setting the row's kind doesn't read is an error when the list loads, so a misplaced one is never silently ignored. Every download and web lookup is https only, redirects included.

A `zip` row needs a server that sends `Last-Modified`. Before its first install, a zip counts as new when its date is more than a day after the installed build's. A zip may unpack to at most 4 GB and 100,000 entries, and its task's program must start within 20 s.

A new kind is a type in `src/providers` implementing `Provider` (`check`, `install`, optionally `notes_url`, `versions`, `uninstall`), added to `build` in `src/providers/mod.rs`. Installs work in `step::step("name", || ...)` blocks; `tool::run`, `tool::download` and `sys::run_elevated` report progress inside them.

## Files

Your list: `%APPDATA%\update\providers.toml`. In `%LOCALAPPDATA%\update`: `logs` (the last 30 runs: a plain `.log` to share, and a coloured `.ansi` copy that `l` shows), `cache\last-checks.json` (the menu's last results), `cache\winget-list.json` (`winget list`, shared by the checks for two minutes), `disabled.json`, and `versions.json` (version lists, printed at once by `--versions` and refreshed in the background; older than a day is fetched first). Each is written whole or not at all; a `disabled.json` that doesn't parse is left for you to fix.

A `zip` row keeps the ETag of its last install in `.update-etag` in the program's folder. A self-update leaves `update.exe.old` beside the exe until the next start.

## Code

- `src/main.rs`: the console set up and put back; `src/cli.rs`: reading the command line; `src/lib.rs`: running it; `src/complete.rs`: Tab completion
- `src/check.rs`: a row's check and version comparison
- `src/menu.rs`: the menu and its keys, with `src/menu/` holding its screens (`views.rs`), drawing (`screen.rs`) and checks (`checks.rs`); `src/run.rs`: runs and the install child process
- `src/step.rs`: steps and progress; `src/term.rs`: output, the log, links
- `src/tool.rs`: programs, PATH, HTTP; `src/sys.rs`: registry, processes, signatures, UAC
- `src/discover.rs`: `--discover`; `src/menu/pick.rs`: its picker
- `src/winget.rs`, `src/delivery.rs` (download progress), `src/tab.rs` (finding the menu's tab), `src/versions.rs` (saved version lists), `src/state.rs` (the files kept between runs), `src/startup.rs` (start-at-sign-in choices kept across updates)
- `src/providers/`: the kinds; `self_update.rs` is the built-in `update` row, and `keep_line.rs` carries a config line into a new major version's config
- `src/guards.rs`: tests that read the source for the rules in `docs/audits.md`

## Tests

```
cargo test
```

Unit tests drive the menu with scripted keys and fake providers (a kind that exists only in debug builds); parsers are checked against real tool output. `tests/run.rs` runs the built program end to end. No test changes a real program. `cargo test -- --ignored` also downloads nvm-windows' setup and checks its signature.

## Reporting a bug

Open an issue with the output of `update --version`, what you ran, and the log of the run (the newest `.log` file in `%LOCALAPPDATA%\update\logs`). Leave out of it anything from your list you don't want public.

## License

MIT, see [LICENSE](LICENSE).
