#!/bin/bash
# Opens a Bunshn.app as the Dock does, with empty data, and uses its window: menu, red button, Dock,
# Cmd+Q. For a CI Mac, where nothing else of Bunshn runs (.github/workflows/macos.yml).
#   bash packaging/macos/start-test.sh Bunshn.app OUT
# Logs and pictures of the screen go to OUT. Where a script may not use the window it only warns.
set -euo pipefail
app=$(cd "$1" && pwd)
mkdir -p "$2/data"
out=$(cd "$2" && pwd)

fail() {
    echo "::error::$1"
    tail -n 100 "$out"/*.log "$out"/data/*.log || true
    pkill -9 -x bunshn-desktop || true
    exit 1
}
runs() { pgrep -x "$1" > /dev/null; }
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
# The few variables that an app opened from the Dock gets.
env -i HOME="$HOME" USER="$USER" LOGNAME="$USER" SHELL=/bin/zsh TMPDIR="$TMPDIR" PATH=/usr/bin:/bin:/usr/sbin:/sbin \
    open -n --stdout "$out/app.log" --stderr "$out/app.log" "$app" --args --data-dir "$out/data"
connected() { grep -qs '^client connected' "$out/data/server.log"; }
within 60 connected || fail 'the app did not reach its server'
sleep 10
runs bunshn-desktop || fail 'the app ended by itself'
grep -q '^PATH taken from the login shell' "$out/data/server.log" || fail 'the server has no PATH from the login shell'
picture window

if menus=$(ui 'get name of every menu bar item of menu bar 1'); then
    echo "menus: $menus"
    [ "$menus" = 'Apple, Bunshn, Edit, Window' ] || fail 'these are not the menus'
    hidden() { [ "$(ui 'get visible')" = false ]; }
    shown() { [ "$(ui 'get visible')" = true ]; }
    ui 'click (first button of window 1 whose subrole is "AXCloseButton")'
    within 10 hidden || fail 'the red button did not hide the app'
    runs bunshn-desktop && runs bunshn-server || fail 'the red button ended the app'
    picture hidden
    open "$app"
    within 10 shown || fail 'the app did not come back'
    sleep 1
    picture again
    # Nothing is at work, so it does not ask.
    ui 'set frontmost to true'
    limit osascript -e 'tell application "System Events" to keystroke "q" using command down'
    echo 'quit with Cmd+Q'
else
    echo '::warning::a script may not use the window here: menu, red button and Cmd+Q are not tested'
    pkill -x bunshn-desktop
fi
ended() { ! runs bunshn-desktop && ! runs bunshn-server; }
within 30 ended || fail 'the app or its server did not end'
# Nothing was written inside the app.
sealed
