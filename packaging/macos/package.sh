#!/bin/sh
# Makes the macOS download from a prepared folder (the three programs and licences/), on a Mac:
#   sh packaging/macos/package.sh bunshn-X.Y.Z-macos-aarch64 X.Y.Z
# Writes <dir>.zip beside the folder, with Bunshn.app in it.
# The signature is ad hoc: it has no name, and shows only that nothing was changed since. Apple
# Silicon starts no program without one; macOS asks before it opens such a download.
set -eu
dir=${1%/}
version=$2
here=$(cd "$(dirname "$0")" && pwd)
# As MACOSX_DEPLOYMENT_TARGET of the build: the oldest that GPUI builds for.
oldest=12.0

for p in bunshn-desktop bunshn-server bunshn-updater; do
    vtool -show-build "$dir/$p" | grep -qx " *minos $oldest" || {
        echo "$p is not built for macOS $oldest" >&2
        exit 1
    }
done

root=$(mktemp -d)
trap 'rm -rf "${root:?}"' EXIT
umask 022
app=$root/Bunshn.app
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
# The desktop looks for the other two beside itself.
install -m 755 "$dir/bunshn-desktop" "$dir/bunshn-server" "$dir/bunshn-updater" "$app/Contents/MacOS/"
cp -R "$dir/licences" "$app/Contents/Resources/licences"
cp "$here/../../crates/bunshn-desktop/assets/icon/bunshn.icns" "$app/Contents/Resources/"
# macOS takes numbers only.
sed -e "s/@VERSION@/${version%%-*}/" -e "s/@OLDEST@/$oldest/" "$here/Info.plist" > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"

# What is inside first: the signature of the app covers it.
for p in server updater; do
    codesign --force --sign - --identifier "dev.bunshn.$p" "$app/Contents/MacOS/bunshn-$p"
done
codesign --force --sign - "$app"
codesign --verify --deep --strict --verbose=2 "$app"
ditto -c -k --keepParent "$app" "$dir.zip"
