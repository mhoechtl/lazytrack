---
description: Start, stop, break or note in lazytrack without leaving Claude Code
argument-hint: start [--at 9:30] [<topic>] | stop | status | break [--for 30m] [--at 12:15] | note [--at 9:30] <text>
allowed-tools: Bash("${CLAUDE_PLUGIN_ROOT}"/bin/lazytrack-track:*)
disable-model-invocation: true
---

```!
"${CLAUDE_PLUGIN_ROOT}"/bin/lazytrack-track <<'LAZYTRACK_TRACK_ARGS_END_7f3c'
$ARGUMENTS
LAZYTRACK_TRACK_ARGS_END_7f3c
```

Reply with the output above exactly, nothing else.
