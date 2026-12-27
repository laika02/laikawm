#!/bin/sh
# Builds and installs laikawm on Arch Linux and distributions based on it.
#
#   ./install.sh               check, build, install; asks before it changes anything
#   ./install.sh --check       only say what is missing
#   ./install.sh --uninstall   remove what it installed; your configuration stays
#
#   --yes            do not ask
#   --prefix DIR     instead of /usr/local
#
# Run it as yourself: only packages and the copying of files need sudo.
#
# For packages: DESTDIR=DIR ./install.sh --prefix /usr builds, puts all files below
# DIR, and does nothing else.
set -eu
cd -- "$(dirname -- "$0")"

prefix=/usr/local
action=install
ask=1
destdir=${DESTDIR:-}
target=${CARGO_TARGET_DIR:-target}/release

# Each on a line of its own, as pacman names them.
needed='gcc
libdisplay-info
libdrm
libinput
libxkbcommon
mesa
pkgconf
seatd
wayland'
session_needed='alacritty
ttf-dejavu'
useful='xwayland-satellite: for X11 programs, such as Steam
xdg-desktop-portal-wlr: for screen sharing
xdg-desktop-portal-gtk: for file dialogs of some programs
gtklock: a screen lock; others work, too'
oldest_rust=95 # 1.95

say() { printf '%s\n' "$*"; }
fail() {
    printf 'install.sh: %s\n' "$*" >&2
    exit 1
}
usage() { sed -n '2,/^set -eu/{/^#/s/^# \{0,1\}//p;}' install.sh; }

agreed() {
    [ "$ask" = 1 ] || return 0
    [ -t 0 ] || fail "nobody to ask; use --yes"
    printf '%s [y/N] ' "$1"
    read -r answer || return 1
    case $answer in [yY] | [yY][eE][sS]) return 0 ;; esac
    return 1
}

as_root() {
    if [ -n "$destdir" ]; then
        "$@"
    else
        sudo "$@"
    fi
}

# Mode, source and destination of every file.
files() {
    cat <<END
755 $target/laikawm $prefix/bin/laikawm
755 $target/laikactl $prefix/bin/laikactl
755 dist/laikawm-session $prefix/bin/laikawm-session
644 dist/laikawm.desktop /usr/share/wayland-sessions/laikawm.desktop
644 dist/laikawm-portals.conf /usr/share/xdg-desktop-portal/laikawm-portals.conf
644 config/default.kdl $prefix/share/doc/laikawm/config.kdl
644 LICENSE $prefix/share/licenses/laikawm/LICENSE
644 crates/laikawm/assets/JetBrainsMono-OFL.txt $prefix/share/licenses/laikawm/JetBrainsMono-OFL.txt
END
}

