#!/bin/sh
# CI's Linux lint and tests, and the phone app's checks; scripts/check.ps1 runs it in WSL on a clean
# copy of the last commit. It installs nothing: without the libraries of scripts/linux-deps.sh the
# desktop is linted but its tests are left to CI.
set -e
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_DIR="${BUNSHN_LINUX_TARGET:-$HOME/.cache/bunshn-check/target}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-8}"
# A linker that a user's cargo config names may be gone.
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=gcc CC=gcc CXX=g++

skip=
if ! pkg-config --exists xkbcommon-x11 x11-xcb fontconfig 2>/dev/null; then
    export RUST_FONTCONFIG_DLOPEN=on
    skip="--exclude bunshn-desktop"
    echo "Linux libraries are missing: the desktop's tests are left to CI."
fi
nice cargo clippy --workspace --all-targets --locked -- -D warnings
# shellcheck disable=SC2086
nice cargo test --workspace $skip --locked --no-fail-fast
cd mobile
# Its own cargo config sends its build to the repository's target/.
nice cargo fmt --all --check
nice cargo clippy --workspace --all-targets --locked -- -D warnings
nice cargo test --workspace --locked
