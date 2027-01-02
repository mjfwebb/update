# Contributing

Report a bug or ask for a feature as a [GitHub issue](https://github.com/mjfwebb/update/issues); a security problem goes through [SECURITY.md](SECURITY.md) instead. Changes come as pull requests, and CI must pass before one merges.

New behaviour and every bug fix come with a test: a fix's test fails without the fix.

## Build and test

```
cargo test
pwsh -File install.ps1
```

`install.ps1` builds `update.exe` into `~\bin`; Rust changes need it again. CI runs `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings` (debug and release), `cargo test --locked` and `cargo deny check`, on `main` and on every pull request except one that changes only top-level Markdown and `docs/` files that no code or test reads.

Unit tests drive the menu with scripted keys and fake providers (a kind that exists only in debug builds); parsers are checked against real tool output. `tests/run.rs` runs the built program end to end. No test changes a real program. `cargo test -- --ignored` also downloads nvm-windows' setup and checks its signature, stops and starts scheduled tasks of its own (under `\update-test\`, removed after), adds and removes an entry in your start-at-sign-in list, adds two pretend programs to Windows' list and uninstalls them with winget, and puts an empty shortcut in the Recycle Bin.

`fuzz/` feeds random bytes to the parsers of other programs' output and the progress bars drawn from it (`src/providers/fuzz.rs`), which must never panic. It needs nightly, [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz), and, on Windows, the folder that holds Visual Studio's `clang_rt.asan_dynamic-x86_64.dll` on PATH: `cargo +nightly fuzz run tool_output -- -max_total_time=300`.

The README's `docs/demo.avif` (and `docs/demo.gif`, for a browser without AVIF) is recorded by `pwsh -File docs/demo/record.ps1`, from the made-up list in `docs/demo/providers.toml`. It builds a debug `update.exe`, needs ffmpeg (a build with libx264, such as gyan.dev's), ffprobe and Windows Terminal, sets the picture's width in the README, and opens a window of its own for about 30 s: don't type until it closes.

## Code

- `src/main.rs`: the console set up and put back; `src/cli.rs`: reading the command line; `src/lib.rs`: running it; `src/complete.rs`: Tab completion
- `src/check.rs`: a row's check and version comparison
- `src/menu.rs`: the menu and its keys, with `src/menu/` holding its screens (`views.rs`), drawing (`screen.rs`) and checks (`checks.rs`); `src/run.rs`: runs and the install child process
- `src/step.rs`: steps and progress; `src/term.rs`: output, the log, links; `src/theme.rs`: the dark, light and 16-colour sets and which one a console gets
- `src/menu/looks.txt`: every line of the menu's screens with its colours. A test compares it; after a change of the look that is meant, run `every_screen_keeps_its_look` with `UPDATE_LOOKS=1` and read the file's diff
- `src/tool.rs`: programs, PATH, HTTP; `src/sys.rs`: registry, processes, signatures, UAC; `src/tasks.rs`: scheduled tasks stopped around an install
- `src/discover.rs`: `--discover`; `src/install_new.rs`: `--install`, and `src/install_tool.rs` its `<tool>:<package>` words; `src/menu/pick.rs`: the picker of both
- `src/copies.rs`: a program installed more than once, and cleaning that up
- `src/winget.rs`, `src/delivery.rs` (download progress), `src/tab.rs` (finding the menu's tab), `src/versions.rs` (saved version lists), `src/state.rs` (the files kept between runs), `src/startup.rs` (start-at-sign-in choices kept across updates), `src/desktop.rs` (no new desktop icons), `src/portable.rs` (a command winget left under another name), `src/links.rs` (the commands added for those), `src/sqlite.rs` (reads winget's record of a portable package)
- `src/providers/`: the kinds; `self_update.rs` is the built-in `update` row, `keep_line.rs` carries a config line into a new major version's config, and `fuzz.rs` is the fuzz targets' entry
- `src/guards.rs`: tests that read the source for the rules in [`docs/audits.md`](docs/audits.md)

[How it works](docs/how-it-works.md) describes runs, checks and the files kept.

## Adding a kind

A new kind is a type in `src/providers` implementing `Provider` (`check`, `install`, and optionally `notes_url`, `versions`, `uninstall`), added to `build` in `src/providers/mod.rs`. List the settings it reads in `kind_reads`, and in the header of `providers.example.toml`; a test checks the two agree. Give it a row in `docs/examples.toml` or the example list; a test checks that every kind in the header has one. A parser of a tool's output also goes in `src/providers/fuzz.rs`.

Installs work in `step::step("name", || ...)` blocks; `tool::run`, `tool::download` and `sys::run_elevated` report progress inside them.

## Releases

A release starts from the `bump` workflow (Actions, bump, Run workflow, with the new version `x.y.z`). It opens a pull request that moves `Cargo.toml` and the lock files to that version. Merging it tags `v<version>` on `main`, and `.github/workflows/release.yml` then runs the checks, builds `update.exe`, signs it, attests its build and publishes it. A tag pushed by hand works the same way: it must be plain `x.y.z` (no `-` or `+` suffix), match `Cargo.toml` and be on `main`.
