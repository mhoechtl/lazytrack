# Binary lookup shared by the plugin's scripts. POSIX sh; load it with `.`, then
# call lazytrack_find. Claude Code started from a desktop launcher or an IDE often
# lacks ~/.local/bin on PATH, so the usual install dirs are tried too.

# Prints the lazytrack binary path; returns 1 when none is found.
lazytrack_find() {
    if [ -f "${LAZYTRACK_BIN:-}" ] && [ -x "$LAZYTRACK_BIN" ]; then
        printf '%s\n' "$LAZYTRACK_BIN"
        return 0
    fi
    _lt=$(command -v lazytrack 2>/dev/null)
    if [ -n "$_lt" ] && [ -f "$_lt" ] && [ -x "$_lt" ]; then
        printf '%s\n' "$_lt"
        return 0
    fi
    for _lt in "$HOME/.local/bin/lazytrack" "$HOME/.cargo/bin/lazytrack" \
        /usr/local/bin/lazytrack /usr/bin/lazytrack; do
        if [ -f "$_lt" ] && [ -x "$_lt" ]; then
            printf '%s\n' "$_lt"
            return 0
        fi
    done
    return 1
}
