seedClear()
const _a = mainWindow(THEMES.latte, "Main window / Latte", 0, 0)
const _b = mainWindow(THEMES.mocha, "Main window / Mocha", 1520, 0)
figma.currentPage.name = "Main window"
return JSON.stringify({ latte: _a.id, mocha: _b.id, missing: MISSING_ICONS })
