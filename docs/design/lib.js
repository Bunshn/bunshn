// Bunshn design lib. Prepend to a screen script: cat lib.js screen.js | openpencil eval file.fig --stdin -w
// No top-level return. Side effects: font loading + a lazy read of gpui-kit Lucide SVGs (node:fs).
// Colours are always passed as hex strings taken from a palette P (THEMES.latte / THEMES.mocha). Never hard-code.

const THEMES = {
  latte: {"background":"#EFF1F5","foreground":"#4C4F69","card":"#E6E9EF","popover":"#E6E9EF","primary":"#1E66F5","primary-fg":"#EFF1F5","muted":"#E6E9EF","muted-fg":"#6C6F85","accent":"#CCD0DA","border":"#CCD0DA","input":"#BCC0CC","sidebar":"#E6E9EF","message-surface":"#CCD0DA","code-bg":"#DCE0E8","error":"#D20F39","error-fg":"#D20F39","success":"#40A02B","success-fg":"#40A02B","warning":"#DF8E1D","warning-fg":"#FE640B","info":"#209FB5","info-fg":"#1E66F5","terminal-cursor":"#DC8A78"},
  mocha: {"background":"#1E1E2E","foreground":"#CDD6F4","card":"#181825","popover":"#181825","primary":"#89B4FA","primary-fg":"#11111B","muted":"#181825","muted-fg":"#A6ADC8","accent":"#313244","border":"#313244","input":"#45475A","sidebar":"#181825","message-surface":"#313244","code-bg":"#11111B","error":"#F38BA8","error-fg":"#F38BA8","success":"#A6E3A1","success-fg":"#A6E3A1","warning":"#F9E2AF","warning-fg":"#FAB387","info":"#74C7EC","info-fg":"#89B4FA","terminal-cursor":"#F5E0DC"},
}
const TYPE = [["2xs",11,16,400],["xs",12,16,400],["sm",14,20,400],["sm-medium",14,20,500],["base",16,24,400],["lg",18,28,600],["xl",20,28,600]]
const SPACE = [2,4,6,8,10,12,16,20,24,32,40]
const RADIUS = { sm: 4, md: 6, lg: 8, xl: 12, "2xl": 16 }
const LAYOUT = { sidebar: 256, sidebarIcon: 48, topbar: 52, details: 280, chatMax: 736, gutter: 12, rowInset: 10, statusbar: 24 }

const hex = h => { const n = parseInt(h.slice(1, 7), 16); return { r: (n >> 16 & 255) / 255, g: (n >> 8 & 255) / 255, b: (n & 255) / 255 } }
const solid = (c, opacity) => opacity == null ? { type: "SOLID", color: hex(c) } : { type: "SOLID", color: hex(c), opacity }

const SANS = "Inter"
let MONO = "JetBrains Mono"
try { await figma.loadFontAsync({ family: MONO, style: "Regular" }); await figma.loadFontAsync({ family: MONO, style: "Medium" }) } catch (e) { MONO = "Roboto Mono"; await figma.loadFontAsync({ family: MONO, style: "Regular" }) }
for (const st of ["Regular", "Medium", "SemiBold"]) await figma.loadFontAsync({ family: SANS, style: st })

// Fill the parent's axis: fill(n,"w") / fill(n,"h"). Call after n is appended to an auto-layout parent.
function fill(n, axis) {
  const horiz = n.parent && n.parent.layoutMode === "HORIZONTAL"
  if ((axis === "w") === horiz) n.layoutGrow = 1; else n.layoutAlign = "STRETCH"
  return n
}

// text(parent, str, size, weight, color, o?)  o: {family, w (fixed width, wraps), align, lh, name, ls}
function text(parent, s, size, weight, color, o = {}) {
  const t = figma.createText()
  t.fontName = { family: o.family || SANS, style: weight >= 600 ? "SemiBold" : weight >= 500 ? "Medium" : "Regular" }
  t.characters = s; t.fontSize = size; t.fills = [solid(color)]
  t.lineHeight = { value: o.lh || Math.round(size * 1.45), unit: "PIXELS" }
  if (o.align) t.textAlignHorizontal = o.align
  if (o.name) t.name = o.name
  if (o.w) { t.textAutoResize = "HEIGHT"; t.resize(o.w, t.height) }
  if (parent) parent.appendChild(t)
  return t
}
const mono = (parent, s, size, color, o = {}) => text(parent, s, size, 400, color, { ...o, family: MONO })

