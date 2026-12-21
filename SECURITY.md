# Security

## Reporting a problem

Report a security problem privately: on the repo's **Security** tab, choose **Report a vulnerability** (https://github.com/mjfwebb/update/security/advisories/new). Never open a public issue for one. You get an answer within 7 days.

Say what you found, how to reproduce it, and which version (`update --version`). Leave out anything from your list of programs you don't want shared.

## Versions

Only the latest release gets fixes. The built-in `update` row in the menu installs it. What a release is signed with, and by whom, is in [CODE_SIGNING.md](CODE_SIGNING.md).

## What counts

update downloads and runs installers, sometimes as administrator, so these matter most:

- a download that runs without the check its row promises: the signer of an `installer` or `zip` row, or the signature of update's own release
- a download or lookup that leaves https
- a program list, a web page or a tool's output that makes update run something the list didn't name, or write outside the folders it owns
- a way to make the run as administrator, or the self-update, act on something it shouldn't

A program that update installs is out of scope: report a problem in it to its own makers.
