# Version control

- Git via the `git` CLI. Remote is GitHub (`origin`); `gh` only for GitHub-side actions git cannot do (creating the repo, PRs).
- **Conventional Commits** for every commit: `<type>(<optional scope>): <summary>`, imperative, lower case, no trailing period. Types: `feat`, `fix`, `refactor`, `test`, `docs`, `chore`, `ci`, `build`, `perf`. Scope is the feature or module name (`tracking`, `core`, `tui`, …). Breaking change: `!` after the type and a `BREAKING CHANGE:` footer.
- Branch per issue: `<issue number>-<slug>` (what GitHub's "Create a branch" on an issue suggests), merged into `main`.
- Never commit plans or specs (`docs/plans/`, `.superpowers/`); they are git-ignored.
- Claude asks before every push or PR action (`.claude/settings.json`).

## Versioning

[SemVer](https://semver.org) `MAJOR.MINOR.PATCH`. The only source of the version is `version` in [`Cargo.toml`](../../Cargo.toml); `lazytrack --version` reads it at build time.

| Bump | When | Commits that cause it |
|---|---|---|
| MAJOR | breaking change for the user | `feat!:`, `fix!:`, `BREAKING CHANGE:` footer |
| MINOR | new feature, old usage keeps working | `feat:` |
| PATCH | bug fix only | `fix:`, `perf:` |
| none | nothing changes for the user | `docs:`, `test:`, `refactor:`, `chore:`, `ci:`, `build:` |

**Before 1.0.0** every bump shifts down one level: breaking → MINOR, feature or fix → PATCH. 1.0.0 means the CLI, config and hook contract are stable.

**Breaking for lazytrack** means any of: a config or rules key removed or renamed; a CLI command or flag removed or changed; the hook JSON contract changed (including a new source the plugin sends; bump `HOOK_VERSION` in [`src/features/claude/mod.rs`](../../src/features/claude/mod.rs)); a migration that needs manual steps. A migration that runs on its own is not breaking.

**Release:** bump `version` in `Cargo.toml` and in [`claude-plugin/.claude-plugin/plugin.json`](../../claude-plugin/.claude-plugin/plugin.json) (`mise run check` fails if they differ) → move shipped items out of [`ROADMAP.md`](../../ROADMAP.md) and re-sort its tiers → `mise run check` → commit `chore(release): vX.Y.Z` → `git tag vX.Y.Z` on a commit already on `main` (the workflow refuses any other) → push `main` first, then the tag (asks first). The tag runs [`release.yml`](../../.github/workflows/release.yml); release notes come from `docs/releases/vX.Y.Z.md`.
