#!/bin/sh
# Installs or updates Bunshn for the current user, without root, on x86_64 Linux:
#   curl -fsSL https://raw.githubusercontent.com/Bunshn/bunshn/main/scripts/install.sh | sh
# A given version: ... | sh -s -- --version 0.5.0      Remove it: ... | sh -s -- --uninstall
# Threads and settings (~/.local/share/bunshn) are never touched.

fail() {
    echo "bunshn install: $*" >&2
    exit 1
}

main() {
    set -eu
    version=${BUNSHN_VERSION:-}
    uninstall=
    while [ $# -gt 0 ]; do
        case $1 in
            --version) [ $# -gt 1 ] || fail '--version needs a number'; version=$2; shift ;;
            --uninstall) uninstall=1 ;;
            *) fail "unknown option $1" ;;
        esac
        shift
    done

    case ${XDG_DATA_HOME:-} in
        /*) share=$XDG_DATA_HOME ;;
        *) share=${HOME:?}/.local/share ;;
    esac
    app=$share/bunshn-app # not $share/bunshn: that is the data folder
    bin=${HOME:?}/.local/bin
    entry=$share/applications/bunshn.desktop
    icon=$share/icons/hicolor/256x256/apps/bunshn.png

    if [ -n "$uninstall" ]; then
        for p in bunshn-desktop bunshn-server; do
            if [ "$(readlink "$bin/$p" || :)" = "$app/$p" ]; then rm "${bin:?}/${p:?}"; fi
        done
        rm -f "${entry:?}" "${icon:?}"
        rm -rf "${app:?}"
        echo "Bunshn is removed. Your threads and settings stay in $share/bunshn."
        return
    fi

    [ "$(uname -s)" = Linux ] && [ "$(uname -m)" = x86_64 ] ||
        fail 'there is a build for x86_64 Linux only'
    for tool in curl tar sha256sum awk mktemp; do
        command -v "$tool" >/dev/null || fail "$tool is missing"
    done
    for p in bunshn-desktop bunshn-server; do
        if [ -e "$bin/$p" ] && [ ! -L "$bin/$p" ]; then fail "$bin/$p is a file of yours; move it away first"; fi
    done

    api=https://api.github.com/repos/Bunshn/bunshn/releases
    if [ -n "$version" ]; then url=$api/tags/v${version#v}; else url=$api/latest; fi
    mkdir -p "$share"
    # Beside the target, so that the last step is a rename.
    temp=$(mktemp -d "$share/.bunshn-install.XXXXXX")
    trap 'rm -rf "${temp:?}"' EXIT
    trap 'exit 1' HUP INT TERM

    json=$(curl -fsSL "$url") || fail "no release found at $url"
    # One field a line. The quotes in the release notes are escaped, so they match nothing.
    fields=$(printf '%s\n' "$json" | tr ',{}' '\n\n\n')
    tag=$(printf '%s\n' "$fields" | awk -F'"' '/^[ \t]*"tag_name"[ \t]*:/ { print $4; exit }')
    [ -n "$tag" ] || fail "no release found at $url"
    dir=bunshn-${tag#v}-linux-x86_64
    name=$dir.tar.gz
    # "found" and the digest of the asset of that name; its "name" comes before its "digest".
    asset=$(printf '%s\n' "$fields" | awk -F'"' -v want="$name" '
        /^[ \t]*"name"[ \t]*:/ { here = ($4 == want); if (here) print "found" }
        here && /^[ \t]*"digest"[ \t]*:/ { print $4; exit }')
    [ -n "$asset" ] || fail "release $tag has no $name"
    digest=$(printf '%s\n' "$asset" | awk '/^sha256:/ { print substr($0, 8) }')
    [ ${#digest} -eq 64 ] || fail "GitHub gives no SHA-256 for $name, so it cannot be checked"

    echo "Downloading $name"
    curl -fsSL -o "$temp/$name" "https://github.com/Bunshn/bunshn/releases/download/$tag/$name" ||
        fail 'the download failed'
    got=$(sha256sum "$temp/$name")
    [ "${got%% *}" = "$digest" ] || fail "$name does not match its SHA-256: the download is damaged or changed"
    tar -xzf "$temp/$name" -C "$temp"
    for f in bunshn-desktop bunshn-server bunshn.desktop bunshn.png; do
        [ -f "$temp/$dir/$f" ] || fail "$name has no $f: it is too old for this script"
    done

    if [ -e "$app" ] || [ -L "$app" ]; then
        [ -f "$app/bunshn-desktop" ] || fail "$app is not a Bunshn install; move it away first"
        mv "$app" "$temp/old"
    fi
    if ! mv "$temp/$dir" "$app"; then
        [ ! -d "$temp/old" ] || mv "$temp/old" "$app"
        fail "could not write $app"
    fi

    mkdir -p "$bin" "${entry%/*}" "${icon%/*}"
    ln -sf "$app/bunshn-desktop" "$bin/bunshn-desktop"
    ln -sf "$app/bunshn-server" "$bin/bunshn-server"
    cp "$app/bunshn.png" "$icon"
    # The full path: a menu may not have ~/.local/bin in its PATH.
    { grep -v '^Exec=' "$app/bunshn.desktop"; printf 'Exec="%s"\n' "$app/bunshn-desktop"; } >"$entry"

    echo "Bunshn ${tag#v} is installed. Start it from your menu or with $bin/bunshn-desktop."
    echo 'If it is running now, quit it and start it again.'
    case :$PATH: in
        *:"$bin":*) ;;
        *) echo "$bin is not in your PATH." ;;
    esac
}

# Called on the last line, so that a download that was cut off runs nothing.
main "$@"
