set -e
# Rebuild main-window.fig and export PNGs. Node ids change every build, so read them from the script's return value.
cd "$(dirname "$0")"
D=$(pwd -W 2>/dev/null || pwd)
S=$(mktemp -d); echo '<div style="width:10px;height:10px"></div>' > $S/seed.html
openpencil import "$(cd $S && (pwd -W 2>/dev/null || pwd))/seed.html" -o "$D/main-window.fig" >/dev/null
OUT=$(cat lib.js main-window.js build-main-window.js | openpencil eval "$D/main-window.fig" --stdin -w 2>&1 | sed 's/\x1b\[[0-9;]*m//g' | tr -d '\')
echo "$OUT" | head -3
for k in latte mocha; do
  id=$(echo "$OUT" | grep -o "\"$k\":\"[^\"]*\"" | cut -d'"' -f4)
  [ -n "$id" ] || { echo "no id for $k"; exit 1; }
  openpencil export "$D/main-window.fig" --node "$id" -o "$D/main-window-$k.png" >/dev/null
done
