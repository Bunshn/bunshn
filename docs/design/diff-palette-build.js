seedClear()
const _dl = diffWindow(THEMES.latte, "Diff panel / Latte", 0, 0)
const _dm = diffWindow(THEMES.mocha, "Diff panel / Mocha", 1520, 0)
const _pl = palette(THEMES.latte, "Command palette / Latte", 0, 1000, 0.2)
const _pm = palette(THEMES.mocha, "Command palette / Mocha", 1520, 1000, 0.4)
figma.currentPage.name = "Diff + Palette"
return JSON.stringify({ dl: _dl.id, dm: _dm.id, pl: _pl.id, pm: _pm.id, missing: MISSING_ICONS })
