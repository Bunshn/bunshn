#!/bin/sh
# Makes the Linux downloads from a prepared release folder (the two programs and licences/):
#   sh packaging/linux/package.sh bunshn-X.Y.Z-linux-x86_64 X.Y.Z
# Writes <dir>.tar.gz and <dir>.deb beside the folder. Needs tar and dpkg-deb.
set -eu
dir=${1%/}
version=$2
here=$(cd "$(dirname "$0")" && pwd)
icon=$here/../../crates/bunshn-desktop/assets/icon/bunshn-256.png

# install.sh takes the menu entry and the icon from the archive.
cp "$here/bunshn.desktop" "$dir/bunshn.desktop"
cp "$icon" "$dir/bunshn.png"
chmod 755 "$dir/bunshn-desktop" "$dir/bunshn-server"
# A zip would lose the right to run.
tar -C "$(dirname "$dir")" --owner=0 --group=0 -czf "$dir.tar.gz" "$(basename "$dir")"

root=$(mktemp -d)
trap 'rm -rf "${root:?}"' EXIT
umask 022
mkdir -p "$root/DEBIAN" "$root/usr/bin" "$root/usr/lib/bunshn" "$root/usr/share/applications" \
    "$root/usr/share/icons/hicolor/256x256/apps" "$root/usr/share/doc/bunshn"
install -m 755 "$dir/bunshn-desktop" "$dir/bunshn-server" "$root/usr/lib/bunshn/"
# The desktop looks for the server beside /proc/self/exe, which is past these links.
ln -s ../lib/bunshn/bunshn-desktop ../lib/bunshn/bunshn-server "$root/usr/bin/"
install -m 644 "$here/bunshn.desktop" "$root/usr/share/applications/bunshn.desktop"
install -m 644 "$icon" "$root/usr/share/icons/hicolor/256x256/apps/bunshn.png"
install -m 644 "$dir"/licences/* "$root/usr/share/doc/bunshn/"
chmod 755 "$root"
# `~` sorts before the release: 0.5.0~dev.1 < 0.5.0.
debversion=$(printf '%s' "$version" | sed 's/-/~/')
size=$(du -sk "$root/usr" | cut -f1)
# What the programs link (objdump -p: NEEDED) and what the desktop loads at run time (Vulkan,
# Wayland; EGL only as the fallback without Vulkan). Check again when gpui changes.
cat > "$root/DEBIAN/control" <<CONTROL
Package: bunshn
Version: $debversion
Architecture: amd64
Maintainer: Bunshn <https://github.com/Bunshn/bunshn>
Installed-Size: $size
Depends: libc6 (>= 2.35), libgcc-s1, libstdc++6, libxcb1, libxkbcommon0, libxkbcommon-x11-0, libvulkan1, libwayland-client0
Recommends: git, mesa-vulkan-drivers | vulkan-icd, libwayland-egl1, libegl1, pulseaudio-utils
Section: devel
Priority: optional
Homepage: https://github.com/Bunshn/bunshn
Description: Native client and server for coding agents
 Runs Claude Code, Codex, OpenCode, Grok and Antigravity from one desktop window.
CONTROL
dpkg-deb --root-owner-group --build "$root" "$dir.deb"
