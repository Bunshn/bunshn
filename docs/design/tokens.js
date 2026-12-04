// Bunshn design tokens, Catppuccin default, Neutral alternate. Run: openpencil eval bunshn.fig --stdin -w < tokens.js
// Default theme: Catppuccin (Latte = light, Mocha = dark). Roles follow shadcn-style tokens; values from the Catppuccin palette.
const LIGHT = {"background":"#EFF1F5","foreground":"#4C4F69","card":"#E6E9EF","popover":"#E6E9EF","primary":"#1E66F5","primary-fg":"#EFF1F5","muted":"#E6E9EF","muted-fg":"#6C6F85","accent":"#CCD0DA","border":"#CCD0DA","input":"#BCC0CC","sidebar":"#E6E9EF","message-surface":"#CCD0DA","code-bg":"#DCE0E8","error":"#D20F39","error-fg":"#D20F39","success":"#40A02B","success-fg":"#40A02B","warning":"#DF8E1D","warning-fg":"#FE640B","info":"#209FB5","info-fg":"#1E66F5","terminal-cursor":"#DC8A78"}
const DARK = {"background":"#1E1E2E","foreground":"#CDD6F4","card":"#181825","popover":"#181825","primary":"#89B4FA","primary-fg":"#11111B","muted":"#181825","muted-fg":"#A6ADC8","accent":"#313244","border":"#313244","input":"#45475A","sidebar":"#181825","message-surface":"#313244","code-bg":"#11111B","error":"#F38BA8","error-fg":"#F38BA8","success":"#A6E3A1","success-fg":"#A6E3A1","warning":"#F9E2AF","warning-fg":"#FAB387","info":"#74C7EC","info-fg":"#89B4FA","terminal-cursor":"#F5E0DC"}
// Alternate theme: Neutral (dark muted/accent/border/input are white at 3/4/8/11% alpha; hex is composited on #000)
const NEUTRAL_LIGHT = {"background":"#FCFCFC","foreground":"#18181B","card":"#FFFFFF","popover":"#FFFFFF","primary":"#1B4ED8","primary-fg":"#FFFFFF","muted":"#FAFAFA","muted-fg":"#71717B","accent":"#F4F4F5","border":"#E4E4E7","input":"#D4D4D8","sidebar":"#FAFAFA","message-surface":"#EBEBED","code-bg":"#FFFFFF","error":"#FB2C36","error-fg":"#C10007","success":"#00BC7D","success-fg":"#007A55","warning":"#FE9A00","warning-fg":"#BB4D00","info":"#2B7FFF","info-fg":"#1447E6","terminal-cursor":"#26384E"}
const NEUTRAL_DARK = {"background":"#000000","foreground":"#F5F5F5","card":"#111111","popover":"#111111","primary":"#346BF1","primary-fg":"#FFFFFF","muted":"#080808","muted-fg":"#A1A1A1","accent":"#0A0A0A","border":"#141414","input":"#1C1C1C","sidebar":"#111111","message-surface":"#1E1E1E","code-bg":"#0F0F0F","error":"#FB414A","error-fg":"#FF6467","success":"#00BC7D","success-fg":"#00D492","warning":"#FE9A00","warning-fg":"#FFB900","info":"#2B7FFF","info-fg":"#51A2FF","terminal-cursor":"#B4CBFF"}
// dark muted/accent/border/input are white at 3/4/8/11% alpha; hex above is composited on #000
const ALPHA = {"muted":"#FFFFFF08","accent":"#FFFFFF0A","border":"#FFFFFF14","input":"#FFFFFF1C"}
const TYPE = [["2xs",11,16,400],["xs",12,16,400],["sm",14,20,400],["sm-medium",14,20,500],["base",16,24,400],["lg",18,28,600],["xl",20,28,600]]
const SPACE = [2,4,6,8,10,12,16,20,24,32,40]
const RADIUS = [["sm",4],["md",6],["lg",8],["xl",12],["2xl",16]]
const LAYOUT = [["sidebar",256,"resizable"],["sidebar-icon",48,"collapsed"],["topbar",52,"chat header"],["details-panel",280,"right panel"],["chat-max",736,"timeline + composer"],["gutter",12,"workspace edge"],["row-inset",10,"sidebar row"],["titlebar-ctl",28,"window buttons"]]

const hex = h => { const n = parseInt(h.slice(1, 7), 16); return { r: (n >> 16 & 255) / 255, g: (n >> 8 & 255) / 255, b: (n & 255) / 255 } }
const SANS = "Inter"
let MONO = "JetBrains Mono"
try { await figma.loadFontAsync({ family: MONO, style: "Regular" }); await figma.loadFontAsync({ family: MONO, style: "Medium" }) } catch (e) { MONO = "Roboto Mono"; await figma.loadFontAsync({ family: MONO, style: "Regular" }) }
for (const st of ["Regular", "Medium", "SemiBold"]) await figma.loadFontAsync({ family: SANS, style: st })

for (const n of [...figma.currentPage.children]) n.remove()
figma.currentPage.name = "Tokens"
for (const c of figma.variables.getLocalVariableCollections()) c.remove()

const col = figma.variables.createVariableCollection("Bunshn")
const light = col.modes[0].modeId; col.renameMode(light, "Latte")
const dark = col.addMode("Mocha"), t3l = col.addMode("Neutral Light"), t3d = col.addMode("Neutral Dark")
const vars = {}
for (const k of Object.keys(LIGHT)) {
  const v = figma.variables.createVariable("color/" + k, col, "COLOR")
  v.setValueForMode(light, hex(LIGHT[k])); v.setValueForMode(dark, hex(DARK[k])); v.setValueForMode(t3l, hex(NEUTRAL_LIGHT[k])); v.setValueForMode(t3d, hex(NEUTRAL_DARK[k])); vars[k] = v
}
for (const [n, px] of RADIUS) figma.variables.createVariable("radius/" + n, col, "FLOAT").setValueForMode(light, px)
for (const px of SPACE) figma.variables.createVariable("space/" + px, col, "FLOAT").setValueForMode(light, px)
for (const [n, px] of LAYOUT) figma.variables.createVariable("layout/" + n, col, "FLOAT").setValueForMode(light, px)

