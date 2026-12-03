# Binary lookup shared by the plugin's scripts (hook wrapper, /track). POSIX sh;
# load it with `.`, then call lazytrack_find. Claude Code started from a desktop launcher
# or an IDE often lacks ~/.local/bin on PATH, so the usual install dirs are tried too.
# Order: $LAZYTRACK_BIN, PATH, ~/.local/bin, ~/.cargo/bin.

# Prints the lazytrack binary path; returns 1 when none is found.
lazytrack_find() {
    if [ -x "${LAZYTRACK_BIN:-}" ]; then
        printf '%s\n' "$LAZYTRACK_BIN"
        return 0
    fi
    _lt=$(command -v lazytrack 2>/dev/null)
    if [ -n "$_lt" ] && [ -x "$_lt" ]; then
        printf '%s\n' "$_lt"
        return 0
    fi
    for _lt in "$HOME/.local/bin/lazytrack" "$HOME/.cargo/bin/lazytrack"; do
        if [ -x "$_lt" ]; then
            printf '%s\n' "$_lt"
            return 0
        fi
    done
    return 1
}
