# How it works

## Checks

Each row's check runs in a thread of its own while the menu is up. Until a check comes back, its row shows the last result, faint. Enter on a row still being checked waits for its check, and Esc stops the wait.

A program a check runs gets 3 minutes before it is stopped and the row shows the error; anything it leaves running ends with it. After a run only the rows that ran are checked again; other checks are kept for 10 minutes. A row that failed in a run keeps that failure as a warning until a later run of it works, because a failed install can leave a row that looks current.

What each kind checks and runs:

| Kind | Checks | Installs |
| --- | --- | --- |
| `winget` | `winget list`, or Windows' program list with `registry_name`. When winget can't reach one of its sources, it answers from its last saved index or leaves that source out, so every `winget` and `winget-group` row warns then | `winget upgrade --silent`; an MSI that needs admin rights runs again as administrator |
| `winget-group` | every package matching `ids` or `id_patterns` | each package behind, one step each |
| `scoop` | scoop's folders, after pulling buckets older than 15 minutes | `scoop update`, then `scoop cleanup --cache` |
| `npm` | `npm ls -g` and `npm view` | `npm i -g <package>@latest` |
| `cargo-tools` | crates.io, for each `cargo install` | `cargo binstall --locked` |
| `go-tools` | the Go module proxy, for each exe in `~\go\bin` | `go install <pkg>@latest` |
| `choco` | `choco outdated`; a pinned package is left alone. choco can miss updates when it can't reach a source, so the row warns then | one `choco upgrade -y` for all of them, at update's own level: a Chocolatey for the whole machine needs update run as administrator |
| `pipx` | `pipx list --outdated`, without the tools it marks pinned | `pipx upgrade <tool>`; a tool it keeps where it is (a lock, a cooldown) says so |
| `uv-tools` | `uv tool list --outdated` | `uv tool upgrade <tool>`; a tool it keeps where it is (a version spec) says so |
| `rustup` | `rustup check`, which ignores components: a nightly that lacks one you have stays offered | `rustup update <toolchain>` for each, then `rustup self update`; a nightly rustup keeps where it is, or moves short of the newest, says which components were missing |
| `pnpm` | `pnpm outdated -g` | `pnpm add -g <package>@latest` for each; a package it keeps where it is says so |
| `gh-extensions` | `gh extension upgrade --all --dry-run`; a pinned or local extension is left alone. gh calls an extension current when it can't look it up, so the row warns when GitHub's API can't be reached or has too few requests left | `gh extension upgrade <extension>` for each |
| `installer` | the latest GitHub release, or the newest https installer link on a page | checks the signer, stops `stop_processes`, runs the installer (an `.exe` or `.msi` only) |
| `zip` | a zip at a fixed https URL, by its ETag | unpacks and checks the signer, stops what runs from the folder, swaps the folder, restarts its task |

Every download and web lookup is https only, redirects included. A signer is matched as a whole name, as a regex.

## Runs

Each install runs in its own child process (`update __install`) in a Windows job, so it can be ended. Esc or Ctrl+C twice within 5 s cancels a run: the install and every process it started are ended (the program may be left half updated), and the rest are skipped. An installer that asked for admin rights is the exception: Windows runs it apart, so it keeps running.

In a run, the `update` row goes last, since it replaces the exe the other installs run from.

An update keeps your start-at-sign-in choices: whatever was off in Task Manager's Startup apps before it, or not there at all, is turned off again after it, and the run says so. A first install keeps the installer's choice.

Installers have no common switch for a desktop icon, so after each install a run compares the shortcuts (`.lnk` files) on your desktop and on the shared one with those from before the run, and moves the new ones to the Recycle Bin. Where Windows has no bin, as for a desktop on a network share, they are deleted. When an icon that was there is gone, a new one can be the same icon under a new name, so from then on the run's new icons stay. An icon that comes after the run's last install has ended, such as one a program makes at its first start, stays too.

winget gives a portable program its command with a link. Without one, it puts the program's folder on PATH, and a file named `codex-x86_64-pc-windows-msvc.exe` then doesn't run as `codex`. After an install, the run reads winget's own record of the links (a SQLite file in the package's folder, or its entry in Windows' list of programs) and warns about a command that isn't found on PATH when its program is found there under another name. When that record can't be read, it says nothing.

At its end, a run with a console offers to add that command, once for each. It is a hard link beside the program, so `codex.exe` is a second name of the same file. winget doesn't know of it: its upgrade leaves the link at the old program, and its uninstall leaves the link behind. So update remembers each link it made. It remakes or removes them after its own installs and uninstalls, and at the start of a command (not `--list`, `--versions` or `--discover`) for what winget did by itself. Until then the command runs the old program. A link whose old program still runs can't be deleted, so it is renamed (`codex.0.old`) and deleted by a later command. Only a file that is still the one update made is ever removed, by its Windows file id. A run with admin rights makes and removes none, as programs without those rights can change the files that say where the links are; nor does update make one for a program installed for the whole PC. `--all` asks nothing.

