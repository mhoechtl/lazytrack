#!/bin/sh
# lazytrack installer: curl -fsSL <release>/install.sh | sh
#
# Downloads the release tarball for this machine, checks it against SHA256SUMS and
# installs ~/.local/bin/lazytrack. No sudo. Re-running upgrades in place. Never touches
# the database or the config.
#
# LAZYTRACK_BASE_URL overrides where the release files come from (any URL curl or
# wget can fetch, file:// included). LAZYTRACK_TTY overrides the terminal the questions
# are read from (tests).
#
# Flags (curl ... | sh -s -- --watcher --claude-hook): --watcher / --no-watcher and
# --claude-hook / --no-claude-hook decide that part without asking.
#
# Everything is inside main, so a download cut short runs nothing.

set -eu

main() {
    parse_args "$@"
    base=${LAZYTRACK_BASE_URL:-https://github.com/mhoechtl/lazytrack/releases/latest/download}
    bindir="$HOME/.local/bin"
    dest="$bindir/lazytrack"

    [ -d "$dest" ] && die "$dest is a directory; move it away and run this installer again"
    [ "$(uname -s)" = Linux ] || die "only Linux is supported, this is $(uname -s)"
    machine=$(uname -m)
    case "$machine" in
        x86_64 | amd64) arch=x86_64 ;;
        aarch64 | arm64) arch=aarch64 ;;
        *) die "no prebuilt binary for $machine; build from source, see the README" ;;
    esac
    tarball="lazytrack-$arch-unknown-linux-musl.tar.gz"

    need tar
    if command -v curl >/dev/null 2>&1; then
        fetch() { curl -fsSL -o "$2" "$1"; }
    elif command -v wget >/dev/null 2>&1; then
        fetch() { wget -q -O "$2" "$1"; }
    else
        die "needs curl or wget"
    fi
    if command -v sha256sum >/dev/null 2>&1; then
        sha() { sha256sum "$1"; }
    elif command -v shasum >/dev/null 2>&1; then
        sha() { shasum -a 256 "$1"; }
    else
        die "needs sha256sum or shasum"
    fi

    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    trap 'exit 1' HUP INT TERM
    fetch "$base/$tarball" "$tmp/$tarball" || die "download failed: $base/$tarball"
    fetch "$base/SHA256SUMS" "$tmp/SHA256SUMS" || die "download failed: $base/SHA256SUMS"

    want=$(awk -v f="$tarball" '$2 == f || $2 == "*" f { print $1 }' "$tmp/SHA256SUMS")
    got=$(sha "$tmp/$tarball" | awk '{ print $1 }')
    [ -n "$want" ] && [ "$want" = "$got" ] ||
        die "checksum mismatch for $tarball, nothing installed"

    tar -xzf "$tmp/$tarball" -C "$tmp" lazytrack || die "cannot unpack $tarball"

    first=yes
    [ -e "$dest" ] && first=no
    mkdir -p "$bindir"
    chmod 755 "$tmp/lazytrack"
    new="$bindir/.lazytrack.new.$$"
    trap 'rm -rf "$tmp" "$new"' EXIT
    cp "$tmp/lazytrack" "$new"
    mv -f "$new" "$dest"
    echo "installed $("$dest" --version 2>/dev/null || echo lazytrack) to $dest"
    restart_watcher

    if [ "$first" = yes ]; then alias_lt; fi
    ask_setup
    other_copies

    case ":${PATH:-}:" in
        *":$bindir:"*) ;;
        *) echo "$bindir is not on your PATH; add it in your shell profile to run lazytrack" ;;
    esac
}

# Each of the two setups is `ask` (decide on a first install), `yes` or `no`.
parse_args() {
    want_watcher=ask
    want_claude=ask
    for arg in "$@"; do
        case "$arg" in
            --watcher) want_watcher=yes ;;
            --no-watcher) want_watcher=no ;;
            --claude-hook) want_claude=yes ;;
            --no-claude-hook) want_claude=no ;;
            *) die "unknown option $arg (known: --watcher --no-watcher --claude-hook --no-claude-hook)" ;;
        esac
    done
}

