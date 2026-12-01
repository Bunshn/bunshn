set -e
cd "$(dirname "$0")"
S=$(mktemp -d); echo '<div style="width:10px;height:10px"></div>' > $S/seed.html
openpencil import $S/seed.html -o settings-onboarding.fig >/dev/null
OUT=$(cat lib.js settings-onboarding.js build-settings-onboarding.js | openpencil eval settings-onboarding.fig --stdin -w 2>&1 | sed 's/\x1b\[[0-9;]*m//g')
echo "$OUT" | head -5
JSON=$(echo "$OUT" | grep -o '{.*}' | head -1 | tr -d '\')
for n in settings onboarding connect-dialog; do for t in latte mocha; do
  id=$(echo "$JSON" | grep -o "\"$n-$t\":\"[^\"]*\"" | cut -d'"' -f4)
  openpencil export settings-onboarding.fig --node "$id" -o "$n-$t.png" >/dev/null
done; done
