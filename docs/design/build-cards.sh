set -e
cd "$(dirname "$0")"
S=$(mktemp -d); S=$(cd "$S" && pwd -W 2>/dev/null || echo "$S"); echo '<div style="width:10px;height:10px"></div>' > $S/seed.html
openpencil import "$S/seed.html" -o cards.fig >/dev/null
OUT=$(cat lib.js cards.js build-cards.js | openpencil eval cards.fig --stdin -w 2>&1 | sed 's/\[[0-9;]*m//g')
echo "$OUT" | head -3
IDS=$(echo "$OUT" | grep -o '[0-9]\{3,\}:[0-9]\+' | head -2)
L=$(echo "$IDS" | sed -n 1p); M=$(echo "$IDS" | sed -n 2p)
openpencil export cards.fig --node $L -o cards-latte.png >/dev/null
openpencil export cards.fig --node $M -o cards-mocha.png >/dev/null
