# update

One menu to update everything on a Windows PC: winget, scoop, npm, cargo and Go tools, and programs with their own installer.

```
  update · pick what to update                              4 providers · checked 02:14

        NAME        VERSION            STATUS
   [ ]  git         2.47.1 → 2.48.0    update
   [ ]  jq          1.7.1              current
 ❯ [ ]  node        22.11.0 → 22.12.0  update
   [ ]  powershell  7.4.6 → 7.5.0      update

  enter update node   space select        a all updates       n none
  ↑↓ move             / filter            d disable           e enable (0 off)
  r recheck           l last run          + add programs      q quit
```

## Install

Download `update.exe` from the [latest release](https://github.com/mjfwebb/update/releases/latest) into a folder on your PATH. Needs Windows 10 or 11 with winget.

## Use

```
update              open the menu
update git node     update those
update -a           update everything but new major versions
```

The first run makes your list of programs. Press `+` in the menu to add the ones installed on this PC.

## More

- [Usage](docs/usage.md): every command, key and list setting
- [How it works](docs/how-it-works.md): checks, signatures, self-update, files
- [Contributing](CONTRIBUTING.md): building, tests, code layout

## License

MIT, see [LICENSE](LICENSE).
