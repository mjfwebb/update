# Code signing policy

This policy covers `update.exe`, the one program this repository releases.

Releases carry no Authenticode signature yet, so Windows names no publisher for them. What vouches for a release is below.

## What is signed

Only `update.exe` as `.github/workflows/release.yml` builds it, from the source in this repository and nothing else:

- A release starts from a tag `v<version>` that matches `Cargo.toml` and is on `main`. The `bump` workflow makes it when a version change merges to `main`. `main` can't be force-pushed or deleted, and a ruleset guards the release tags.
- The build job runs the format, lint, test and dependency checks, then builds. It has no secrets and no write access.
- The signing job runs only after the maintainer approves it in the `release` environment, and it checks that the tag still names the commit that was built.
- Each release also has a minisign signature (`update.exe.minisig`), a SHA-256 file and a GitHub build attestation, and its files can't be changed once published.

Nothing built outside that workflow, and no other project's program, is signed.

## Team

- Committers and reviewers: [mjfwebb](https://github.com/mjfwebb)
- Approvers: [mjfwebb](https://github.com/mjfwebb)

Every account in these roles uses multi-factor authentication on GitHub.

## Privacy

update sends no telemetry and no personal data. It contacts other systems only to do what its user asks: it asks the package managers and download pages of the programs in the user's own list for their latest versions, downloads the installers the user picks, and asks GitHub for its own latest release. See [How it works](docs/how-it-works.md).

## Reporting

A program signed under this policy that misbehaves, or a signature that seems wrong: report it privately, as [SECURITY.md](SECURITY.md) says.
