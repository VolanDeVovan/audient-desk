#!/usr/bin/env bash
# Build audient-desk from source and install it for the current user.
#
#   curl -fsSL https://raw.githubusercontent.com/VolanDeVovan/audient-desk/main/install.sh | bash
#   curl -fsSL .../install.sh | bash -s -- --uninstall
#   ./install.sh [--uninstall]          # from a checkout
#
# Installs the binary, the desktop file and the icons into ~/.local; the
# systemd unit, the WirePlumber rule and the DMS bar plugin into ~/.config;
# the udev rule into /etc (through sudo, the only step that needs root).
# Then it starts the driver. Without Nix: the flake has its own modules.
#
# Outside a checkout it downloads the source: AUDIENT_DESK_REF picks the
# branch or tag (default: main), AUDIENT_DESK_ARCHIVE any other tar.gz.
set -euo pipefail

repo="VolanDeVovan/audient-desk"
ref="${AUDIENT_DESK_REF:-main}"
archive="${AUDIENT_DESK_ARCHIVE:-https://github.com/$repo/archive/$ref.tar.gz}"
prefix="$HOME/.local"
cfg="${XDG_CONFIG_HOME:-$HOME/.config}"
bin="$prefix/bin/audient-desk"
udev_rule=/etc/udev/rules.d/70-audient-desk.rules

say() { printf '\033[1m==> %s\033[0m\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

# A user unit and files in ~ belong to the user who logs in, not to root.
[ "$(id -u)" -ne 0 ] || die "run as your own user, not root; the script calls sudo for the udev rule"

uninstall() {
    say "stopping the driver"
    systemctl --user disable --now audient-desk 2>/dev/null || true
    # A driver that a client started runs outside the unit.
    "$bin" quit 2>/dev/null || true
    say "removing the files"
    rm -f "$bin" "$cfg/systemd/user/audient-desk.service" \
        "$prefix/share/applications/audient-desk.desktop" \
        "$prefix/share/icons/hicolor/scalable/apps/audient-desk.svg" \
        "$prefix/share/icons/hicolor/symbolic/apps/audient-desk-symbolic.svg" \
        "$prefix"/share/icons/hicolor/scalable/status/audient-desk-tray-*.svg \
        "$cfg/wireplumber/wireplumber.conf.d/50-audient-desk.conf" \
        "$cfg/pipewire/pipewire.conf.d/50-audient-desk.conf"
    rm -rf "$cfg/DankMaterialShell/plugins/audient-desk"
    systemctl --user daemon-reload 2>/dev/null || true
    if [ -e "$udev_rule" ]; then
        say "removing the udev rule (sudo)"
        sudo rm -f "$udev_rule" || echo "left in place: $udev_rule"
    fi
    echo "removed; restart PipeWire to drop the named nodes: systemctl --user restart pipewire"
    echo "left in place: $cfg/audient-desk (your saved state and presets)"
}

# The package names for what the build needs, by distribution.
packages_hint() {
    local id=""
    # shellcheck disable=SC1091
    [ -r /etc/os-release ] && id="$(. /etc/os-release; echo "${ID:-} ${ID_LIKE:-}")"
    case "$id" in
        *debian*|*ubuntu*) echo "sudo apt install build-essential curl pkg-config libclang-dev libasound2-dev libpipewire-0.3-dev libxkbcommon0" ;;
        *fedora*|*rhel*) echo "sudo dnf install gcc curl pkgconf clang-devel alsa-lib-devel pipewire-devel libxkbcommon" ;;
        *arch*) echo "sudo pacman -S --needed base-devel curl clang alsa-lib pipewire libxkbcommon" ;;
        *) echo "a C compiler, pkg-config, libclang, and the ALSA and PipeWire development headers" ;;
    esac
}

