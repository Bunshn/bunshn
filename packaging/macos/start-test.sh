#!/bin/bash
# Opens a Bunshn.app as the Dock does, with empty data, and uses its window: menu, red button, Dock,
# Cmd+Q. For a CI Mac (.github/workflows/macos.yml). It ends Bunshn by name, so it does not start
# beside one that runs. A script must be allowed to use the window (System Events).
#   bash packaging/macos/start-test.sh Bunshn.app OUT
# Logs and pictures of the screen go to OUT.
set -euo pipefail
runs() { pgrep -x "$1" > /dev/null; }
if runs bunshn-desktop || runs bunshn-server; then
    echo '::error::Bunshn is running: quit it first'
    exit 1
fi
app=$(cd "$1" && pwd)
mkdir -p "$2/data"
out=$(cd "$2" && pwd)

fail() {
    echo "::error::$1"
    tail -n 100 "$out"/*.log "$out"/data/*.log || true
    pkill -9 -x bunshn-desktop || true
    exit 1
}
# Until "$@" is true, at most $1 seconds.
within() {
    local n=$1
    shift
    for ((; n > 0; n--)); do
        if "$@"; then return 0; fi
        sleep 1
    done
    return 1
}
limit() { perl -e 'alarm 30; exec @ARGV' "$@"; }
picture() { limit screencapture -x "$out/$1.png" || echo "::warning::no picture of the screen"; }
# Does $1 to Bunshn's window and prints the answer.
ui() {
    limit osascript -e "tell application \"System Events\" to tell (first process whose bundle identifier is \"dev.bunshn.desktop\") to $1"
}
sealed() { codesign --verify --deep --strict "$app" || fail 'the signature of the app is broken'; }

sealed
# The few variables that an app opened from the Dock gets, and no updates: nothing listens on port 1.
env -i HOME="$HOME" USER="$USER" LOGNAME="$USER" SHELL=/bin/zsh TMPDIR="$TMPDIR" PATH=/usr/bin:/bin:/usr/sbin:/sbin \
    BUNSHN_UPDATE_FEED=http://127.0.0.1:1 \
    open -n --stdout "$out/app.log" --stderr "$out/app.log" "$app" --args --data-dir "$out/data"
connected() { grep -qs '^client connected' "$out/data/server.log"; }
within 60 connected || fail 'the app did not reach its server'
sleep 10
runs bunshn-desktop || fail 'the app ended by itself'
grep -q '^PATH taken from the login shell' "$out/data/server.log" || fail 'the server has no PATH from the login shell'
picture window

menus=$(ui 'get name of every menu bar item of menu bar 1') || fail 'a script may not use the window here'
echo "menus: $menus"
[ "$menus" = 'Apple, Bunshn, Edit, Window' ] || fail 'these are not the menus'
# Only the main window hides, not the app: windows of tools stay. Here it is the only one.
hidden() { [ "$(ui 'count windows')" = 0 ]; }
shown() { [ "$(ui 'count windows')" = 1 ]; }
shown || fail 'there is not one window'
pids() { pgrep -x bunshn-desktop && pgrep -x bunshn-server; }
before=$(pids)
ui 'click (first button of window 1 whose subrole is "AXCloseButton")'
within 10 hidden || fail 'the red button did not hide the window'
[ "$(ui 'get visible')" = true ] || fail 'the red button hid the whole app'
[ "$(pids)" = "$before" ] || fail 'the red button ended the app or its server'
picture hidden
open "$app"
within 10 shown || fail 'the window did not come back'
[ "$(pids)" = "$before" ] || fail 'the window came back in another app'
sleep 1
picture again
# Nothing is at work, so it does not ask.
ui 'set frontmost to true'
limit osascript -e 'tell application "System Events" to keystroke "q" using command down'
echo 'quit with Cmd+Q'
ended() { ! runs bunshn-desktop && ! runs bunshn-server; }
within 30 ended || fail 'the app or its server did not end'
# Nothing was written inside the app.
sealed