rust_is_new_enough() {
    command -v cargo >/dev/null || return 1
    version=$(cargo --version | cut -d' ' -f2)
    major=${version%%.*}
    minor=${version#*.}
    minor=${minor%%.*}
    [ "$major" -gt 1 ] || [ "$minor" -ge "$oldest_rust" ]
}

# Leaves the packages to install in $missing.
check() {
    packages=$needed
    if [ -z "$destdir" ]; then
        packages="$packages $session_needed"
    fi
    # pacman names those that are missing, and fails if there are any.
    missing=$(pacman -T $packages) || :
    if command -v cargo >/dev/null; then
        rust_is_new_enough || fail "$(cargo --version) is too old: 1.$oldest_rust or later is needed"
    else
        missing="$missing rust"
    fi
    missing=$(printf '%s ' $missing)
    missing=${missing% }
    if [ -n "$missing" ]; then
        say "Missing: $missing"
    else
        say "Everything needed is installed."
    fi
    [ -z "$destdir" ] || return 0

    say "$useful" | while IFS= read -r line; do
        [ -z "$(pacman -T "${line%%:*}")" ] || say "Optional, not installed: $line"
    done
    if ! [ -e /run/systemd/seats ] && ! [ -S /run/seatd.sock ]; then
        say "Warning: neither systemd-logind, elogind nor seatd seems to run. laikawm needs one of"
        say "them for the display and input devices."
    fi
}

install_all() {
    [ "$(id -u)" != 0 ] || [ -n "$destdir" ] || fail "run it as yourself; it uses sudo where needed"
    check
    if [ -n "$missing" ]; then
        [ -z "$destdir" ] || exit 1
        # Without -y, pacman never upgrades a part of the system only.
        agreed "Install them with: sudo pacman -S --needed $missing" || exit 1
        sudo pacman -S --needed $missing
    fi

    say "Building. The first time takes a few minutes, and downloads the libraries it uses."
    cargo build --release --locked

    if [ -z "$destdir" ]; then
        say "To be installed:"
        files | while read -r _ _ to; do
            if [ -e "$to" ]; then say "  $to (replaced)"; else say "  $to"; fi
        done
        agreed "Go on, with sudo?" || exit 1
    fi
    # Not read from a pipe, which would hide failures and take sudo's input.
    files >"$target/files.txt"
    while read -r mode from to <&3; do
        as_root install -Dm"$mode" "$from" "$destdir$to"
    done 3<"$target/files.txt"
    # Login managers may not look for programs in every prefix.
    as_root sed -i "s|^Exec=.*|Exec=$prefix/bin/laikawm-session|" \
        "$destdir/usr/share/wayland-sessions/laikawm.desktop"
    [ -z "$destdir" ] || return 0

    config=${XDG_CONFIG_HOME:-$HOME/.config}/laikawm/config.kdl
    if [ -e "$config" ] || [ -L "$config" ]; then
        say "Your configuration stays as it is: $config"
        "$prefix/bin/laikactl" config validate "$config" || say "It has mistakes; see above."
    else
        mkdir -p "$(dirname -- "$config")"
        "$prefix/bin/laikactl" config default >"$config"
        say "Your configuration, to be edited as you like: $config"
    fi
    say ""
    say "Done. For a first try, log in on a text console (Ctrl+Alt+F3) and run"
    say "    $prefix/bin/laikawm-session --try 60"
    say "It ends by itself after a minute. Super+Enter opens a terminal, Super+Shift+E quits."
    say "Later, choose laikawm in your login manager. docs/SESSION.md has more."
}

uninstall() {
    [ -z "$destdir" ] || fail "--uninstall is not for DESTDIR"
    present=$(files | while read -r _ _ to; do [ ! -e "$to" ] || say "$to"; done)
    [ -n "$present" ] || fail "nothing of it is installed in $prefix"
    # Files of a package are pacman's business.
    if owner=$(pacman -Qqo $present 2>/dev/null) && [ -n "$owner" ]; then
        fail "installed by a package: sudo pacman -Rs $(say "$owner" | sort -u | tr '\n' ' ')"
    fi
    say "To be removed:"
    say "$present" | sed 's/^/  /'
    agreed "Go on, with sudo?" || exit 1
    sudo rm -f -- $present
    sudo rmdir --ignore-fail-on-non-empty -- "$prefix/share/doc/laikawm" "$prefix/share/licenses/laikawm" 2>/dev/null || :
    say "Done. Your configuration and logs stay: ~/.config/laikawm, ~/.local/state/laikawm"
}

while [ $# -gt 0 ]; do
    case $1 in
        --check) action=check ;;
        --uninstall) action=uninstall ;;
        --yes) ask=0 ;;
        --prefix)
            prefix=${2:?--prefix needs a directory}
            shift
            ;;
        -h | --help) usage && exit ;;
        *) fail "unknown option: $1 (see --help)" ;;
    esac
    shift
done
case $prefix in
    *[[:space:]\|\&\\]*) fail "strange prefix: $prefix" ;;
    /*) prefix=${prefix%/} ;;
    *) fail "the prefix must begin with /" ;;
esac
command -v pacman >/dev/null || fail "no pacman here. See the README for what to install and how to build by hand."

case $action in
    check) check ;;
    install) install_all ;;
    uninstall) uninstall ;;
esac
