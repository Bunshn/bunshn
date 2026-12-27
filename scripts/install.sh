#!/bin/sh
# Installs or updates Bunshn for the current user, without root:
#   curl -fsSL https://raw.githubusercontent.com/Bunshn/bunshn/main/scripts/install.sh | sh
# Linux (x86_64): ~/.local/share/bunshn-app. macOS (Apple Silicon): ~/Applications/Bunshn.app, which
# has only test builds yet (--dev).
# With options: ... | sh -s -- --dev               the newest test build
#               ... | sh -s -- --version 0.5.0     that version, also if a newer one is installed
#               ... | sh -s -- --uninstall
# It installs only what Bunshn's release key has signed, and stops if Bunshn runs. Threads and
# settings are never touched.

say() { printf '%s%s%s\n' "$1" "$2" "$plain"; }

fail() {
    say "$red" "$*" >&2
    [ -n "${changed:-}" ] || say "$red" 'Nothing was changed.' >&2
    exit 1
}

# get URL FILE [MOST_BYTES]. Only by the protocol of the address below, also after a redirect.
get() {
    curl -q -fsSL --globoff --proto "=${api%%:*}" --connect-timeout 20 --speed-limit 500 --speed-time 60 \
        --max-filesize "${3:-4194304}" -o "$2" "$1"
}

is_version() {
    case $1 in *[!0-9a-z.-]*) return 1 ;; esac
    printf '%s\n' "$1" | grep -Eqx '[0-9]{1,6}\.[0-9]{1,6}\.[0-9]{1,6}(-dev\.[0-9]{1,9})?'
}

# Whether version $1 is newer than $2: 0.5.0-dev.9 < 0.5.0-dev.10 < 0.5.0.
newer() {
    printf '%s\n%s\n' "$1" "$2" | awk -F'[.-]' '
        { r[NR] = sprintf("v%06d%06d%06d%09d", $1, $2, $3, NF > 3 ? $5 : 999999999) }
        END { exit !(r[1] > r[2]) }'
}

# The version a program says it is. Not our input: that is this script.
said() { "$1" --version </dev/null 2>/dev/null | awk '{ v = $NF } END { print v }'; }

# Whether a program from the install folder runs, or on macOS the updater, which runs outside the app
# while it replaces that.
running() {
    if [ "$system" = macos ] && ps -axwwo comm= | grep -qF -e "$data-app/"; then return 0; fi
    [ -d "$app" ] || return 1
    real=$(cd "$app" && pwd -P)
    if [ "$system" = macos ]; then
        ps -axwwo comm= | grep -qF -e "$app/" -e "$real/"
    else
        # shellcheck disable=SC2010
        ls -l /proc/[0-9]*/exe 2>/dev/null | grep -qF -e "-> $real/"
    fi
}

stop_if_running() {
    if running; then fail 'Bunshn is running, maybe with agents at work. Quit it, then run this line again.'; fi
}

# How to install packages here: their names on Debian, and on Fedora.
how() {
    if command -v apt-get >/dev/null; then echo "Install it with: sudo apt install $1"
    elif command -v dnf >/dev/null; then echo "Install it with: sudo dnf install $2"
    else echo "The package on Debian is $1; your system may call it something else."; fi
}

# What the window needs and this system lacks, one a line.
missing_libraries() {
    ldd "$1" 2>/dev/null | awk '$2 == "=>" && $3 == "not" { print $1 }' | sort -u
    # Loaded only when the window opens, so ldd does not know it.
    case $(PATH=$PATH:/usr/sbin:/sbin ldconfig -p 2>/dev/null || :) in
        '' | *libvulkan.so.1*) ;;
        *) echo libvulkan.so.1 ;;
    esac
}