# Sets up automatic tracking: the Hyprland watcher and the Claude Code hook. A flag
# decides its part on any run. Parts still undecided are asked about once, on a first
# install only, on the terminal, default yes. Without a terminal they are left alone
# and one line names the flags. Each setup prints its own line and skips itself when
# its tool is absent; a failure never fails the install.
ask_setup() {
    if [ "$first" = yes ] && { [ "$want_watcher" = ask ] || [ "$want_claude" = ask ]; }; then
        tty=${LAZYTRACK_TTY:-/dev/tty}
        if (: <"$tty") 2>/dev/null; then
            printf 'Set up automatic tracking: Hyprland window watcher and Claude Code hook? [Y/n] ' >&2
            answer=
            read -r answer <"$tty" || true
            case "$answer" in
                "" | y | Y | yes | Yes | YES) choice=yes ;;
                *) choice=no ;;
            esac
            [ "$want_watcher" = ask ] && want_watcher=$choice
            [ "$want_claude" = ask ] && want_claude=$choice
        else
            echo "no terminal to ask on: nothing set up for the undecided parts; re-run with --watcher and/or --claude-hook (or --no-watcher --no-claude-hook to silence this)"
        fi
    fi
    if [ "$want_watcher" = yes ]; then "$dest" setup watcher || true; fi
    if [ "$want_claude" = yes ]; then "$dest" setup claude || true; fi
}

# A running watcher keeps the old binary until restarted. try-restart does nothing when
# the unit is not running. Output discarded.
restart_watcher() {
    command -v systemctl >/dev/null 2>&1 || return 0
    systemctl --user try-restart lazytrack-watch.service >/dev/null 2>&1 || true
}

# Offers the short command `lt` (a symlink) on a first install. Asked once, on the
# terminal, default yes. Skipped without a terminal. An existing `lt` that is not ours
# is never touched.
alias_lt() {
    link="$bindir/lt"
    if [ -e "$link" ] || [ -L "$link" ]; then
        [ "$(readlink "$link" 2>/dev/null)" = lazytrack ] && return 0
        echo "lt already exists at $link, left alone"
        echo "to use lt for lazytrack, remove it and run: ln -s lazytrack $link"
        return 0
    fi
    other=$(command -v lt 2>/dev/null || true)
    if [ -n "$other" ]; then
        echo "lt already exists at $other, left alone"
        echo "to use lt for lazytrack, remove it and run: ln -s lazytrack $link"
        return 0
    fi
    tty=${LAZYTRACK_TTY:-/dev/tty}
    (: <"$tty") 2>/dev/null || return 0
    printf 'Also install the short command lt? [Y/n] ' >&2
    answer=
    read -r answer <"$tty" || true
    case "$answer" in
        "" | y | Y | yes | Yes | YES) ;;
        *) return 0 ;;
    esac
    ln -s lazytrack "$link"
    echo "installed lt -> lazytrack"
}

# Two copies at once means the wrong one runs silently (an old cargo build first on
# PATH, a launcher-started Claude Code finding another). Names each other copy, with
# its version and the command that removes it. Never asks, never removes anything.
other_copies() {
    first_on_path=$(command -v lazytrack 2>/dev/null || true)
    case "$first_on_path" in
        /*) ;;
        *) first_on_path= ;;
    esac
    if [ -n "$first_on_path" ] && ! same_file "$first_on_path" "$dest"; then
        echo "$first_on_path ($(version_of "$first_on_path")) runs first on your PATH, not $dest; $(removal "$first_on_path")"
    fi
    for copy in "$HOME/.cargo/bin/lazytrack" /usr/local/bin/lazytrack /usr/bin/lazytrack; do
        [ -f "$copy" ] && [ -x "$copy" ] || continue
        same_file "$copy" "$dest" && continue
        [ -n "$first_on_path" ] && same_file "$copy" "$first_on_path" && continue
        echo "another copy: $copy ($(version_of "$copy")); $(removal "$copy")"
    done
}

same_file() {
    # Text only: POSIX test has no -ef. Both sides are paths this script builds or
    # `command -v` returns, so a symlinked bin dir is the only miss (one extra line).
    [ "$1" = "$2" ]
}

version_of() {
    "$1" --version 2>/dev/null | head -n 1 || true
}

# The one command that removes (or upgrades) a copy, by where it lives.
removal() {
    case "$1" in
        "$HOME"/.cargo/bin/*) echo "remove it with: cargo uninstall lazytrack" ;;
        /usr/bin/*) echo "upgrade or remove it with your package manager" ;;
        *) echo "remove it with: rm $1" ;;
    esac
}

need() {
    command -v "$1" >/dev/null 2>&1 || die "needs $1"
}

die() {
    echo "lazytrack install: $*" >&2
    exit 1
}

main "$@"
