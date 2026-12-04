// Settings + onboarding + connect dialog. Needs lib.js. Build: see build-settings-onboarding.sh
// ---- local helpers (gpui-kit named) ----
function selectBox(parent, P, label, o = {}) { // gk:Select
  const s = frame(parent, o.name || "gk:Select", "HORIZONTAL", 6, [0, 10], { h: 32, w: o.w, cross: "CENTER", fill: P.background, stroke: P.input, r: RADIUS.md })
  if (o.icon) icon(s, o.icon, 14, P["muted-fg"])
  if (o.mono) mono(s, label, 13, P.foreground); else text(s, label, 13, 400, o.dim ? P["muted-fg"] : P.foreground)
  if (o.w) spacer(s)
  icon(s, "chevron-down", 14, P["muted-fg"]); return s
}
function switchCtl(parent, P, on, name = "gk:Switch") {
  const t = frame(parent, name, "HORIZONTAL", 0, 2, { w: 34, h: 20, fill: on ? P.primary : P.input, r: 10, cross: "CENTER", main: on ? "MAX" : "MIN" })
  dot(t, on ? P["primary-fg"] : P.background, 16, "thumb"); return t
}
function radioDot(parent, P, on, name = "gk:Radio") {
  const r = frame(parent, name, "HORIZONTAL", 0, 0, { w: 16, h: 16, r: 8, stroke: on ? P.primary : P.input, sw: on ? 1.5 : 1, cross: "CENTER", main: "CENTER", fill: P.background })
  if (on) dot(r, P.primary, 8, "dot"); return r
}
function stepperCtl(parent, P, val) { // gk:Stepper
  const s = frame(parent, "gk:Stepper", "HORIZONTAL", 0, 0, { h: 32, cross: "CENTER", fill: P.background, stroke: P.input, r: RADIUS.md })
  const b = (ic) => { const x = frame(s, "step", "HORIZONTAL", 0, 0, { w: 30, h: 32, cross: "CENTER", main: "CENTER" }); icon(x, ic, 14, P["muted-fg"]) }
  b("minus"); const v = frame(s, "value", "HORIZONTAL", 0, 0, { w: 44, h: 32, cross: "CENTER", main: "CENTER" }); text(v, val, 13, 500, P.foreground); b("plus"); return s
}
function inputField(parent, P, label, val, o = {}) { // gk:Form/Field + gk:Input
  const f = frame(parent, "gk:Form/Field", "VERTICAL", 6, 0, {}); fill(f, "w")
  text(f, label, 12, 500, P.foreground)
  const i = frame(f, o.name || "gk:Input", "HORIZONTAL", 6, [0, 10], { h: 34, cross: "CENTER", fill: P.background, stroke: P.input, r: RADIUS.md }); fill(i, "w")
  if (o.icon) icon(i, o.icon, 14, P["muted-fg"])
  if (o.mono) mono(i, val, 13, P.foreground); else text(i, val, 13, 400, P.foreground, o.mask ? { ls: 2 } : {})
  if (o.right) { spacer(i); icon(i, o.right, 14, P["muted-fg"]) }
  return f
}
function alertOk(parent, P, msg, name = "gk:Alert(success)") {
  const a = frame(parent, name, "HORIZONTAL", 8, [0, 12], { h: 36, cross: "CENTER", fill: P.success, opacity: 0.14, r: RADIUS.md }); fill(a, "w")
  icon(a, "circle-check", 15, P["success-fg"]); text(a, msg, 13, 500, P.foreground); return a
}
function settingRow(g, P, label, desc, ctl, o = {}) { // gk:Setting/SettingItem
  const r = frame(g, o.name || "gk:Setting/SettingItem", "HORIZONTAL", 16, [0, 16], { h: o.h || (desc ? 54 : 46), cross: "CENTER" }); fill(r, "w")
  const l = frame(r, "label", "VERTICAL", 1, 0, {}); fill(l, "w")
  text(l, label, 13, 500, P.foreground); if (desc) text(l, desc, 12, 400, P["muted-fg"])
  ctl(r); return r
}
function settingGroup(parent, P, title, name = "gk:Setting/SettingGroup") {
  const w = frame(parent, name, "VERTICAL", 8, 0, {}); fill(w, "w")
  text(w, title, 13, 600, P.foreground)
  const g = frame(w, "group", "VERTICAL", 0, 0, { fill: P.card, stroke: P.border, r: RADIUS.lg }); fill(g, "w")
  return g
}
const rowDiv = (g, P) => divider(g, P)

