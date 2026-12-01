seedClear()
const out = {}
for (const [k, P] of [["latte", THEMES.latte], ["mocha", THEMES.mocha]]) {
  const dx = k === "latte" ? 0 : 1520
  out["settings-" + k] = settingsWindow(P, "Settings / " + k, dx, 0).id
  out["onboarding-" + k] = onboarding(P, "Onboarding / " + k, dx, 1000).id
  out["connect-dialog-" + k] = connectDialog(P, "Connect dialog / " + k, dx, 2000).id
}
figma.currentPage.name = "Settings & onboarding"
out.missing = MISSING_ICONS
return JSON.stringify(out)
