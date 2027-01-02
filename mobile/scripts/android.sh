#!/bin/sh
# Build the Android app: the Rust core for each ABI, its Kotlin bindings and licences, then the APK.
# Needs ANDROID_HOME, ANDROID_NDK_HOME and JAVA_HOME (17); see the README.
# Output: android/app/build/outputs/apk/debug/app-<abi>-debug.apk (pass "release" for a release APK).
set -e
cd "$(dirname "$0")/.."
# The repo's root: the core builds crates/ there.
repo=$(cd .. && { pwd -W 2>/dev/null || pwd; })
: "${ANDROID_NDK_HOME:?set ANDROID_NDK_HOME to an NDK folder}"
EXT=
case "$(uname -s)" in
MINGW* | MSYS*) HOST=windows-x86_64 EXT=.cmd LIB=bunshn_mobile_core.dll ;;
Darwin) HOST=darwin-x86_64 LIB=libbunshn_mobile_core.dylib ;;
*) HOST=linux-x86_64 LIB=libbunshn_mobile_core.so ;;
esac
BIN="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/$HOST/bin"
SRC=android/app/src/main

# Where Cargo puts its output (.cargo/config.toml, CARGO_TARGET_DIR).
out=$(cargo metadata --format-version=1 --no-deps | sed 's/.*"target_directory":"\([^"]*\)".*/\1/' | tr '\\' / | tr -s /)

# The bindings are read from a host build of the library.
cargo build -p bunshn-mobile-core
cargo run -q -p uniffi-bindgen -- generate --library "$out/debug/$LIB" \
    --language kotlin --no-format --out-dir "$SRC/java"

# The licences of the crates in it, which the app shows in its settings.
cargo run -q -p notices -- "$SRC/assets/licences"

# Panics and logs name source files. The app must not carry the user folder of who built it.
# The crates beside this folder are built by their full path, so the repo's is taken out too.
home=$(cygpath -w "$HOME" 2>/dev/null || echo "$HOME")
repo=$(cygpath -w "$repo" 2>/dev/null || echo "$repo")
# The last match wins, so the repo goes last: it may be inside the user folder.
flags=$(printf -- '--remap-path-prefix=%s=~\037--remap-path-prefix=%s=bunshn' "$home" "$repo")

# Rust target and the Android ABI folder it goes in. arm64 is phones, x86_64 the emulator.
for pair in ${ABIS:-aarch64-linux-android:arm64-v8a x86_64-linux-android:x86_64}; do
    rustup target add "${pair%:*}"
    target=${pair%:*} abi=${pair#*:}
    t=$(echo "$target" | tr - _)
    export "CC_$t=$BIN/${target}26-clang$EXT" "AR_$t=$BIN/llvm-ar"
    export "CARGO_TARGET_$(echo "$t" | tr a-z A-Z)_LINKER=$BIN/${target}26-clang$EXT"
    CARGO_ENCODED_RUSTFLAGS="$flags" \
        cargo build -p bunshn-mobile-core --release --target "$target"
    lib=$out/$target/release/libbunshn_mobile_core.so
    ! grep -qF -e "$home" -e "$repo" "$lib" || { echo "$lib names $home or $repo" >&2; exit 1; }
    mkdir -p "$SRC/jniLibs/$abi"
    cp "$lib" "$SRC/jniLibs/$abi/"
done

cd android
if [ "$1" = release ]; then ./gradlew assembleRelease; else ./gradlew assembleDebug; fi
