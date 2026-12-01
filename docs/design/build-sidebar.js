seedClear()
const MODES = [["inbox", "Inbox (default)"], ["projects", "Projects"], ["environment", "Environment"], ["none", "None (flat)"]]
function board(P, name, x) {
  const b = frame(null, name, "HORIZONTAL", 40, 40, { fill: P.background, cross: "MIN" })
  b.x = x; b.y = 0; figma.currentPage.appendChild(b)
  for (const [m, label] of MODES) {
    const col = frame(b, "col " + m, "VERTICAL", 12, 0, {})
    text(col, label, 14, 600, P.foreground)
    const w = frame(col, "sidebar frame", "VERTICAL", 0, 0, { w: 256, h: 900, stroke: P.border })
    sidebar(w, P, m)
  }
  return b
}
const _a = board(THEMES.latte, "Sidebar modes / Latte", 0)
const _b = board(THEMES.mocha, "Sidebar modes / Mocha", 0)
_b.y = 1100
figma.currentPage.name = "Sidebar modes"
return JSON.stringify({ latte: _a.id, mocha: _b.id, missing: MISSING_ICONS })