`keep_line_in` on a `winget` row carries a config line, such as a database path, into the config a new major version installs in a new folder.

## Copies

winget lists a program once for each entry in Windows' list of installed programs. For an id with several, update finds each entry's folder: its `InstallLocation`, or for an MSI without one, the one folder that holds its files in Windows Installer's records, leaving out places many programs share (Windows' own folder, ProgramData, Common Files, the desktop). Links, short names and variables are resolved first. Copies with the same folder share their files. Copies whose folders lie apart don't, but can still share shortcuts and registry keys. Anything else (no folder, several, or one inside the other) is unknown, and has no fix.

A clean-up reads the entries again first, and removes nothing when they would no longer give the choice you picked, or when winget would install another version or scope. It then runs `winget uninstall --all-versions`, waits until the entries are gone and the files are still (an uninstaller can go on after it returned), and runs `winget install`. The install runs even if a copy couldn't be removed, unless winget reported a failure and every entry and every file is as it was, since the shared files go with the first copy. If Windows will delete one of the files at its next start, because it was in use, the run fails and says so. An old copy in a folder of its own goes with `winget uninstall --version`, and then `winget install --force` puts back what it shared with the copy that stays. That install names the version, scope, architecture (from the header of its .exe files) and kind of setup (Inno Setup or NSIS) of that copy, and is only offered when winget has exactly that one; an MSI installed over itself restores nothing. The run is a success only when winget lists the copies that stay and no more, and a single one is still in its folder.

## zip rows

A `zip` row needs a server that sends `Last-Modified`. Before its first install, a zip counts as new when its date is more than a day after the installed build's.

Every program file in the exe's folder (any file that starts with `MZ`: .exe, .dll, .node) must be signed by the signer, and every other file there must be a `.txt` or `.md` or listed in `unsigned_files`, or the install fails. The old folder is kept as `<folder>.prev`, and put back if the swap fails. A zip may unpack to at most 4 GB and 100,000 entries, and its task's program must start within 20 s.

## Self-update

The built-in `update` row installs the latest release of the repo named by `repository` in `Cargo.toml`. A release has `update.exe` and `update.exe.minisig`, a minisign signature made with a post-quantum (SLH-DSA) key.

The row runs a download only when its signature checks against a public key built into the program and the signature's trusted comment names the version it expects. It then checks that the new exe reports that version. The verified file is written beside the running exe as `update.exe.new` and run from there, never from TEMP. Only a version strictly newer than the running one by semver is installed, so a pre-release of the running version is refused. The running exe moves aside as `update.exe.old`, which the next start deletes.

`self_update = false` at the top of your list turns the row off.

## The screen

The colours are for a dark background. As the menu opens, and at the start of a command that runs installs or opens the picker, the program asks the console for its background colour, and on a light one every colour is swapped for its light-theme one as it is written (`src/theme.rs`). Where the background isn't known (a console that doesn't answer, a Git Bash window of its own), a run from the command line is written in the terminal's own 16 colours. The menu and a run it starts stay dark there: the selected row and the panel need a background of their own. The layout is at most 100 columns, centred in a wider window. Versions show in two columns, INSTALLED and AVAILABLE; when the two don't fit they become one `a → b` column, and below 60 columns they go. The key bar puts each key on the line where it fits whole, so a narrower window gives it more lines. Without a console (from a pipe, or a tool that captures output), `update` opens the menu in a new Windows Terminal tab, or switches to the open one, and exits 2 when there is no Windows Terminal. Output that isn't a console gets no colours.

## Files

- `%APPDATA%\update\providers.toml`: your list. A `providers.toml` next to the exe is never used.
- `%LOCALAPPDATA%\update\logs`: the last 30 runs, as a plain `.log` to share and a coloured `.ansi` copy that `l` shows.
- `%LOCALAPPDATA%\update\cache\last-checks.json`: the menu's last results.
- `%LOCALAPPDATA%\update\cache\winget-list.json`: `winget list`, shared by the checks for two minutes. An install or uninstall through winget clears it before and after, as does one that fails or is cancelled, and `r` in the menu. When a program with one copy is uninstalled, the run waits until `winget list` no longer has it, and fails when it still does after about two minutes.
- `%LOCALAPPDATA%\update\disabled.json`: the rows turned off with `d`. One that doesn't parse is left for you to fix.
- `%LOCALAPPDATA%\update\links.json`: the commands added for portable programs, and under `declined` those you said no to; remove one there to be asked again.
- `%LOCALAPPDATA%\update\versions.json`: version lists, printed at once by `--versions` and refreshed in the background; one older than a day is fetched first.
- `.update-etag` in a `zip` row's program folder: the ETag of its last install.

Each file is written whole or not at all.
