set -e
# Rebuild diff-palette.fig and export 4 PNGs. Needs lib.js, main-window.js, diff-palette.js, diff-palette-build.js.
cd "$(dirname "$0")"
D=$(pwd -W 2>/dev/null || pwd)
S=$(mktemp -d); echo '<div style="width:10px;height:10px"></div>' > $S/seed.html
openpencil import "$(cd $S && (pwd -W 2>/dev/null || pwd))/seed.html" -o "$D/diff-palette.fig" >/dev/null
OUT=$(cat lib.js main-window.js diff-palette.js diff-palette-build.js | openpencil eval "$D/diff-palette.fig" --stdin -w 2>&1 | sed 's/\x1b\[[0-9;]*m//g' | tr -d '\\')
echo "$OUT" | head -3
for k in dl:diff-panel-latte dm:diff-panel-mocha pl:command-palette-latte pm:command-palette-mocha; do
  id=$(echo "$OUT" | grep -o "\"${k%%:*}\":\"[^\"]*\"" | cut -d'"' -f4)
  openpencil export "$D/diff-palette.fig" --node "$id" -o "$D/${k##*:}.png" >/dev/null
done