// frame(parent, name, dir "HORIZONTAL"|"VERTICAL", gap, pad (n | [v,h] | [t,r,b,l]), o?)
// o: {fill, stroke, sw, r, w, h, cross ("CENTER"|"MAX"), main, clip, opacity}
function frame(parent, name, dir, gap, pad, o = {}) {
  const f = figma.createFrame(); f.name = name; f.layoutMode = dir; f.itemSpacing = gap || 0
  const p = Array.isArray(pad) ? (pad.length === 2 ? [pad[0], pad[1], pad[0], pad[1]] : pad) : [pad || 0, pad || 0, pad || 0, pad || 0]
  ;[f.paddingTop, f.paddingRight, f.paddingBottom, f.paddingLeft] = p
  f.primaryAxisSizingMode = "AUTO"; f.counterAxisSizingMode = "AUTO"; f.fills = []; f.clipsContent = !!o.clip
  if (o.w != null || o.h != null) {
    f.resize(o.w ?? f.width, o.h ?? f.height)
    const H = dir === "HORIZONTAL"
    if (o.w != null) { if (H) f.primaryAxisSizingMode = "FIXED"; else f.counterAxisSizingMode = "FIXED" } else { if (H) f.primaryAxisSizingMode = "AUTO"; else f.counterAxisSizingMode = "AUTO" }
    if (o.h != null) { if (H) f.counterAxisSizingMode = "FIXED"; else f.primaryAxisSizingMode = "FIXED" } else { if (H) f.counterAxisSizingMode = "AUTO"; else f.primaryAxisSizingMode = "AUTO" }
  }
  if (o.cross) f.counterAxisAlignItems = o.cross
  if (o.main) f.primaryAxisAlignItems = o.main
  if (o.fill) f.fills = [solid(o.fill, o.opacity)]
  if (o.stroke) { f.strokes = [solid(o.stroke)]; f.strokeWeight = o.sw || 1; f.strokeAlign = "INSIDE" }
  if (o.r != null) f.cornerRadius = o.r
  if (parent) parent.appendChild(f)
  return f
}

// rect(parent, name, w, h, fill, o?)  o: {r, stroke, sw, opacity}
function rect(parent, name, w, h, fillc, o = {}) {
  const r = figma.createRectangle(); r.name = name; r.resize(w, h)
  r.fills = fillc ? [solid(fillc, o.opacity)] : []
  if (o.r != null) r.cornerRadius = o.r
  if (o.stroke) { r.strokes = [solid(o.stroke)]; r.strokeWeight = o.sw || 1; r.strokeAlign = "INSIDE" }
  if (parent) parent.appendChild(r)
  return r
}
const spacer = (parent) => { const s = rect(parent, "spacer", 1, 1, null); s.layoutGrow = 1; return s }
const dot = (parent, color, size = 8, name = "dot") => { const e = figma.createEllipse(); e.name = name; e.resize(size, size); e.fills = [solid(color)]; parent.appendChild(e); return e }

// divider(parent, P, vertical?)  1px line in a layout; stretches across the cross axis.
function divider(parent, P, vertical = false) {
  const r = rect(parent, "gk:Separator", 1, 1, P.border)
  if (vertical) { r.layoutAlign = "STRETCH"; r.resize(1, 1) } else { r.layoutAlign = "STRETCH"; r.resize(1, 1) }
  return r
}

