# 16 Shell precmd hook · S

**Goal:** plain terminal work (no Claude session) maps to a repo, so `cwd` rules cover it.

**Design refs:** §5.3, §7 priority 3.

## Scope

- `lazytrack event shell` appending `{ts, cwd, shell_pid, tty}`; same silent/fast rules as every `lazytrack event`.
- Snippets for zsh (`precmd`) and bash (`PROMPT_COMMAND`), printed by `lazytrack setup --print-shell-hook`. Installing them into rc files is ticket 20.
- Only write when the cwd changed since the last prompt in that shell, to keep the spool small.
- Matching: when a terminal window is focused, use the cwd of the shell most recently active; `cwd`/`git_remote` rules then apply. Redact rules apply at ingest.
- Linking a shell to a window: by the terminal's child PIDs when available from `hyprctl activewindow -j` (`pid`), otherwise "most recent shell prompt".

## Out of scope

Fish, nushell. Recording commands (never).

## Acceptance

- `cd ~/code/acme-api` in a terminal, work there for 20 minutes with the terminal focused and no Claude session: the time lands on the Acme topic.
- The hook adds no perceptible delay to the prompt.
- No command text is stored.

## Tests worth keeping after prune

- Choosing the cwd for a focused terminal with several shells open (PID link vs recency).

**Depends on:** 07, 14.