function miniTheme(parent, Q) { // tiny app preview painted with palette Q
  const m = frame(parent, "preview", "HORIZONTAL", 0, 0, { fill: Q.background, clip: true }); fill(m, "w"); m.layoutAlign = "STRETCH"
  const sb = frame(m, "sb", "VERTICAL", 4, 8, { w: 52, fill: Q.sidebar }); fill(sb, "h")
  rect(sb, "l", 28, 5, Q.accent, { r: 2 }); rect(sb, "l", 36, 5, Q["muted-fg"], { r: 2, opacity: 0.5 }); rect(sb, "l", 24, 5, Q["muted-fg"], { r: 2, opacity: 0.5 })
  const c = frame(m, "c", "VERTICAL", 6, 8, {}); fill(c, "w"); fill(c, "h")
  const b = frame(c, "b", "HORIZONTAL", 0, 0, { main: "MAX" }); fill(b, "w"); rect(b, "bubble", 54, 14, Q["message-surface"], { r: 6 })
  rect(c, "t", 70, 5, Q.foreground, { r: 2, opacity: 0.7 }); rect(c, "t", 52, 5, Q.foreground, { r: 2, opacity: 0.4 })
  spacer(c)
  const cm = frame(c, "composer", "HORIZONTAL", 0, [0, 4], { h: 16, cross: "CENTER", main: "MAX", fill: Q.card, stroke: Q.border, r: 6 }); fill(cm, "w")
  dot(cm, Q.primary, 8, "send")
  return m
}
function themeCard(parent, P, label, sub, kind, selected) { // gk:Radio card
  const c = frame(parent, "gk:Radio(theme card)", "VERTICAL", 0, 0, { fill: P.card, stroke: selected ? P.primary : P.border, sw: selected ? 2 : 1, r: RADIUS.lg, clip: true }); fill(c, "w")
  const pv = frame(c, "preview wrap", "HORIZONTAL", 0, 0, { h: 84, clip: true }); fill(pv, "w")
  if (kind === "system") {
    const a = frame(pv, "half", "HORIZONTAL", 0, 0, { clip: true, w: 116, h: 84 }); const m1 = miniTheme(a, THEMES.latte); m1.resize(232, 84); m1.layoutAlign = "INHERIT"; m1.layoutGrow = 0
    const b = frame(pv, "half", "HORIZONTAL", 0, 0, { clip: true, w: 116, h: 84, main: "MAX" }); const m2 = miniTheme(b, THEMES.mocha); m2.resize(232, 84); m2.layoutAlign = "INHERIT"; m2.layoutGrow = 0
  } else { const m = miniTheme(pv, THEMES[kind]); fill(m, "h") }
  const ft = frame(c, "label", "HORIZONTAL", 8, [0, 12], { h: 40, cross: "CENTER" }); fill(ft, "w")
  radioDot(ft, P, selected); const t = frame(ft, "t", "VERTICAL", 0, 0, {}); text(t, label, 13, 500, P.foreground); return c
}
function provRow(g, P, name, ico, status, model, on) {
  const r = frame(g, "gk:Setting/SettingItem(provider)", "HORIZONTAL", 12, [0, 16], { h: 58, cross: "CENTER" }); fill(r, "w")
  const av = frame(r, "gk:Avatar", "HORIZONTAL", 0, 0, { w: 30, h: 30, r: RADIUS.md, fill: P.accent, cross: "CENTER", main: "CENTER" }); icon(av, ico, 16, P.foreground)
  const l = frame(r, "label", "VERTICAL", 2, 0, {}); fill(l, "w"); text(l, name, 13, 500, P.foreground)
  const s = frame(l, "status", "HORIZONTAL", 6, 0, { cross: "CENTER" })
  if (status) { icon(s, "check", 13, P["success-fg"], { sw: 2.5 }); text(s, "Installed", 12, 500, P["success-fg"]); mono(s, status, 11.5, P["muted-fg"], { lh: 16 }) }
  else { dot(s, P["warning-fg"], 6); text(s, "Not found", 12, 500, P["warning-fg"]); text(s, "·", 12, 400, P["muted-fg"]); text(s, "Install docs", 12, 500, P.primary); icon(s, "external-link", 12, P.primary) }
  selectBox(r, P, model, { w: 190, dim: !status, name: "gk:Select(default model)" })
  switchCtl(r, P, on, "gk:Switch(enable)")
}

