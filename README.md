# update

One menu to update everything on a Windows PC: package managers, developer tools, and programs with their own installer.

[![OpenSSF Scorecard](https://api.scorecard.dev/projects/github.com/mjfwebb/update/badge)](https://scorecard.dev/viewer/?uri=github.com/mjfwebb/update)
[![OpenSSF Best Practices](https://www.bestpractices.dev/projects/18482/badge)](https://www.bestpractices.dev/projects/18482)

<picture><source srcset="docs/demo.avif" type="image/avif"><img width="753" src="docs/demo.gif" alt="The menu: browsing the list, then a to pick every update and Enter to install them. The new major version of MongoDB is left for you to pick."></picture>

## Install

Download `update.exe` from the [latest release](https://github.com/mjfwebb/update/releases/latest) into a folder on your PATH. Needs Windows 10 or 11. Rows of the `winget` kinds need winget, which comes with Windows 11 and current Windows 10; the other kinds work without it.

## Use

```
update              open the menu
update git node     update those
update -a           update everything but new major versions
update -i bitwarden install a new program and add it to your list
update -i jq git@2.47.0 scoop:ripgrep   several, one at a version, one with scoop
```

The first run makes your list of programs. Press `+` in the menu to find the programs you have installed and add them to it. `update -i` installs one you don't have yet, from winget or npm, or with scoop, cargo, pipx, uv, pnpm, Chocolatey, go or a GitHub CLI extension.

The colours follow your terminal: a dark theme, and a light theme on a light background.

## More

- [Usage](docs/usage.md): every command, key and list setting
- [How it works](docs/how-it-works.md): checks, signatures, self-update, files
- [Contributing](CONTRIBUTING.md): building, tests, code layout
- [Security](SECURITY.md): reporting a security problem privately

## License

MIT, see [LICENSE](LICENSE).
