set -e
# Rebuild sidebar-modes.fig and export sidebar-modes-{latte,mocha}.png. Needs lib.js, main-window.js, build-sidebar.js.
cd "$(dirname "$0")"
D=$(pwd -W 2>/dev/null || pwd)
S=$(mktemp -d); echo '<div style="width:10px;height:10px"></div>' > $S/seed.html
openpencil import "$(cd $S && (pwd -W 2>/dev/null || pwd))/seed.html" -o "$D/sidebar-modes.fig" >/dev/null
OUT=$(cat lib.js main-window.js build-sidebar.js | openpencil eval "$D/sidebar-modes.fig" --stdin -w 2>&1 | sed 's/\x1b\[[0-9;]*m//g' | tr -d '\\')
echo "$OUT" | head -3
for k in latte mocha; do
  id=$(echo "$OUT" | grep -o "\"$k\":\"[^\"]*\"" | cut -d'"' -f4)
  [ -n "$id" ] || { echo "no id for $k"; exit 1; }
  openpencil export "$D/sidebar-modes.fig" --node "$id" -o "$D/sidebar-modes-$k.png" >/dev/null
done