function text(parent, s, size, weight, color, family = SANS) {
  const t = figma.createText()
  t.fontName = { family, style: weight >= 600 ? "SemiBold" : weight >= 500 ? "Medium" : "Regular" }
  t.characters = s; t.fontSize = size; t.fills = [{ type: "SOLID", color: hex(color) }]
  parent.appendChild(t); return t
}
function frame(parent, name, dir, gap, pad) {
  const f = figma.createFrame(); f.name = name; f.layoutMode = dir; f.itemSpacing = gap
  f.paddingLeft = f.paddingRight = f.paddingTop = f.paddingBottom = pad
  f.primaryAxisSizingMode = "AUTO"; f.counterAxisSizingMode = "AUTO"; f.fills = []
  if (parent) parent.appendChild(f); return f
}

function sheet(name, P, modeId, x) {
  const s = frame(null, name, "VERTICAL", 32, 40); s.x = x; s.y = 0
  s.fills = [{ type: "SOLID", color: hex(P.background) }]
  s.setExplicitVariableModeForCollection(col, modeId)
  text(s, "Bunshn tokens · " + name, 20, 600, P.foreground)
  text(s, "Default theme: Catppuccin. Roles follow shadcn-style tokens. Colours are bound to the Bunshn collection (modes: Latte, Mocha, Neutral Light, Neutral Dark).", 12, 400, P["muted-fg"])

  // colours
  text(s, "Colour", 14, 600, P.foreground)
  const grid = frame(s, "colours", "HORIZONTAL", 12, 0); grid.layoutWrap = "WRAP"; grid.counterAxisSpacing = 12
  grid.resize(880, 10); grid.primaryAxisSizingMode = "FIXED"; grid.counterAxisSizingMode = "AUTO"; grid.clipsContent = false
  for (const k of Object.keys(P)) {
    const cell = frame(grid, k, "VERTICAL", 6, 0)
    const sw = figma.createRectangle(); sw.resize(160, 48); sw.cornerRadius = 8
    sw.fills = [figma.variables.setBoundVariableForPaint({ type: "SOLID", color: hex(P[k]) }, "color", vars[k])]
    sw.strokes = [{ type: "SOLID", color: hex(P.border) }]; sw.strokeWeight = 1
    cell.appendChild(sw)
    text(cell, k, 12, 500, P.foreground)
    text(cell, P[k] + "", 11, 400, P["muted-fg"], MONO)
  }

  // type
  text(s, "Type: " + SANS + " (UI) · " + MONO + " (code, terminal)", 14, 600, P.foreground)
  const ty = frame(s, "type", "VERTICAL", 10, 0)
  for (const [n, size, lh, w] of TYPE) {
    const row = frame(ty, n, "HORIZONTAL", 16, 0); row.counterAxisAlignItems = "CENTER"
    const l = text(row, `${n}  ${size}/${lh} · ${w}`, 11, 400, P["muted-fg"], MONO); l.textAutoResize = "NONE"; l.resize(170, 16)
    text(row, "Fix the reconnect race in the WS client", size, w, P.foreground)
  }
  const mr = frame(ty, "mono", "HORIZONTAL", 16, 0); mr.counterAxisAlignItems = "CENTER"
  const ml = text(mr, "mono  13/20 · 400", 11, 400, P["muted-fg"], MONO); ml.textAutoResize = "NONE"; ml.resize(170, 16)
  text(mr, "cargo run -p bunshn-server  # ws://127.0.0.1:7878", 13, 400, P.foreground, MONO)

  // spacing + radius
  text(s, "Spacing (4px base) · Radius", 14, 600, P.foreground)
  const sp = frame(s, "spacing", "HORIZONTAL", 16, 0); sp.counterAxisAlignItems = "MAX"
  for (const px of SPACE) {
    const c = frame(sp, "s" + px, "VERTICAL", 6, 0); c.counterAxisAlignItems = "CENTER"
    const r = figma.createRectangle(); r.resize(px, px); r.fills = [{ type: "SOLID", color: hex(P.primary) }]; c.appendChild(r)
    text(c, String(px), 11, 400, P["muted-fg"], MONO)
  }
  const rr = frame(s, "radius", "HORIZONTAL", 16, 0)
  for (const [n, px] of RADIUS) {
    const c = frame(rr, n, "VERTICAL", 6, 0); c.counterAxisAlignItems = "CENTER"
    const r = figma.createRectangle(); r.resize(56, 40); r.cornerRadius = px
    r.fills = [{ type: "SOLID", color: hex(P.card) }]; r.strokes = [{ type: "SOLID", color: hex(P.input) }]; r.strokeWeight = 1; c.appendChild(r)
    text(c, `${n} ${px}`, 11, 400, P["muted-fg"], MONO)
  }

  // layout
  text(s, "Layout", 14, 600, P.foreground)
  const lay = frame(s, "layout", "VERTICAL", 4, 0)
  for (const [n, px, note] of LAYOUT) text(lay, `${n.padEnd(14)} ${String(px).padStart(4)}px  ${note}`, 12, 400, P.foreground, MONO)
  return s
}
const a = sheet("Catppuccin Latte", LIGHT, light, 0)
sheet("Catppuccin Mocha", DARK, dark, a.width + 80)
return "ok"