function settingsWindow(P, name, x, y) {
  const root = frame(null, name, "HORIZONTAL", 0, 0, { w: 1440, h: 900, fill: P.background, clip: true }); root.x = x; root.y = y; figma.currentPage.appendChild(root)
  const nav = frame(root, "gk:Sidebar(settings)", "VERTICAL", 0, 0, { w: LAYOUT.sidebar, fill: P.sidebar }); fill(nav, "h")
  const hd = frame(nav, "gk:Sidebar/Header", "HORIZONTAL", 8, [0, 8], { h: 48, cross: "CENTER" }); fill(hd, "w")
  const back = button(hd, P, "Back to threads", { icon: "arrow-left", name: "gk:Button(back to threads)", color: P["muted-fg"] })
  const items = [["settings", "General"], ["palette", "Appearance"], ["plug", "Providers"], ["brain", "Models"], ["keyboard", "Keybindings"], ["server", "Environments"], ["git-branch", "Git & worktrees"], ["sliders-horizontal", "Advanced"]]
  const c = frame(nav, "gk:Sidebar/Content", "VERTICAL", 2, [8, 8], {}); fill(c, "w")
  for (const [ic, lb] of items) {
    const sel = lb === "Appearance"
    const r = frame(c, "gk:Sidebar/MenuItem(" + lb + ")", "HORIZONTAL", 8, [0, 10], { h: 30, cross: "CENTER", r: RADIUS.md, fill: sel ? P.accent : null }); fill(r, "w")
    icon(r, ic, 15, sel ? P.foreground : P["muted-fg"]); text(r, lb, 13, sel ? 500 : 400, P.foreground)
  }
  spacer(nav); divider(nav, P)
  const ft = frame(nav, "gk:Sidebar/Footer", "HORIZONTAL", 6, [0, 16], { h: 36, cross: "CENTER" }); fill(ft, "w"); text(ft, "Bunshn 0.1.0", 11.5, 400, P["muted-fg"])
  divider(root, P, true)
  const sc = frame(root, "gk:Setting(page)", "VERTICAL", 0, [28, 0], { cross: "CENTER", clip: true }); fill(sc, "w"); fill(sc, "h")
  const col = frame(sc, "column", "VERTICAL", 20, 0, { w: 720 })
  const t = frame(col, "page header", "VERTICAL", 2, 0, {}); fill(t, "w"); text(t, "Appearance", 20, 600, P.foreground); text(t, "Theme, fonts and density for the Bunshn window.", 13, 400, P["muted-fg"])
  // theme
  const tw = frame(col, "gk:Setting/SettingGroup(theme)", "VERTICAL", 8, 0, {}); fill(tw, "w"); text(tw, "Theme", 13, 600, P.foreground)
  const tr = frame(tw, "gk:RadioGroup(theme)", "HORIZONTAL", 12, 0, {}); fill(tr, "w")
  themeCard(tr, P, "Catppuccin Latte", "", "latte", false); themeCard(tr, P, "Catppuccin Mocha", "", "mocha", true); themeCard(tr, P, "System", "", "system", false)
  // appearance rows
  const g = settingGroup(col, P, "Display")
  settingRow(g, P, "Alternate palette", "Catppuccin is the default; Neutral is zinc greys with a blue accent.", r => selectBox(r, P, "Catppuccin (default)", { w: 190, name: "gk:Select(palette)" })); rowDiv(g, P)
  settingRow(g, P, "UI font size", null, r => stepperCtl(r, P, "14 px")); rowDiv(g, P)
  settingRow(g, P, "Code font", null, r => selectBox(r, P, "JetBrains Mono", { w: 190, mono: true, name: "gk:Select(code font)" })); rowDiv(g, P)
  settingRow(g, P, "Reduce motion", null, r => switchCtl(r, P, false, "gk:Switch(reduce motion)")); rowDiv(g, P)
  settingRow(g, P, "Show timestamps", null, r => switchCtl(r, P, true, "gk:Switch(show timestamps)")); rowDiv(g, P)
  settingRow(g, P, "Density", null, r => {
    const rg = frame(r, "gk:RadioGroup(density)", "HORIZONTAL", 16, 0, { cross: "CENTER" })
    for (const [lb, on] of [["Compact", false], ["Comfortable", true]]) { const o = frame(rg, "gk:Radio", "HORIZONTAL", 6, 0, { cross: "CENTER" }); radioDot(o, P, on); text(o, lb, 13, on ? 500 : 400, P.foreground) }
  })
  // sidebar (Providers group moved out: it belongs on the Providers page)
  const sg = settingGroup(col, P, "Sidebar", "gk:Setting/SettingGroup(sidebar)")
  settingRow(sg, P, "Global orchestrator thread", "Pin a single thread across all projects at the top of the sidebar", r => switchCtl(r, P, true, "gk:Switch(global thread)")); rowDiv(sg, P)
  settingRow(sg, P, "Inbox: show a thread in", "A thread whose child needs you appears once, under Needs you", r => selectBox(r, P, "Most urgent section only (default)", { w: 250, name: "gk:Select(inbox sections)" })); rowDiv(sg, P)
  settingRow(sg, P, "Default grouping", null, r => selectBox(r, P, "Inbox", { w: 250, name: "gk:Select(default grouping)" })); rowDiv(sg, P)
  const ph = frame(sg, "gk:Setting/SubHeading(projects)", "HORIZONTAL", 0, [0, 16], { h: 30, cross: "CENTER", fill: P.muted }); fill(ph, "w")
  text(ph, "PROJECTS", 11, 500, P["muted-fg"]); rowDiv(sg, P)
  settingRow(sg, P, "New thread opens", "Ctrl+N in this project", r => {
    const k = frame(r, "controls", "HORIZONTAL", 8, 0, { cross: "CENTER" })
    selectBox(k, P, "bunshn", { icon: "folder-git-2", w: 110, name: "gk:Select(project)" })
    selectBox(k, P, "Default thread", { w: 150, name: "gk:Select(new thread opens)" })
  })
  return root
}

