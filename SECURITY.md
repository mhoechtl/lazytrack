# Security policy

lazytrack runs on your machine, reads local activity, runs as a Claude Code hook and installs with `curl … | sh`. A flaw in any of these can expose private activity or run code you did not intend, so please report it privately.

## Report a vulnerability

Use [Report a vulnerability](https://github.com/mhoechtl/lazytrack/security/advisories/new) on GitHub. Only the maintainer sees the report. Do not open a public issue.

Include the version (`lazytrack --version`), what an attacker can do, and steps to reproduce. Do not include real window titles, prompts or database files.

This is a solo project: expect a first reply within a week. A fix ships as a new release, followed by a GitHub security advisory that credits you unless you ask otherwise.

## In scope

- Any way raw activity (window titles, URLs, prompts, session titles) leaves the machine or reaches a place [docs/privacy.md](docs/privacy.md) says it never goes.
- Code execution through the Claude plugin (`claude-plugin/`), `/lazytrack:track` arguments, spool files or `install.sh`.
- Release artifacts that do not match their published checksums.
- Database or config files created with permissions wider than documented.

## Supported versions

Only the latest release gets fixes.