main() {
    set -eu
    # scripts/install.test.mjs changes the next two lines, in a copy. The keys are those of
    # crates/bunshn-update/update-keys.txt, as OpenSSH writes them, one a line.
    api=https://api.github.com/repos/Bunshn/bunshn/releases files=https://github.com/Bunshn/bunshn/releases/download
    keys='ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFsTy9jAp8m8yViSQb0KJnbEuLSHP/bP0xv2DCHuDk7o'
    page=https://github.com/Bunshn/bunshn/releases

    red='' green='' yellow='' plain=''
    if [ -t 1 ] && [ -t 2 ]; then
        esc=$(printf '\033')
        red="${esc}[31m" green="${esc}[32m" yellow="${esc}[33m" plain="${esc}[0m"
    fi

    version='' dev='' uninstall=''
    while [ $# -gt 0 ]; do
        case $1 in
            --version) [ $# -gt 1 ] || fail '--version needs a number'; version=${2#v}; shift ;;
            --dev) dev=1 ;;
            --uninstall) uninstall=1 ;;
            *) fail "Unknown option $1" ;;
        esac
        shift
    done
    [ -z "$version" ] || is_version "$version" || fail "$version is not a version, such as 0.5.0 or 0.5.0-dev.20"
    [ -z "$version" ] || [ -z "$dev" ] || fail 'Use --dev or --version, not both'

    case $(uname -s) in
        Linux)
            system=linux
            [ "$(uname -m)" = x86_64 ] || fail 'Bunshn for Linux needs a 64-bit Intel or AMD processor (x86_64).'
            case ${XDG_DATA_HOME:-} in
                /*) share=$XDG_DATA_HOME ;;
                *) share=${HOME:?}/.local/share ;;
            esac
            app=$share/bunshn-app # not $share/bunshn: that is the data folder
            inside=
            data=$share/bunshn
            bin=${HOME:?}/.local/bin
            entry=$share/applications/bunshn.desktop
            icon=$share/icons/hicolor/256x256/apps/bunshn.png
            ;;
        Darwin)
            system=macos
            # Asked of the hardware: a Terminal under Rosetta says x86_64.
            [ "$(sysctl -n hw.optional.arm64 2>/dev/null || :)" = 1 ] || fail 'Bunshn for macOS needs Apple Silicon.'
            release=$(sw_vers -productVersion)
            [ "${release%%.*}" -ge 12 ] || fail "Bunshn needs macOS 12 or later; this is $release."
            app=${HOME:?}/Applications/Bunshn.app
            inside=/Contents/MacOS
            data="${HOME:?}/Library/Application Support/bunshn"
            ;;
        *) fail 'Bunshn runs on Linux, macOS and Windows. For Windows there is install.ps1.' ;;
    esac
    stop_if_running
    # Before anything replaces or deletes it.
    if [ -e "$app" ] || [ -L "$app" ]; then
        [ -f "$app$inside/bunshn-desktop" ] || fail "$app is not a Bunshn install; move it away first."
    fi

    if [ -n "$uninstall" ]; then
        if [ "$system" = macos ]; then
            rm -rf "${app:?}" "${data:?}-app" # what updates of Bunshn itself left
        else
            for p in bunshn-desktop bunshn-server; do
                if [ "$(readlink "$bin/$p" || :)" = "$app/$p" ]; then rm "${bin:?}/${p:?}"; fi
            done
            rm -f "${entry:?}" "${icon:?}"
            rm -rf "${app:?}"
        fi
        say "$green" "Bunshn is removed. Your threads and settings stay in $data."
        return
    fi

    for tool in curl awk mktemp; do
        command -v "$tool" >/dev/null || fail "$tool is missing; install it first."
    done
    command -v ssh-keygen >/dev/null ||
        fail "ssh-keygen is missing, and without it the signature cannot be checked. $(how openssh-client openssh)"
    if [ "$system" = macos ]; then
        sum='shasum -a 256'
        [ ! -e /Applications/Bunshn.app ] ||
            fail 'There is a Bunshn in /Applications already. Move it to the Bin first, then run this line again. Your threads and settings stay.'
    else
        sum=sha256sum
        [ ! -e /usr/lib/bunshn/bunshn-desktop ] ||
            fail 'Bunshn is installed from the .deb already. Remove that first: sudo apt remove bunshn. Your threads and settings stay.'
        for p in bunshn-desktop bunshn-server; do
            if [ -e "$bin/$p" ] && [ ! -L "$bin/$p" ]; then fail "$bin/$p is a file of yours; move it away first."; fi
        done
    fi

    mkdir -p "${app%/*}"
    # Beside the target, so that the last step is a rename.
    temp=$(mktemp -d "${app%/*}/.bunshn-install.XXXXXX")
    trap 'rm -rf "${temp:?}"' EXIT
    trap 'exit 1' HUP INT TERM

    # 1. The version. What GitHub says here is not trusted: the signed list has to name it too.
    if [ "$system" = macos ]; then end=macos-aarch64.zip; else end=linux-x86_64.tar.gz; fi
    chosen=$version
    if [ -z "$version" ]; then
        if [ -n "$dev" ]; then url="$api?per_page=100"; else url=$api/latest; fi
        get "$url" "$temp/releases" || fail 'GitHub did not say which versions there are. Try again later.'
        # One field a line. The quotes in the release notes are escaped, so they match nothing.
        tr ',{}' '\n\n\n' <"$temp/releases" >"$temp/fields"
        if [ -n "$dev" ]; then
            # The highest test build that has a file for this system. A release's tag comes before its files.
            # On macOS the files are added to a release that is out, the list last: only with it are all there.
            if [ "$system" = macos ]; then last=macos-update.txt; else last=$end; fi
            version=$(awk -F'"' -v end="$last" '
                /^[ \t]*"tag_name"[ \t]*:/ { v = $4 ~ /^v[0-9.]+-dev\.[0-9]+$/ ? substr($4, 2) : "" }
                v != "" && /^[ \t]*"name"[ \t]*:/ && $4 == "bunshn-" v "-" end { print v }' "$temp/fields" |
                awk -F'[.-]' '
                    { r = sprintf("v%06d%06d%06d%09d", $1, $2, $3, $5); if (r > best "") { best = r; v = $0 } }
                    END { print v }')
        else
            version=$(awk -F'"' '/^[ \t]*"tag_name"[ \t]*:/ { print substr($4, 2); exit }' "$temp/fields")
        fi
        is_version "$version" || fail "There is no version for this system yet: $page"
        # Whoever can edit the releases can mark a test build "latest"; its signature is good.
        case $version in
            *-dev.*) [ -n "$dev" ] || fail "GitHub names a test build, $version, as the latest release, so it was not installed. For test builds, use --dev." ;;
        esac
    fi
    if [ -f "$app$inside/bunshn-server" ] && [ -z "$chosen" ]; then
        old=$(said "$app$inside/bunshn-server")
        if is_version "$old" && newer "$old" "$version"; then
            fail "Bunshn $old is installed, which is newer than $version. An older one may not understand your data. To install it all the same, use --version $version."
        fi
    fi
    if [ "$system" = macos ]; then echo "Bunshn $version for macOS"; else echo "Bunshn $version for Linux"; fi

    # 2. The list of its files, signed by Bunshn.
    if [ "$system" = macos ]; then list=bunshn-$version-macos-update.txt; else list=bunshn-$version-update.txt; fi
    for f in "$list" "$list.sig"; do
        code=0
        get "$files/v$version/$f" "$temp/$f" 2>"$temp/why" || code=$?
        case $code$system$version in
            22macos*-dev.*) ;;
            22macos*) fail "There is no $f: there are only test builds for macOS yet. To install the newest, use --dev." ;;
        esac
        [ "$code" != 22 ] ||
            fail "There is no $f, so this script cannot check Bunshn $version: it is not out, not for this system, or older than such signatures. See $page"
        [ "$code" = 0 ] || fail "The download failed: $(cat "$temp/why")"
    done
    printf '%s\n' "$keys" | sed 's/^/bunshn namespaces="bunshn-update" /' >"$temp/signers"
    if ! ssh-keygen -Y verify -f "$temp/signers" -I bunshn -n bunshn-update -s "$temp/$list.sig" \
        <"$temp/$list" >/dev/null 2>"$temp/why"; then
        if grep -qi 'option' "$temp/why"; then fail 'ssh-keygen is too old to check the signature: it needs OpenSSH 8.1 or later.'; fi
        fail 'This release is not signed by Bunshn, so it was not installed.'
    fi

    # 3. The list is of this version, and names the file.
    name=bunshn-$version-$end
    [ "$(sed -n 2p "$temp/$list")" = "bunshn $version" ] ||
        fail "The signed list is not of Bunshn $version, so it was not installed."
    asset=$(awk -v name="$name" 'NR > 2 && NF == 3 && $3 == name { print $1, $2; exit }' "$temp/$list")
    digest=${asset% *} size=${asset#* }
    printf '%s\n' "$asset" | grep -Eqx '[0-9a-f]{64} [0-9]{1,12}' || fail "The signed list has no $name."
    say "$plain" 'The release is signed by Bunshn'

    # 4. The file is the one in the list.
    echo "Downloading $(((size + 999999) / 1000000)) MB"
    get "$files/v$version/$name" "$temp/$name" "$size" 2>"$temp/why" || fail "The download failed: $(cat "$temp/why")"
    [ $(($(wc -c <"$temp/$name"))) -eq "$size" ] || fail "$name does not have the signed size, so it was not installed."
    got=$($sum <"$temp/$name")
    [ "${got%% *}" = "$digest" ] || fail "$name is not the signed file: it is damaged or changed. It was not installed."
    say "$plain" 'The file is the signed one'

    # 5. It is whole and runs here.
    if [ "$system" = macos ]; then
        new=$temp/Bunshn.app
        ditto -x -k "$temp/$name" "$temp" || fail "$name could not be unpacked."
        if xattr -r "$new" "$temp/$name" 2>/dev/null | grep -q com.apple.quarantine; then
            fail "macOS has marked the download as quarantined and may refuse to open it. This script never removes that mark. Install by hand instead: $page"
        fi
        codesign --verify --deep --strict "$new" 2>"$temp/why" || fail "The seal of the app is broken: $(cat "$temp/why")"
        codesign -dv "$new" 2>&1 | grep -qx 'Identifier=dev.bunshn.desktop' || fail 'The app is not Bunshn.'
    else
        new=$temp/${name%.tar.gz}
        tar -xzf "$temp/$name" -C "$temp" || fail "$name could not be unpacked."
        for f in bunshn-desktop bunshn-server bunshn.desktop bunshn.png; do
            [ -f "$new/$f" ] || fail "$name has no $f."
        done
    fi
    if [ "$(said "$new$inside/bunshn-server")" != "$version" ]; then
        if [ "$system" = macos ]; then fail "Bunshn $version does not run on this Mac."; fi
        fail "Bunshn $version does not run here. The usual reason is a system older than Ubuntu 22.04 (glibc 2.35)."
    fi
    window=1
    [ "$(said "$new$inside/bunshn-desktop")" = "$version" ] || window=
    # Linux: it installs all the same, for a machine without a screen.
    [ -n "$window" ] || [ "$system" = linux ] || fail "Bunshn $version does not run on this Mac."

    # 6. The swap. Not cut off half way, or the way out would delete the old version.
    stop_if_running
    trap '' HUP INT TERM
    if [ -e "$app" ]; then mv "$app" "$temp/old" || fail "$app could not be replaced."; fi
    if ! mv "$new" "$app"; then
        if [ -d "$temp/old" ] && ! mv "$temp/old" "$app"; then
            trap - EXIT
            changed=1
            fail "$app could not be written. The old version is in $temp/old."
        fi
        fail "$app could not be written."
    fi
    changed=1

    if [ "$system" = macos ]; then
        say "$green" "Bunshn $version is installed. Start it from your Applications folder, or with: open ~/Applications/Bunshn.app"
        if [ "$(command -v git || :)" = /usr/bin/git ] && ! xcode-select -p >/dev/null 2>&1; then
            say "$yellow" 'Bunshn needs git, and this Mac has only a stand-in for it. Install it with: xcode-select --install'
        fi
        return
    fi

    mkdir -p "$bin" "${entry%/*}" "${icon%/*}"
    ln -sf "$app/bunshn-desktop" "$bin/bunshn-desktop"
    ln -sf "$app/bunshn-server" "$bin/bunshn-server"
    cp "$app/bunshn.png" "$icon"
    # The full path: a menu may not have ~/.local/bin in its PATH.
    { grep -v '^Exec=' "$app/bunshn.desktop"; printf 'Exec="%s"\n' "$app/bunshn-desktop"; } >"$entry"

    missing=$(missing_libraries "$app/bunshn-desktop")
    if [ -n "$window" ] && [ -z "$missing" ]; then
        say "$green" "Bunshn $version is installed. Start it from your menu or with $bin/bunshn-desktop."
    else
        say "$green" "Bunshn $version is installed."
        if [ -n "$window" ]; then cannot='The window may not start'; else cannot='The window cannot start yet'; fi
        if [ -n "$missing" ]; then
            say "$yellow" "$cannot: missing $(printf '%s\n' "$missing" | paste -sd ' ' -)."
            # Debian names a library's package after it: libxkbcommon-x11.so.0 is in libxkbcommon-x11-0.
            debian=$(printf '%s\n' "$missing" | tr 'A-Z_' 'a-z-' |
                sed -E 's/([0-9])\.so\.([0-9]+).*/\1-\2/; s/\.so\.([0-9]+).*/\1/' | paste -sd ' ' -)
            fedora=$(printf '%s\n' "$missing" | sed "s/.*/'&()(64bit)'/" | paste -sd ' ' -)
            say "$yellow" "$(how "$debian" "$fedora")"
        else
            say "$yellow" "$cannot: $("$app/bunshn-desktop" --version </dev/null 2>&1 | tail -n 1)"
        fi
    fi
    case :$PATH: in
        *:"$bin":*) ;;
        *) echo "$bin is not in your PATH." ;;
    esac
}

# In braces, so that a download that was cut off anywhere runs nothing.
{ main "$@"; }
