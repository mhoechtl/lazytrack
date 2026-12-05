# Version control

- Git via the `git` CLI. Remote is GitHub (`origin`); `gh` only for GitHub-side actions git cannot do (creating the repo, PRs).
- **Conventional Commits** for every commit: `<type>(<optional scope>): <summary>`, imperative, lower case, no trailing period. Types: `feat`, `fix`, `refactor`, `test`, `docs`, `chore`, `ci`, `build`, `perf`. Scope is the feature or module name (`tracking`, `core`, `tui`, …). Breaking change: `!` after the type and a `BREAKING CHANGE:` footer.
- Branch per issue: `<issue number>-<slug>` (what GitHub's "Create a branch" on an issue suggests), merged into `main`.
- Never commit plans or specs (`docs/plans/`, `.superpowers/`); they are git-ignored.
- Claude asks before every push or PR action (`.claude/settings.json`).

## Versioning

[SemVer](https://semver.org) `MAJOR.MINOR.PATCH`. release-please writes `version` in [`Cargo.toml`](../../Cargo.toml) (see Release below); `lazytrack --version` reads it from there at build time.

| Bump | When | Commits that cause it |
|---|---|---|
| MAJOR | breaking change for the user | `feat!:`, `fix!:`, `BREAKING CHANGE:` footer |
| MINOR | new feature, old usage keeps working | `feat:` |
| PATCH | bug fix only | `fix:`, `perf:` |
| none | nothing changes for the user | `docs:`, `test:`, `refactor:`, `chore:`, `ci:`, `build:` |

**Before 1.0.0** a breaking change bumps MINOR instead of MAJOR; features and fixes bump as in the table. 1.0.0 means the CLI, config and hook contract are stable.

**Breaking for lazytrack** means any of: a config or rules key removed or renamed; a CLI command or flag removed or changed; the hook JSON contract changed (including a new source the plugin sends; bump `HOOK_VERSION` in [`src/features/claude/mod.rs`](../../src/features/claude/mod.rs)); a migration that needs manual steps. A migration that runs on its own is not breaking.

## Release

Nobody edits a version or pushes a tag. [release-please](https://github.com/googleapis/release-please) reads the commit subjects on `main` and applies the table above (settings in [`release-please-config.json`](../../release-please-config.json), last released version in [`.release-please-manifest.json`](../../.release-please-manifest.json)).

1. Every push to `main` runs [`release.yml`](../../.github/workflows/release.yml). When there are releasing commits, release-please opens or updates one PR, "chore(main): release X.Y.Z". It bumps `Cargo.toml`, `Cargo.lock` and [`plugin.json`](../../claude-plugin/.claude-plugin/plugin.json), and adds the entry to `CHANGELOG.md` (created by the first release PR).
2. Optional, through a normal `docs:` PR to `main` before merging the release PR: move shipped items out of [`ROADMAP.md`](../../ROADMAP.md), and add `docs/releases/vX.Y.Z.md` to replace the generated release notes. Never commit to the release PR's branch: release-please force-pushes it on every push to `main`.
3. Merge the release PR. release-please creates the tag and a draft release; the workflow builds the binaries, attaches them with `install.sh` and `SHA256SUMS`, then publishes the release. If the build or publish fails, run the `release` workflow by hand with the tag; "Re-run all jobs" would not rebuild.

The commit subjects on `main` decide the version, so they must follow the types above. Squash-merge a PR only when its title is a conventional subject (the squash commit takes it). Merge with a merge commit when every commit on the branch is conventional and should show in the changelog.

release-please runs with the workflow's own `GITHUB_TOKEN`: no personal token or secret. GitHub starts no workflow for a PR opened with that token, so `release.yml` starts `check` on the release PR itself; this needs "Allow GitHub Actions to create and approve pull requests" (Settings → Actions → General). If the release PR still shows `check` as missing, re-run it once from the PR's Checks tab. Why and how the first release worked: D39 in the [v0.2.0 decision log](../tickets/ROADMAP-v0.2.0.md#9-decision-log).
