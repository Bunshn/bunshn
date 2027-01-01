#!/bin/bash
# Proves a published update on macOS: the version before it finds, checks and installs it, and it
# reaches its server. For a CI Mac without a Bunshn, after a release (.github/workflows/release.yml);
# scripts/update-test.ps1 is the one for Windows.
#   GH_TOKEN=... GITHUB_REPOSITORY=... bash packaging/macos/release-test.sh X.Y.Z-dev.N OUT
# It runs nothing that the release workflow did not attest.
set -euo pipefail
new=$1
mkdir -p "$2/data"
out=$(cd "$2" && pwd)
app="$HOME/Applications/Bunshn.app"
updates="$HOME/Library/Application Support/bunshn-app"

# The last of the versions on stdin that comes before $1; all of one line.
before() { sort -uV | awk -v v="$1" '$0 == v { print last; exit } { last = $0 }'; }

runs() { pgrep -x "$1" > /dev/null; }
if [ -z "${CI:-}" ] || [ -e "$app" ] || [ -e "$updates" ] || runs bunshn-desktop || runs bunshn-server; then
    echo 'only for a CI Mac without a Bunshn' >&2
    exit 1
fi
fail() {
    echo "::error::$1"
    tail -n 60 "$out"/data/*.log || true
    find "$updates" -maxdepth 4 | head -n 60 || true
    exit 1
}
within() {
    local n=$1
    shift
    for ((; n > 0; n--)); do
        if "$@"; then return 0; fi
        sleep 1
    done
    return 1
}
ended() { ! runs bunshn-desktop && ! runs bunshn-server && ! runs bunshn-updater; }
settled() { ! runs bunshn-updater && runs bunshn-desktop && runs bunshn-server; }
logged() { grep -qsF "$1" "$out/data/desktop.log"; }
file() { compgen -G "$updates/*/$1" > /dev/null; }
ready() { cat "$updates"/*/ready 2> /dev/null | grep -q '^bunshn '; }
said() { "$app/Contents/MacOS/$1" --version | awk '{ print $NF }'; }
why() { grep '^could not update: ' "$out/data/desktop.log" | tail -n 1; }
# GitHub answers this address no more without a token, for up to an hour. To ask this counts for nothing.
limited() {
    curl -qsS --max-time 20 -D - -o /dev/null https://api.github.com/rate_limit | tr -d '\r' |
        awk 'tolower($1) == "x-ratelimit-remaining:" { left = $2 } END { exit (left != "0") }'
}
# Both files of the update come without a token, so a refusal was not theirs.
served() {
    local f
    for f in macos-update.txt macos-aarch64.zip; do
        curl -qfsSL --max-time 120 -o /dev/null \
            "https://github.com/$GITHUB_REPOSITORY/releases/download/v$new/bunshn-$new-$f" || return 1
    done
}
# The list the job got with its token, on a free port of this Mac; the files still come from GitHub.
# It says its port through a pipe once it listens: `read` waits for that, and no longer if it ends.
serve_list() {
    [ -s "$out/releases.json" ] && mkfifo "$out/feed.port" || return 1
    python3 - "$out" "https://github.com/$GITHUB_REPOSITORY/releases" \
        > "$out/feed.port" 2> "$out/feed.log" << 'PY' &
import http.server, pathlib, sys
out, github = pathlib.Path(sys.argv[1]), sys.argv[2]
releases = (out / "releases.json").read_bytes()
class Feed(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path.startswith("/download/"):
            self.send_response(302)
            self.send_header("Location", github + self.path)
            self.end_headers()
        elif self.path.split("?")[0] == "/releases":
            self.send_response(200)
            self.send_header("Content-Length", str(len(releases)))
            self.end_headers()
            self.wfile.write(releases)
        else:
            self.send_error(404)
server = http.server.HTTPServer(("127.0.0.1", 0), Feed)
print(server.server_port, flush=True)
server.serve_forever()
PY
    web=$!
    read -r -t 60 port < "$out/feed.port" && [[ $port =~ ^[0-9]+$ ]]
}
start() { open -n "$app" --args --data-dir "$out/data"; }
# Its server ends by itself.
stop() {
    pkill -9 -x bunshn-desktop || true
    within 60 ended || fail "the server of $old still runs"
}

# Only a release with a list for macOS has an updater to test. Test builds have a line of their own.
versions=$(gh api "repos/$GITHUB_REPOSITORY/releases?per_page=100" --jq '.[] | select(.draft | not)
    | (.tag_name | ltrimstr("v")) as $v | select(any(.assets[]; .name == "bunshn-\($v)-macos-update.txt")) | $v' |
    grep -Ex '[0-9]+\.[0-9]+\.[0-9]+-dev\.[0-9]+') || true
grep -qxF "$new" <<< "$versions" || fail "v$new has no files for macOS"
old=$(before "$new" <<< "$versions")
if [ -z "$old" ]; then
    echo '::warning::Update not tested: no earlier test build has files for macOS'
    exit 0
fi
zip="bunshn-$old-macos-aarch64.zip"
gh release download "v$old" -R "$GITHUB_REPOSITORY" -p "$zip" -D "$out"
gh attestation verify "$out/$zip" -R "$GITHUB_REPOSITORY" \
    --signer-workflow "$GITHUB_REPOSITORY/.github/workflows/release.yml" --source-ref refs/heads/dev
# For serve_list. It can do without.
gh api "repos/$GITHUB_REPOSITORY/releases?per_page=100" --jq 'map(select(.draft | not))' \
    > "$out/releases.json" || rm -f "$out/releases.json"
# What is started below gets no token.
unset GH_TOKEN GITHUB_TOKEN

# `set +e`: one that does not run is no failed test.
web=
trap 'set +e; [ -z "$web" ] || kill "$web"; pkill -9 -x bunshn-updater; pkill -9 -x bunshn-desktop; pkill -9 -x bunshn-server' EXIT
mkdir -p "$HOME/Applications"
ditto -x -k "$out/$zip" "$HOME/Applications"
[ "$(said bunshn-desktop)" = "$old" ] || fail "the installed desktop is not $old"

echo "Installed $old; waiting for it to download $new"
start
# It looks once, 15 seconds after its start, and then not for hours. GitHub's limit per address, or a
# list from a minute ago, is no failed update: so it is started again, once.
if ! within 60 ready && ! file part && ! file package; then
    reason=$(why) || true
    echo "::warning title=Restart needed::$old had downloaded nothing after 60 s, so it is started again, once. Its reason: ${reason:-none in desktop.log}"
    stop
    # So that what is read below is from the second start.
    mv "$out/data/desktop.log" "$out/data/desktop.first.log" || true
    # The Macs of GitHub share addresses.
    if limited; then
        if serve_list; then
            BUNSHN_UPDATE_FEED="http://127.0.0.1:$port"
            export BUNSHN_UPDATE_FEED
            echo "::warning::GitHub's limit for the address of this Mac is used up, so $old gets the list of releases from this job"
        else
            echo '::warning::The list of releases could not be served to it'
        fi
    fi
    start
fi
if ! within 240 ready; then
    # Only the list has that limit: with the list from this job, or files that do not come, it is a fault.
    if [ -z "${BUNSHN_UPDATE_FEED:-}" ] && [[ $(why) == *' 403' ]] && limited && served; then
        echo "::warning::Update not tested: GitHub's limit for the address of this Mac is used up"
        exit 0
    fi
    fail "$old has not downloaded $new"
fi
stop
# It takes the newest there is, and the macOS files of two releases may come in any order.
got=$(sed -n 's/^bunshn //p' "$updates"/*/ready)
if [ "$got" != "$new" ]; then
    [ "$(before "$got" <<< "$new"$'\n'"$got")" = "$new" ] || fail "$old has downloaded $got, not $new"
    echo "::warning::Update not tested: $got has its macOS files already, and its own run tests the update to it"
    exit 0
fi

echo 'Downloaded and signed; starting again, which installs it'
start
# Written by the updater once the new version has reached its server.
within 240 logged "updated from $old to $new" || fail "$new was not installed"
within 30 settled || fail "$new does not run"
for p in bunshn-desktop bunshn-server bunshn-updater; do
    [ "$(said "$p")" = "$new" ] || fail "$p is not $new"
done
codesign --verify --deep --strict "$app" || fail 'the signature of the app is broken'
echo "Updated from $old to $new; the new version reached its server"