function stepsHint(parent, P) { // gk:Stepper(onboarding)
  const s = frame(parent, "gk:Stepper(onboarding)", "HORIZONTAL", 8, 0, { cross: "CENTER", main: "CENTER" })
  const step = (n, lb, st) => {
    const c = frame(s, "step", "HORIZONTAL", 6, 0, { cross: "CENTER" })
    const b = frame(c, "badge", "HORIZONTAL", 0, 0, { w: 18, h: 18, r: 9, cross: "CENTER", main: "CENTER", fill: st === "cur" ? P.primary : st === "done" ? P.success : null, opacity: st === "done" ? 0.2 : null, stroke: st === "todo" ? P.input : null })
    if (st === "done") icon(b, "check", 11, P["success-fg"], { sw: 3 }); else text(b, String(n), 10.5, 600, st === "cur" ? P["primary-fg"] : P["muted-fg"])
    text(c, lb, 12, st === "cur" ? 500 : 400, st === "todo" ? P["muted-fg"] : P.foreground)
  }
  const line = () => rect(s, "connector", 20, 1, P.input)
  step(1, "Connect", "cur"); line(); step(2, "Add project", "todo"); line(); step(3, "Start a thread", "todo")
  return s
}
function radioCard(parent, P, sel, name) {
  const c = frame(parent, "gk:Radio(card)", "VERTICAL", 0, 0, { fill: sel ? P.primary : P.background, opacity: sel ? 0.07 : null, stroke: sel ? P.primary : P.border, sw: sel ? 1.5 : 1, r: RADIUS.lg }); fill(c, "w")
  return c
}
function envCard(parent, P, o) {
  const c = frame(parent, "gk:Radio(card)", "VERTICAL", 0, 0, { fill: P.background, stroke: o.sel ? P.primary : P.border, sw: o.sel ? 1.5 : 1, r: RADIUS.lg }); fill(c, "w")
  const h = frame(c, "head", "HORIZONTAL", 12, [0, 14], { h: o.h || 60, cross: "CENTER" }); fill(h, "w")
  radioDot(h, P, o.sel)
  const av = frame(h, "gk:Avatar", "HORIZONTAL", 0, 0, { w: 32, h: 32, r: RADIUS.md, fill: P.accent, cross: "CENTER", main: "CENTER" }); icon(av, o.icon, 16, P.foreground)
  const t = frame(h, "t", "VERTICAL", 1, 0, {}); fill(t, "w"); text(t, o.title, 14, 600, P.foreground)
  const s = frame(t, "s", "HORIZONTAL", 6, 0, { cross: "CENTER" })
  if (o.ok) { dot(s, P.success, 7, "dot:running"); text(s, o.sub, 12, 400, P["muted-fg"], { family: MONO }) } else text(s, o.sub, 12, 400, P["muted-fg"])
  if (o.ok) badge(h, P, "Detected", { tone: "success" })
  return c
}
function remoteBody(c, P) {
  const b = frame(c, "gk:Form", "VERTICAL", 12, [12, 14, 14, 14], {}); fill(b, "w")
  inputField(b, P, "Address", "devbox.tail1234.ts.net:7878", { mono: true, icon: "server", name: "gk:Input(address)" })
  const tr = frame(b, "token row", "HORIZONTAL", 8, 0, { cross: "MAX" }); fill(tr, "w")
  const tf = inputField(tr, P, "Pairing token", "••••••••••••••", { icon: "key-round", mask: true, name: "gk:Input(token, masked)" }); tf.layoutAlign = "INHERIT"; tf.layoutGrow = 1
  button(tr, P, null, { variant: "outline", size: "md", icon: "eye", name: "gk:Button(icon) reveal token" })
  button(tr, P, "Pair", { variant: "primary", size: "md", icon: "link", name: "gk:Button(pair)" })
  const fp = frame(b, "fingerprint confirm", "HORIZONTAL", 10, 12, { cross: "MIN", fill: P.card, stroke: P.border, r: RADIUS.md }); fill(fp, "w")
  icon(fp, "shield-check", 18, P["success-fg"])
  const ft = frame(fp, "t", "VERTICAL", 3, 0, {}); fill(ft, "w")
  text(ft, "Server certificate", 12, 500, P.foreground)
  mono(ft, "SHA256:9f:3a:c1:…:e7:42", 12.5, P.foreground)
  text(ft, "Check this matches “bunshn-server pair” on the server", 12, 400, P["muted-fg"])
  alertOk(b, P, "Paired · bunshn-server 0.1.0 · 3 projects")
  return b
}