check_build_deps() {
    local missing=()
    have cc || missing+=("a C compiler")
    if have pkg-config; then
        pkg-config --exists alsa || missing+=("ALSA headers")
        pkg-config --exists libpipewire-0.3 || missing+=("PipeWire headers")
    else
        missing+=("pkg-config")
    fi
    if [ ${#missing[@]} -gt 0 ]; then
        local list
        list="$(printf ', %s' "${missing[@]}")"
        printf 'missing: %s\ninstall them with:\n  %s\n' "${list:2}" "$(packages_hint)" >&2
        exit 1
    fi
    if ! have cargo; then
        # rustup also reads rust-toolchain.toml and fetches the pinned version.
        [ -x "$HOME/.cargo/bin/cargo" ] || die "Rust is missing; install it from https://rustup.rs:
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh"
        export PATH="$HOME/.cargo/bin:$PATH"
    fi
    # A distribution's cargo ignores rust-toolchain.toml and may be too old.
    if ! have rustup; then
        local need want
        need="$(sed -n 's/^rust-version = "\(.*\)"/\1/p' "$1/Cargo.toml")"
        want="$(rustc --version | cut -d' ' -f2)"
        [ "$(printf '%s\n%s\n' "$need" "$want" | sort -V | head -n1)" = "$need" ] \
            || die "Rust $want is older than the $need this needs; install Rust from https://rustup.rs"
    fi
}

# The source: this checkout when the script runs from one, else a download.
source_dir() {
    local here
    here="$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")" 2>/dev/null && pwd || true)"
    if [ -n "$here" ] && [ -f "$here/Cargo.toml" ] && grep -q '^name = "audient-desk"' "$here/Cargo.toml"; then
        echo "$here"
        return
    fi
    have curl || die "curl is missing"
    have tar || die "tar is missing"
    # A cache, not /tmp: the build needs a few GB, and a rerun reuses it.
    local dir="${XDG_CACHE_HOME:-$HOME/.cache}/audient-desk/src"
    say "downloading $archive" >&2
    mkdir -p "$dir"
    find "$dir" -mindepth 1 -maxdepth 1 ! -name target -exec rm -rf {} +
    curl -fsSL "$archive" | tar -xz -C "$dir" --strip-components=1
    echo "$dir"
}

install_files() {
    local src="$1"
    install -Dm755 "$src/target/release/audient-desk" "$bin"
    sed "s|@bindir@|$prefix/bin|" "$src/assets/systemd/audient-desk.service" \
        | install -Dm644 /dev/stdin "$cfg/systemd/user/audient-desk.service"
    install -Dm644 "$src/assets/audient-desk.desktop" "$prefix/share/applications/audient-desk.desktop"
    local icons="$prefix/share/icons/hicolor"
    install -Dm644 "$src/assets/audient-desk.svg" "$icons/scalable/apps/audient-desk.svg"
    # The symbolic icon is the tray's normal one.
    install -Dm644 "$src/assets/tray-normal.svg" "$icons/symbolic/apps/audient-desk-symbolic.svg"
    for s in normal dim cut disconnected; do
        install -Dm644 "$src/assets/tray-$s.svg" "$icons/scalable/status/audient-desk-tray-$s.svg"
    done
    install -Dm644 "$src/assets/wireplumber/50-audient-desk.conf" "$cfg/wireplumber/wireplumber.conf.d/50-audient-desk.conf"
    for f in "$src"/assets/dms/audient-desk/*; do
        install -Dm644 "$f" "$cfg/DankMaterialShell/plugins/audient-desk/$(basename "$f")"
    done
}

install_all() {
    local src
    src="$(source_dir)"
    check_build_deps "$src"
    say "building (a few minutes the first time)"
    (cd "$src" && cargo build --release --locked)
    say "installing into $prefix and $cfg"
    # A running driver keeps the old binary open; it restarts below.
    install_files "$src"

    if [ "$("$bin" udev print)" != "$(cat "$udev_rule" 2>/dev/null)" ]; then
        say "installing the udev rule (sudo)"
        sudo "$bin" udev install || echo "skipped; later run: sudo $bin udev install"
    fi

    if systemctl --user show-environment >/dev/null 2>&1; then
        systemctl --user daemon-reload
        say "applying the Pro Audio profile: restarting WirePlumber (sound cuts for a moment)"
        systemctl --user restart wireplumber || echo "WirePlumber did not restart; restart it later: systemctl --user restart wireplumber"
        say "starting the driver"
        systemctl --user enable audient-desk
        systemctl --user restart audient-desk
    else
        echo "no user systemd session; start the driver later with: systemctl --user enable --now audient-desk"
    fi

    case ":$PATH:" in
        *":$prefix/bin:"*) ;;
        *) echo "note: $prefix/bin is not on your PATH; add it for the commands and the bar widget" ;;
    esac
    say "done: open the mixer from the tray, the app menu, or with: audient-desk mixer"
}

case "${1:-}" in
    "") install_all ;;
    --uninstall) uninstall ;;
    -h|--help) sed -n '2,14p' "$0" 2>/dev/null | sed 's/^# \{0,1\}//' ;;
    *) die "unknown option: $1 (use --uninstall or --help)" ;;
esac
