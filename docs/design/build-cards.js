seedClear()
const _a = cardsBoard(THEMES.latte, "Cards / Latte", 0, 0)
const _b = cardsBoard(THEMES.mocha, "Cards / Mocha", 1200, 0)
figma.currentPage.name = "Cards"
return JSON.stringify({ latte: _a.id, mocha: _b.id, missing: MISSING_ICONS })
