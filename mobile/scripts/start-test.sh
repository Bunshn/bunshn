#!/bin/sh
# Start an APK on the running emulator, as a phone would get it: over the release before it, if one
# is given. Fails unless it shows its first screen and stays up. CI runs it on the signed file
# before that is published (.github/workflows/release.yml).
#   sh scripts/start-test.sh NEW.apk [PREVIOUS.apk]
set -eu
export MSYS_NO_PATHCONV=1
app=dev.bunshn.mobile
new=$1 previous=${2:-}

start() { adb shell am start -W -n $app/.MainActivity >/dev/null; }
crashed() { adb logcat -d -b crash | grep -q "Process: $app"; }
fail() {
    echo "start-test: $1" >&2
    adb logcat -d -b crash >&2
    exit 1
}

adb uninstall $app >/dev/null 2>&1 || true
# A slow runner's own "isn't responding" dialog would hide the app. Crashes are read from the log.
adb shell settings put global hide_error_dialogs 1
if [ -n "$previous" ]; then
    adb install "$previous"
    # Only so that it leaves what an installed app leaves: an old build that fails must not stop
    # the release that mends it.
    start || true
    sleep 5
    adb shell am force-stop $app
fi
adb install -r "$new"
adb logcat -b crash -c
start || fail "it did not start"
shown=
for _ in $(seq 30); do
    ! crashed || fail "it crashed"
    # The first screen of an app that is not paired.
    if adb shell "uiautomator dump /sdcard/ui.xml >/dev/null 2>&1; cat /sdcard/ui.xml 2>/dev/null" |
        grep -q 'Pair with your computer'; then
        shown=1
        break
    fi
    sleep 2
done
[ -n "$shown" ] || fail "its first screen did not show"
pid=$(adb shell pidof $app) || fail "it is not running"
sleep 10
! crashed || fail "it crashed"
[ "$(adb shell pidof $app)" = "$pid" ] || fail "it did not stay up"
echo "start-test: it starts, shows its first screen and stays up"