function onboarding(P, name, x, y) {
  const root = frame(null, name, "VERTICAL", 0, 0, { w: 1440, h: 900, fill: P.background, clip: true, cross: "CENTER", main: "CENTER" }); root.x = x; root.y = y; figma.currentPage.appendChild(root)
  const card = frame(root, "gk:Card(onboarding)", "VERTICAL", 14, 28, { w: 520, fill: P.card, stroke: P.border, r: RADIUS["2xl"] })
  const lg = frame(card, "logo", "HORIZONTAL", 10, 0, { cross: "CENTER" }); monogram(lg, P, "T", 32, "primary"); text(lg, "Bunshn", 18, 600, P.foreground)
  const hd = frame(card, "heading", "VERTICAL", 4, 0, {}); fill(hd, "w")
  text(hd, "Connect to an environment", 20, 600, P.foreground); text(hd, "Choose where Bunshn runs your coding agents.", 13, 400, P["muted-fg"])
  const rg = frame(card, "gk:RadioGroup(environment)", "VERTICAL", 10, 0, {}); fill(rg, "w")
  envCard(rg, P, { sel: false, icon: "laptop", title: "This computer", sub: "bunshn-server on 127.0.0.1:7878", ok: true })
  const rc = envCard(rg, P, { sel: true, icon: "server", title: "Remote server", sub: "Connect to a bunshn-server on another machine" })
  divider(rc, P); remoteBody(rc, P)
  envCard(rg, P, { sel: false, icon: "terminal", title: "SSH host", sub: "Run bunshn-server over SSH · no open ports" })
  const ac = frame(card, "actions", "HORIZONTAL", 8, 0, { cross: "CENTER" }); fill(ac, "w")
  text(ac, "You can add more later from the sidebar.", 12, 400, P["muted-fg"]); spacer(ac)
  button(ac, P, "Continue", { variant: "primary", size: "md", right: "arrow-right", name: "gk:Button(continue)" })
  divider(card, P)
  const hint = frame(card, "next hint", "VERTICAL", 8, 0, { cross: "CENTER" }); fill(hint, "w")
  stepsHint(hint, P); text(hint, "Add a project folder next", 12, 400, P["muted-fg"])
  return root
}