// icon(parent, name, size, color, o?)  gpui-kit Lucide SVG, read at runtime. o: {sw (stroke width in 24-grid, default 2), fill}
let _iconDir = null; const _svg = {}; const MISSING_ICONS = []
async function _fsMod() { return await import("node:fs") }
const _fs = await _fsMod()
function _findIconDir() {
  if (_iconDir) return _iconDir
  const root = (process.env.CARGO_HOME || (process.env.USERPROFILE || process.env.HOME) + "/.cargo").replace(/\\/g, "/") + "/registry/src/"
  for (const d of _fs.readdirSync(root)) { const p = root + d + "/gpui-kit-assets-0.12.0/assets/icons/"; if (_fs.existsSync(p)) return (_iconDir = p) }
  throw new Error("gpui-kit-assets-0.12.0 icons not found")
}
function icon(parent, name, size = 16, color = "#000000", o = {}) {
  const f = _findIconDir() + name + ".svg"
  if (!_svg[name]) { if (!_fs.existsSync(f)) { MISSING_ICONS.push(name); return rect(parent, "icon:" + name + " (missing)", size, size, color, { r: 3 }) } _svg[name] = _fs.readFileSync(f, "utf8") }
  let s = _svg[name].replace(/currentColor/g, color)
  s = s.replace('width="24"', `width="${size}"`).replace('height="24"', `height="${size}"`).replace('stroke-width="2"', `stroke-width="${o.sw || 2}"`)
  if (o.fill) s = s.replace('fill="none"', `fill="${o.fill}"`)
  const n = figma.createNodeFromSvg(s); n.name = "icon:" + name
  if ("fills" in n) n.fills = []   // SVG import gives the wrapper an opaque fill; clear it
  if (parent) parent.appendChild(n)
  return n
}

// button(parent, P, label|null, o?)  o: {variant "primary"|"secondary"|"outline"|"ghost", size "xs"|"sm"|"md", icon, right (icon name), active, round, kbd, color}
// label=null + icon => icon-only square. Returns gk:Button frame.
function button(parent, P, label, o = {}) {
  const v = o.variant || "ghost", h = { xs: 24, sm: 28, md: 32 }[o.size || "sm"], fs = o.size === "xs" ? 12 : 13
  const fg = o.color || (v === "primary" ? P["primary-fg"] : P.foreground)
  const bg = v === "primary" ? P.primary : v === "secondary" ? P.accent : o.active ? P.accent : v === "outline" ? P.card : null
  const iconOnly = label == null
  const b = frame(parent, o.name || "gk:Button", "HORIZONTAL", 6, iconOnly ? 0 : [0, o.size === "xs" ? 8 : 10], { h, w: iconOnly ? h : undefined, cross: "CENTER", main: "CENTER", fill: bg, r: o.round ? h / 2 : RADIUS.md, stroke: v === "outline" ? P.input : null })
  if (o.icon) icon(b, o.icon, iconOnly ? 16 : 14, fg, { fill: o.iconFill })
  if (!iconOnly) text(b, label, fs, 500, fg, { name: "label" })
  if (o.kbd) kbd(b, P, o.kbd)
  if (o.right) icon(b, o.right, 12, v === "primary" ? fg : P["muted-fg"])
  return b
}

// kbd(parent, P, label)
function kbd(parent, P, label) {
  const k = frame(parent, "gk:Kbd", "HORIZONTAL", 0, [0, 5], { h: 18, cross: "CENTER", main: "CENTER", fill: P.muted, stroke: P.border, r: RADIUS.sm })
  text(k, label, 10.5, 500, P["muted-fg"]); return k
}

// badge(parent, P, label, o?)  o: {tone "muted"|"primary"|"success"|"warning"|"error"|"info"|"outline", dot}
function badge(parent, P, label, o = {}) {
  const t = o.tone || "muted"
  const col = { muted: P["muted-fg"], primary: P.primary, success: P["success-fg"], warning: P["warning-fg"], error: P["error-fg"], info: P["info-fg"], outline: P.foreground }[t]
  const b = frame(parent, "gk:Badge", "HORIZONTAL", 4, [0, 6], { h: 18, cross: "CENTER", main: "CENTER", r: 9,
    fill: t === "outline" ? null : (t === "muted" ? P.accent : col), opacity: t === "muted" ? null : 0.16, stroke: t === "outline" ? P.input : null })
  if (o.dot) dot(b, col, 6)
  text(b, label, 11, 500, col); return b
}

// monogram tile: letter on tinted square (project avatars)
function monogram(parent, P, letter, size = 18, tone = "primary") {
  const m = frame(parent, "gk:Avatar", "HORIZONTAL", 0, 0, { w: size, h: size, cross: "CENTER", main: "CENTER", fill: P[tone] || tone, r: Math.round(size * 0.28), opacity: 0.2 })
  text(m, letter, Math.round(size * 0.58), 600, P[tone] || tone); return m
}

// seedClear(): empty the current page (removes the import seed node and anything else)
function seedClear() { for (const n of [...figma.currentPage.children]) n.remove() }
