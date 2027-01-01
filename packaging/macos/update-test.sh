#!/bin/bash
# Tries the self-update of Bunshn.app from end to end on a CI Mac, with a web server on this Mac in
# place of GitHub and a key made for the run (.github/workflows/macos.yml):
#   bash packaging/macos/update-test.sh OLD.zip NEW.zip KEY.pem ASK OUT
# OLD and NEW are bunshn-X.Y.Z-dev.N-macos-aarch64.zip, built with the public half of KEY.pem; ASK is
# the program `ask_update`. It uses the real folders of the user and ends Bunshn by name.
set -euo pipefail
repo=$(cd "$(dirname "$0")/../.." && pwd)
old_zip=$1 new_zip=$2 key=$3 ask=$4
mkdir -p "$5"
out=$(cd "$5" && pwd)
app="$HOME/Applications/Bunshn.app"
updates="$HOME/Library/Application Support/bunshn-app"
port=47391
web=

runs() { pgrep -x "$1" > /dev/null; }
if [ -z "${CI:-}" ] || [ -e "$app" ] || [ -e "$updates" ] || runs bunshn-desktop || runs bunshn-server; then
    echo 'only for a CI Mac without a Bunshn' >&2
    exit 1
fi
version_of() { basename "$1" | sed -E 's/^bunshn-(.*)-macos-aarch64\.zip$/\1/'; }
old=$(version_of "$old_zip")
new=$(version_of "$new_zip")
line=${old%.*}
older=$line.$((${old##*.} - 1))
broken=$line.$((${new##*.} + 1))

stop_all() {
    for p in bunshn-updater bunshn-desktop bunshn-server; do pkill -9 -x "$p" || true; done
    while runs bunshn-updater || runs bunshn-desktop || runs bunshn-server; do sleep 0.2; done
}
finish() {
    stop_all
    [ -z "$web" ] || kill "$web" 2> /dev/null || true
    hdiutil detach -force -quiet /Volumes/BunshnTest 2> /dev/null || true
}
trap finish EXIT
fail() {
    echo "::error::$1"
    tail -n 60 "$out"/data/*.log "$out/web.log" || true
    find "$updates" -maxdepth 4 | head -n 60 || true
    exit 1
}
within() {
    local n=$(($1 * 5))
    shift
    for ((; n > 0; n--)); do
        if "$@"; then return 0; fi
        sleep 0.2
    done
    return 1
}
sealed() { codesign --verify --deep --strict "$app" || fail 'the signature of the app is broken'; }
said() { "$app/Contents/MacOS/$1" --version | awk '{ print $NF }'; }
is() {
    for p in bunshn-desktop bunshn-server bunshn-updater; do
        [ "$(said "$p")" = "$1" ] || fail "$p is $(said "$p") and not $1"
    done
    sealed
}
logged() { grep -qsF "$1" "$out/data/desktop.log"; }
# Until the server has made its log there is nothing to count.
connected() {
    local n
    n=$(grep -cs '^client connected' "$out/data/server.log") || true
    [ "${n:-0}" -gt "$1" ]
}
file() { compgen -G "$updates/*/$1" > /dev/null; }
ended() { ! runs bunshn-desktop && ! runs bunshn-server && ! runs bunshn-updater; }
settled() { ! runs bunshn-updater && runs bunshn-desktop && runs bunshn-server; }

# ---- releases ----

mkdir -p "$out/feed"
publish() { # VERSION ZIP [KEY]
    local dir="$out/feed/download/v$1" by=${3:-$key} name="bunshn-$1-macos-aarch64.zip"
    rm -rf "$dir"
    mkdir -p "$dir"
    cp "$2" "$dir/$name"
    node -e 'const key = require("crypto").createPublicKey(require("fs").readFileSync(process.argv[1]));
        console.log(Buffer.from(key.export({ format: "jwk" }).x, "base64url").toString("hex"))' "$by" > "$out/keys.txt"
    (cd "$dir" && UPDATE_KEYS="$out/keys.txt" UPDATE_KEY=$(cat "$by") node "$repo/packaging/release/sign.mjs" "$1" macos > /dev/null)
    printf '[{"tag_name":"v%s","assets":[{"name":"bunshn-%s-macos-update.txt"}]}]' "$1" "$1" > "$out/feed/releases"
}
fetched() { grep -qsF "GET /download/v$1/bunshn-$1-macos-aarch64.zip" "$out/web.log"; }

# A Bunshn of version $1 that is signed and whole, answers --version, writes to the data, and then
# does $2.
bad_app() {
    local dir="$out/bad" p
    rm -rf "$dir"
    mkdir -p "$dir"
    ditto -x -k "$old_zip" "$dir"
    cat > "$out/bad.c" <<C
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
int main(int n, char **a) {
    if (n > 1 && !strcmp(a[1], "--version")) return printf("bunshn $1\n") < 0;
    for (int i = 1; i + 1 < n; i++)
        if (!strcmp(a[i], "--data-dir") && !chdir(a[i + 1])) {
            FILE *f = fopen("marker", "w");
            if (f) { fputs("$1", f); fclose(f); }
        }
    $2;
}
C
    for p in server updater desktop; do
        cc -o "$dir/Bunshn.app/Contents/MacOS/bunshn-$p" "$out/bad.c"
        [ "$p" = desktop ] || codesign --force --sign - --identifier "dev.bunshn.$p" "$dir/Bunshn.app/Contents/MacOS/bunshn-$p"
    done
    codesign --force --sign - "$dir/Bunshn.app"
    ditto -c -k --keepParent "$dir/Bunshn.app" "$out/bad.zip"
}

(cd "$out/feed" && exec python3 -m http.server --bind 127.0.0.1 "$port" > "$out/web.log" 2>&1) &
web=$!

# ---- what a user does ----

fresh() {
    echo "--- $1"
    stop_all
    rm -rf "${app:?}" "${updates:?}" "${out:?}/data"
    mkdir -p "$out/data" "$HOME/Applications"
    ditto -x -k "$old_zip" "$HOME/Applications"
    printf before > "$out/data/marker"
    : > "$out/web.log"
}
# As from the Dock; an app gets the environment of `open`.
start() {
    env -i HOME="$HOME" USER="$USER" LOGNAME="$USER" SHELL=/bin/zsh TMPDIR="$TMPDIR" PATH=/usr/bin:/bin:/usr/sbin:/sbin \
        BUNSHN_UPDATE_FEED="http://127.0.0.1:$port" ${2:+"$2"} open -n "${1:-$app}" --args --data-dir "$out/data"
}
# Open the old version until it has the update, and quit.
download() {
    start
    within 60 connected 0 || fail 'the old version did not reach its server'
    within 60 file ready || fail 'it did not download the update'
    quit
}
quit() {
    osascript -e 'tell application "System Events" to set frontmost of (first process whose bundle identifier is "dev.bunshn.desktop") to true' \
        -e 'delay 1' -e 'tell application "System Events" to keystroke "q" using command down'
    within 30 ended || fail 'the app or its server did not end'
}
# The old version runs, with the data it had.
is_back() {
    within 60 settled || fail 'the old version does not run'
    is "$old"
    [ "$(cat "$out/data/marker")" = before ] || fail 'the data of before is not back'
    ! file swap || fail 'the update is not settled'
}
is_new() {
    within 90 logged "updated from $old to $new" || fail 'it was not updated'
    within 30 settled || fail 'the new version does not run'
    is "$new"
    ! file swap && ! file new && ! file ready || fail 'the update left something'
}

fresh 'a good update, at the next start'
publish "$new" "$new_zip"
download
is "$old"
start
is_new
quit

fresh 'one asked for by another client'
start
within 60 connected 0 || fail 'the old version did not reach its server'
"$ask" "$out/data"
is_new

fresh 'a new version that crashes'
bad_app "$broken" 'abort()'
publish "$broken" "$out/bad.zip"
download
start
within 60 logged "$broken does not work here" || fail 'it did not notice the crash'
is_back
file bad || fail 'it would try that version again'

fresh 'one that never reaches its server'
bad_app "$broken" 'for (;;) sleep(60)'
publish "$broken" "$out/bad.zip"
download
start
within 180 logged "$broken does not work here" || fail 'it did not give up'
is_back

# Another byte at 1000, whichever is there: writing a fixed one changes nothing where it is already.
change() { # FILE
    local was
    was=$(dd if="$1" bs=1 skip=1000 count=1 2> /dev/null)
    if [ "$was" = x ]; then printf y; else printf x; fi | dd of="$1" bs=1 seek=1000 conv=notrunc 2> /dev/null
}
refused() {
    start
    within 60 connected 0 || fail 'the old version did not reach its server'
    # It looks 15 seconds after the start.
    sleep 25
    ! file ready || fail "it took $1"
    is "$old"
}
fresh 'a changed file'
publish "$new" "$new_zip"
change "$out/feed/download/v$new/bunshn-$new-macos-aarch64.zip"
! cmp -s "$new_zip" "$out/feed/download/v$new/bunshn-$new-macos-aarch64.zip" || fail 'the test did not change the file'
refused 'a changed file'
fetched "$new" || fail 'it did not get as far as the file'

fresh 'a list signed by another key'
rm -f "$out/other.pem"
node "$repo/packaging/release/sign.mjs" new-key "$out/other.pem" > /dev/null
publish "$new" "$new_zip" "$out/other.pem"
refused 'a list signed by another key'
! fetched "$new" || fail 'it fetched what no key of Bunshn has signed'

fresh 'an older version'
publish "$older" "$new_zip"
refused 'an older version'
! fetched "$older" || fail 'it fetched an older version'

fresh 'the updater ends before the swap'
publish "$new" "$new_zip"
download
start
within 30 runs bunshn-updater || fail 'no updater'
stop_all
start
within 90 settled || fail 'nothing runs after that'
# Before it was swapped the download is still good, and the start installs it.
if [ "$(said bunshn-desktop)" = "$new" ]; then is_new; else is_back; fi

fresh 'the updater ends while the new version is on trial'
publish "$new" "$new_zip"
download
printf '#!/bin/sh\nexec sleep 300\n' > "$out/no-server"
chmod +x "$out/no-server"
start "$app" "BUNSHN_SERVER_BIN=$out/no-server"
on_trial() { file swap && runs bunshn-desktop && [ "$(said bunshn-desktop)" = "$new" ]; }
within 60 on_trial || fail 'the new version is not on trial'
stop_all
pkill -f "sleep 300" || true
printf later > "$out/data/marker"
start
is_back
file bad || fail 'it would try that version again'

fresh 'an app in a read-only place'
publish "$new" "$new_zip"
hdiutil create -quiet -srcfolder "$app" -volname BunshnTest -format UDRO "$out/test.dmg"
hdiutil attach -quiet -nobrowse "$out/test.dmg"
start /Volumes/BunshnTest/Bunshn.app
within 60 connected 0 || fail 'it did not reach its server'
sleep 25
! fetched "$new" || fail 'it downloaded what it cannot install'
[ ! -e "$updates" ] || fail 'it made an update folder'
echo '--- done'