function segmented(parent, P, items, sel) { // gk:Segmented
  const g = frame(parent, "gk:Segmented", "HORIZONTAL", 2, 2, { h: 34, cross: "CENTER", fill: P.muted, stroke: P.border, r: RADIUS.md }); fill(g, "w")
  for (const lb of items) {
    const on = lb === sel
    const o = frame(g, "segment(" + lb + ")", "HORIZONTAL", 0, 0, { h: 28, cross: "CENTER", main: "CENTER", fill: on ? P.accent : null, r: RADIUS.sm }); fill(o, "w"); o.layoutAlign = "INHERIT"
    text(o, lb, 13, on ? 500 : 400, on ? P.foreground : P["muted-fg"])
  }
  return g
}
function connectDialog(P, name, x, y) {
  const root = frame(null, name, "VERTICAL", 0, 0, { w: 560, h: 560, fill: P.background, clip: true, cross: "CENTER", main: "CENTER" }); root.x = x; root.y = y; figma.currentPage.appendChild(root)
  const d = frame(root, "gk:Dialog(add environment)", "VERTICAL", 14, 20, { w: 520, fill: P.popover, stroke: P.border, r: RADIUS.xl })
  const h = frame(d, "gk:Dialog/Header", "HORIZONTAL", 0, 0, { cross: "MIN" }); fill(h, "w")
  const t = frame(h, "t", "VERTICAL", 2, 0, {}); fill(t, "w"); text(t, "Add environment", 16, 600, P.foreground); text(t, "Connect to a bunshn-server, or start one over SSH.", 13, 400, P["muted-fg"])
  button(h, P, null, { icon: "x", size: "xs", name: "gk:Button(icon) close" })
  segmented(d, P, ["Server", "SSH host"], "SSH host")
  const hf = frame(d, "gk:Form/Field(host)", "VERTICAL", 6, 0, {}); fill(hf, "w")
  text(hf, "Host", 12, 500, P.foreground)
  const sb = selectBox(hf, P, "you@devbox", { mono: true, icon: "terminal", w: 480, name: "gk:Select(host)" }); fill(sb, "w")
  text(hf, "From ~/.ssh/config", 12, 400, P["muted-fg"])
  const cf = inputField(d, P, "Remote command (optional)", "bunshn-server --stdio", { mono: true, name: "gk:Input(remote command)" })
  const n = frame(d, "gk:Alert(info)", "HORIZONTAL", 8, [10, 12], { cross: "MIN", fill: P.info, opacity: 0.12, r: RADIUS.md }); fill(n, "w")
  icon(n, "info", 15, P["info-fg"]); const nt = text(n, "Bunshn will start bunshn-server on the host over SSH. Nothing listens on the network.", 13, 400, P.foreground); nt.layoutGrow = 1; nt.textAutoResize = "HEIGHT"
  alertOk(d, P, "Connected over SSH · bunshn-server 0.1.0")
  const f = frame(d, "gk:Dialog/Footer", "HORIZONTAL", 8, 0, { cross: "CENTER" }); fill(f, "w")
  button(f, P, "Test connection", { variant: "outline", size: "md", icon: "plug-zap", name: "gk:Button(test connection)" }); spacer(f)
  button(f, P, "Cancel", { variant: "secondary", size: "md", name: "gk:Button(cancel)" }); button(f, P, "Add", { variant: "primary", size: "md", name: "gk:Button(add)" })
  return root
}
