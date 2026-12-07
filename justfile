default:
    @just --list

# Everything a commit must pass.
check:
    cargo fmt --check
    cargo clippy --all-targets -- -D warnings
    cargo test -q

# Build and install for the current user, without Nix: the binary, the
# desktop file and the icons in ~/.local, the unit, the WirePlumber rule and
# the DMS bar plugin in the user's config directory. The udev rule needs
# root: `sudo audient-desk udev install`.
install:
    #!/usr/bin/env bash
    set -euo pipefail
    prefix="$HOME/.local"
    cfg="${XDG_CONFIG_HOME:-$HOME/.config}"
    cargo build --release --locked
    install -Dm755 target/release/audient-desk "$prefix/bin/audient-desk"
    sed "s|@bindir@|$prefix/bin|" assets/systemd/audient-desk.service \
        | install -Dm644 /dev/stdin "$cfg/systemd/user/audient-desk.service"
    install -Dm644 assets/audient-desk.desktop "$prefix/share/applications/audient-desk.desktop"
    icons="$prefix/share/icons/hicolor"
    install -Dm644 assets/audient-desk.svg "$icons/scalable/apps/audient-desk.svg"
    # The symbolic icon is the tray's normal one.
    install -Dm644 assets/tray-normal.svg "$icons/symbolic/apps/audient-desk-symbolic.svg"
    for s in normal dim cut disconnected; do
        install -Dm644 "assets/tray-$s.svg" "$icons/scalable/status/audient-desk-tray-$s.svg"
    done
    install -Dm644 assets/wireplumber/50-audient-desk.conf "$cfg/wireplumber/wireplumber.conf.d/50-audient-desk.conf"
    for f in assets/dms/audient-desk/*; do
        install -Dm644 "$f" "$cfg/DankMaterialShell/plugins/audient-desk/$(basename "$f")"
    done
    systemctl --user daemon-reload
    echo "installed in $prefix; start with: systemctl --user enable --now audient-desk"

# Remove what `install` put in place and what the driver wrote for PipeWire.
# The saved state and the udev rule stay: the last lines say where.
uninstall:
    #!/usr/bin/env bash
    set -euo pipefail
    prefix="$HOME/.local"
    cfg="${XDG_CONFIG_HOME:-$HOME/.config}"
    systemctl --user disable --now audient-desk 2>/dev/null || true
    # A driver that a client started runs outside the unit.
    "$prefix/bin/audient-desk" quit 2>/dev/null || true
    rm -f "$prefix/bin/audient-desk" "$cfg/systemd/user/audient-desk.service" \
        "$prefix/share/applications/audient-desk.desktop" \
        "$prefix/share/icons/hicolor/scalable/apps/audient-desk.svg" \
        "$prefix/share/icons/hicolor/symbolic/apps/audient-desk-symbolic.svg" \
        "$prefix"/share/icons/hicolor/scalable/status/audient-desk-tray-*.svg \
        "$cfg/wireplumber/wireplumber.conf.d/50-audient-desk.conf" \
        "$cfg/pipewire/pipewire.conf.d/50-audient-desk.conf"
    rm -rf "$cfg/DankMaterialShell/plugins/audient-desk"
    systemctl --user daemon-reload
    echo "removed; restart PipeWire to drop the named nodes: systemctl --user restart pipewire"
    echo "left in place: $cfg/audient-desk (your saved state and presets)"
    if [ -e /etc/udev/rules.d/70-audient-desk.rules ]; then
        echo "left in place: the udev rule; remove it with: sudo rm /etc/udev/rules.d/70-audient-desk.rules"
    fi
