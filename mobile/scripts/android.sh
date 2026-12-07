#!/bin/sh
# Build the Android APK (aarch64, release). Setup is in the README.
# Output: target/makepad-android-apk/bunshn-mobile/apk/bunshn.apk
set -e
cd "$(dirname "$0")/.."
SDK="${MAKEPAD_ANDROID_SDK:-$HOME/.makepad/android_33_sdk}"
case "$(uname -s)" in MINGW* | MSYS*) SDK="$(cygpath -m "$SDK")" ;; esac
OUT=target/aarch64-linux-android/release

build() {
    cargo makepad android --sdk-path="$SDK" --package-name=dev.bunshn.mobile \
        --app-label=Bunshn build -p bunshn-mobile --release
}

# cargo-makepad looks for Makepad's resource `.path` files beside the library, but newer
# Cargo writes them to `build/`. The first run then stops at packaging; copy them and rerun.
build || {
    cp "$OUT"/build/*.path "$OUT"/
    build
}
