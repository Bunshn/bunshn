// Main window function (no side effects). Build: cat lib.js main-window.js build-main-window.js | openpencil eval main-window.fig --stdin -w
// mainWindow(P, name, x, y) -> root frame (1440x900). Overlays: find parts with root.findOne(n => n.name === "gk:Dock(details)") etc.

// ---- Sidebar. sidebar(body, P, mode) mode: "inbox" (default) | "projects" | "environment" | "none"
const SB_PROJ = {
  tern: { l: "T", tone: "primary", name: "tern", env: "Local", remote: false },
  godot: { l: "G", tone: "success", name: "godot-game", env: "devbox", remote: true },
  dot: { l: "D", tone: "warning-fg", name: "dotfiles", env: "Local", remote: false },
}
const SB_PROV = { claude: "sparkles", codex: "bot", opencode: "code" }
const SB_THREADS = [ // by recent activity
  { p: "tern", t: "Fix WS reconnect race", time: "now", st: "work", prov: "claude", wt: 0, br: "main", sel: 1 },
  { p: "tern", t: "Shell tool approvals", time: "3m", st: "ask", prov: "codex", wt: 1, br: "wt/approvals", pr: ["42", "open"] },
  { p: "godot", t: "Fix chunk loader stutter", time: "12m", st: "work", prov: "opencode", wt: 0, br: "fix/chunk-loader-stutter", pr: ["118", "open"] },
  { p: "tern", t: "Composer as Textarea", time: "1h", st: "unread", prov: "claude", wt: 0, br: "main" },
  { p: "tern", t: "Diff panel wiring", time: "2h", st: null, prov: "opencode", wt: 1, br: "wt/diff-panel", pr: ["39", "merged"] },
  { p: "tern", t: "Bump gpui-kit to 0.12", time: "1d", st: null, prov: "claude", wt: 0, br: "main" },
  { p: "godot", t: "Prune recent worktrees", time: "1d", st: null, prov: "claude", wt: 0, br: "main" },
  { p: "godot", t: "Enemy AI pathing", time: "3d", st: null, prov: "codex", wt: 1, br: "wt/enemy-ai", pr: ["112", "merged"] },
  { p: "dot", t: "Add WezTerm config", time: "4d", st: null, prov: "claude", wt: 0, br: "main" },
]

function sbRow(parent, P, o) { // generic row: {icon, iconColor, selected, name}
  const r = frame(parent, o.name || "gk:Sidebar/MenuItem", "HORIZONTAL", 8, [0, 8], { h: 28, cross: "CENTER", r: RADIUS.md, fill: o.selected ? P.accent : null })
  fill(r, "w")
  if (o.icon) icon(r, o.icon, 14, o.iconColor || P["muted-fg"])
  return r
}

function sbEnvChip(parent, P, pr, withIcon) { // tiny muted tag
  const c = frame(parent, "gk:Tag(env)", "HORIZONTAL", 3, [0, 4], { h: 15, cross: "CENTER", stroke: P.input, r: 3 })
  if (withIcon || pr.remote) icon(c, pr.remote ? "globe" : "laptop", 9, P["muted-fg"])
  if (!withIcon) text(c, pr.env, 10, 500, P["muted-fg"], { lh: 13 })
  return c
}

// o: {lp (left padding), chip: "name" | "env" (project name chip; "env" adds env icon)}
function sbThread(parent, P, th, o) {
  const lp = o.lp, W = 240
  const row = frame(parent, "gk:Sidebar/MenuItem(thread)", "VERTICAL", 1, [5, 8, 5, lp], { h: 44, r: RADIUS.md, fill: th.sel ? P.accent : null }); fill(row, "w")
  const l1 = frame(row, "line1", "HORIZONTAL", 6, 0, { h: 18, cross: "CENTER" }); fill(l1, "w")
  const slot = frame(l1, "status", "HORIZONTAL", 0, 0, { w: 14, h: 14, cross: "CENTER", main: "CENTER" })
  if (th.st === "work") icon(slot, "loader-circle", 14, P.primary)
  else if (th.st === "ask") dot(slot, P["warning-fg"], 8, "dot:needs-approval")
  else if (th.st === "unread") dot(slot, P.primary, 8, "dot:unread")
  const tw = W - lp - 8 - 14 - 6 - 6 - 24
  const tt = text(l1, th.t, 13, th.sel || th.st === "unread" ? 500 : 400, P.foreground, { name: "title" })
  tt.textAutoResize = "NONE"; tt.resize(tw, 18); tt.textTruncation = "ENDING"
  spacer(l1)
  text(l1, th.time, 11, 400, P["muted-fg"], { w: 24, align: "RIGHT", name: "time", lh: 16 })
  const avail = W - lp - 8 - 20
  const l2 = frame(row, "line2", "HORIZONTAL", 5, [0, 0, 0, 20], { h: 16, cross: "CENTER" }); fill(l2, "w")
  icon(l2, SB_PROV[th.prov], 11, P["muted-fg"]).name = "icon:provider"
  const pr = SB_PROJ[th.p]
  if (o.chip) {
    const c = frame(l2, "gk:Tag(project)", "HORIZONTAL", 3, [0, 4], { h: 15, cross: "CENTER", fill: P.muted, stroke: P.input, r: 3 })
    if (o.chip === "env") icon(c, pr.remote ? "globe" : "laptop", 9, P["muted-fg"])
    text(c, pr.name, 10, 500, P["muted-fg"], { lh: 13 })
  }
  const bg = frame(l2, "branch", "HORIZONTAL", 3, 0, { cross: "CENTER" })
  icon(bg, th.wt ? "folder-git-2" : "git-branch", 11, P["muted-fg"])
  const bt = text(bg, th.br, 11, 400, P["muted-fg"], { lh: 14 })
  let prT = null
  if (th.pr) {
    const merged = th.pr[1] === "merged", col = merged ? P.primary : P["success-fg"]
    const pb = frame(l2, "gk:Badge(pr)", "HORIZONTAL", 2, 0, { cross: "CENTER" })
    icon(pb, merged ? "git-merge" : "git-pull-request", 11, col)
    prT = text(pb, "#" + th.pr[0], 11, 500, col, { lh: 14 })
  }
  const total = () => l2.children.reduce((s, c) => s + c.width, 0) + 5 * (l2.children.length - 1)
  const room = () => avail - (total() - bt.width)
  if (prT && room() < 60) { prT.remove(); if (room() < 40) bt.visible = bt.visible } // drop PR number text before shrinking the branch
  const bw = Math.min(bt.width, Math.max(24, room()))
  if (bw < bt.width) { bt.textAutoResize = "NONE"; bt.resize(bw, 14); bt.textTruncation = "ENDING" }
  return row
}

function sbProject(parent, P, k, open, cnt, o = {}) { // project header row
  const pr = SB_PROJ[k]
  const p = sbRow(parent, P, { name: "gk:Tree/Item(project)" })
  p.itemSpacing = 6; if (o.lp != null) p.paddingLeft = o.lp
  icon(p, open ? "chevron-down" : "chevron-right", 12, P["muted-fg"]).name = "chevron"
  monogram(p, P, pr.l, 16, pr.tone); text(p, pr.name, 13, 500, P.foreground)
  if (!o.noEnv) sbEnvChip(p, P, pr, false)
  spacer(p); text(p, String(cnt), 12, 400, P["muted-fg"])
  return p
}

function sbLabel(parent, P, label, o = {}) { // section label, optional leading dot color + count
  const h = frame(parent, "gk:Sidebar/GroupLabel", "HORIZONTAL", 6, [0, 8], { h: 24, cross: "CENTER" }); fill(h, "w")
  if (o.dot) dot(h, o.dot, 6)
  text(h, label, 11, 500, P["muted-fg"]); spacer(h)
  if (o.count != null) text(h, String(o.count), 11, 400, P["muted-fg"])
  return h
}

function sbEnv(parent, P, label, remote, cnt) { // environment header
  const h = frame(parent, "gk:Tree/Item(environment)", "HORIZONTAL", 6, [0, 8], { h: 26, cross: "CENTER" }); fill(h, "w")
  dot(h, P.success, 7, "dot:connected")
  text(h, label, 12, 600, P.foreground)
  if (remote) text(h, "· remote", 12, 400, P["muted-fg"])
  spacer(h); icon(h, remote ? "server" : "laptop", 12, P["muted-fg"]); text(h, String(cnt), 11, 400, P["muted-fg"])
  return h
}

function sidebar(body, P, mode = "inbox") {
  const sb = frame(body, "gk:Sidebar", "VERTICAL", 0, 0, { w: LAYOUT.sidebar, fill: P.sidebar }); fill(sb, "h")
  const hd = frame(sb, "gk:Sidebar/Header", "HORIZONTAL", 8, [0, 12], { h: 44, cross: "CENTER" }); fill(hd, "w")
  monogram(hd, P, "T", 20, "primary")
  text(hd, "Tern", 14, 600, P.foreground)
  spacer(hd)
  button(hd, P, null, { icon: "square-pen", name: "gk:Button(icon) new-thread Ctrl+N" })
  button(hd, P, null, { icon: "search", name: "gk:Button(icon) search Ctrl+K" })
  const ctl = frame(sb, "gk:Sidebar/Controls", "VERTICAL", 8, [2, 8, 8, 8], {}); fill(ctl, "w")
  const sel = frame(ctl, "gk:Select(group)", "HORIZONTAL", 6, [0, 8], { h: 26, cross: "CENTER", r: RADIUS.md, fill: P.background, stroke: P.input }); fill(sel, "w")
  const lbl = { projects: "Projects", environment: "Environment", inbox: "Inbox", none: "None" }[mode]
  text(sel, "Group:", 12, 400, P["muted-fg"]); text(sel, lbl, 12, 500, P.foreground); spacer(sel); icon(sel, "chevron-down", 13, P["muted-fg"])
  const chips = frame(ctl, "gk:Tag(filters)", "HORIZONTAL", 1, 0, {}); fill(chips, "w")
  const chip = (nm, label, cnt, o = {}) => {
    const c = frame(chips, "gk:Tag(filter " + nm + ")", "HORIZONTAL", 3, [0, 4], { h: 22, cross: "CENTER", r: 11, fill: o.active ? P.accent : null })
    if (o.lead === "spin") icon(c, "loader-circle", 11, P.primary)
    if (o.lead === "dot") dot(c, P["warning-fg"], 6, "dot:needs-approval")
    const s = label + " " + cnt
    const t = text(c, s, 10, o.active ? 600 : 500, o.active ? P.foreground : P["muted-fg"], { lh: 14 })
    t.setRangeFills(label.length + 1, s.length, [solid(P["muted-fg"])])
  }
  chip("All", "All", 22, { active: 1 }); chip("Working", "Working", 2, { lead: "spin" }); chip("Needs you", "Needs you", 1, { lead: "dot" }); chip("Settled", "Settled", 14)
  const sec = frame(sb, "gk:Sidebar/Content", "VERTICAL", 1, [4, 8], {}); fill(sec, "w")
  const list = frame(sec, "gk:VirtualList(threads)", "VERTICAL", 1, 0, {}); fill(list, "w")
  const TH = (pred) => SB_THREADS.filter(pred)
  if (mode === "projects") {
    sbProject(list, P, "tern", true, 5); for (const t of TH(t => t.p === "tern")) sbThread(list, P, t, { lp: 20 })
    sbProject(list, P, "godot", true, 3); for (const t of TH(t => t.p === "godot")) sbThread(list, P, t, { lp: 20 })
    sbProject(list, P, "dot", false, 1)
  } else if (mode === "environment") {
    sbEnv(list, P, "Local", false, 6)
    sbProject(list, P, "tern", true, 5, { noEnv: 1, lp: 16 }); for (const t of TH(t => t.p === "tern")) sbThread(list, P, t, { lp: 28 })
    sbProject(list, P, "dot", false, 1, { noEnv: 1, lp: 16 })
    rect(list, "gap", 1, 6, null)
    sbEnv(list, P, "devbox", true, 3)
    sbProject(list, P, "godot", true, 3, { noEnv: 1, lp: 16 }); for (const t of TH(t => t.p === "godot")) sbThread(list, P, t, { lp: 28 })
  } else if (mode === "inbox") {
    const grp = (label, dc, pred) => { const ts = TH(pred); sbLabel(list, P, label, { dot: dc, count: ts.length }); for (const t of ts) sbThread(list, P, t, { lp: 8, chip: "name" }); rect(list, "gap", 1, 6, null) }
    grp("Needs you", P["warning-fg"], t => t.st === "ask")
    grp("Working", P.primary, t => t.st === "work")
    grp("Recent", null, t => t.st !== "ask" && t.st !== "work")
  } else {
    for (const t of SB_THREADS) sbThread(list, P, t, { lp: 8, chip: "env" })
  }
  spacer(sb)
  divider(sb, P)
  const ft = frame(sb, "gk:Sidebar/Footer", "VERTICAL", 0, 8, {}); fill(ft, "w")
  const r = sbRow(ft, P, { icon: "settings", name: "gk:Sidebar/MenuItem(Settings)" }); text(r, "Settings", 13, 400, P.foreground); spacer(r); kbd(r, P, "Ctrl+,")
  return sb
}


function termLine(parent, P, segs) {
  const l = frame(parent, "line", "HORIZONTAL", 0, 0, { cross: "CENTER", h: 18 })
  for (const [s, c] of segs) mono(l, s, 13, c, { lh: 18 })
  return l
}

function terminal(col, P) {
  const d = frame(col, "gk:Dock(terminal)", "VERTICAL", 0, 0, { h: 220, fill: P["code-bg"] }); fill(d, "w")
  const tabs = frame(d, "gk:Tab(bar)", "HORIZONTAL", 4, [0, 8], { h: 32, cross: "CENTER" }); fill(tabs, "w")
  const tab = frame(tabs, "gk:Tab", "HORIZONTAL", 6, [0, 10], { h: 24, cross: "CENTER", fill: P.accent, r: RADIUS.md })
  icon(tab, "terminal", 13, P["muted-fg"]); text(tab, "Terminal 1", 12, 500, P.foreground); icon(tab, "x", 12, P["muted-fg"])
  button(tabs, P, null, { icon: "plus", size: "xs", name: "gk:Button(icon) new-terminal" })
  spacer(tabs); button(tabs, P, null, { icon: "x", size: "xs", name: "gk:Button(icon) close-terminal" })
  divider(d, P)
  const out = frame(d, "custom:TerminalView", "VERTICAL", 0, [8, 14], {}); fill(out, "w"); fill(out, "h")
  const path = "PS D:\\Projects\\Tern>"
  termLine(out, P, [[path, P.success], [" cargo build -p tern-server", P.foreground]])
  termLine(out, P, [["   Compiling", P.success], [" tern-proto v0.1.0 (D:\\Projects\\Tern\\crates\\tern-proto)", P["muted-fg"]]])
  termLine(out, P, [["   Compiling", P.success], [" tern-server v0.1.0 (D:\\Projects\\Tern\\crates\\tern-server)", P["muted-fg"]]])
  termLine(out, P, [["warning", P["warning-fg"]], [": unused import: `std::time::Duration`", P.foreground]])
  termLine(out, P, [["  --> ", P.info], ["crates\\tern-server\\src\\ws.rs:4:5", P["muted-fg"]]])
  termLine(out, P, [["    Finished", P.success], [" `dev` profile [unoptimized + debuginfo] target(s) in 6.42s", P["muted-fg"]]])
  const pl = termLine(out, P, [[path, P.success], [" ", P.foreground]])
  rect(pl, "cursor", 8, 16, P["terminal-cursor"])
  return d
}

function composer(col, P) {
  const wrap = frame(col, "gk:Input/Textarea(wrap)", "VERTICAL", 0, [0, 0, 14, 0], { cross: "CENTER" }); fill(wrap, "w")
  const inner = frame(wrap, "composer", "VERTICAL", 6, 0, { w: LAYOUT.chatMax })
  const card = frame(inner, "gk:Input/Textarea", "VERTICAL", 6, [12, 12, 10, 14], { fill: P.card, stroke: P.border, r: RADIUS["2xl"] }); fill(card, "w")
  const ta = frame(card, "textarea", "HORIZONTAL", 0, [2, 0, 10, 0], {}); fill(ta, "w")
  text(ta, "Ask anything, @ to mention files, / for commands", 14, 400, P["muted-fg"])
  const ft = frame(card, "footer", "HORIZONTAL", 2, 0, { cross: "CENTER", h: 28 }); fill(ft, "w")
  button(ft, P, "Claude Opus 4.5", { icon: "sparkles", right: "chevron-down", name: "gk:Select(model)" })
  button(ft, P, "High", { right: "chevron-down", name: "gk:Select(effort)" })
  button(ft, P, "Supervised", { icon: "shield-check", right: "chevron-down", name: "gk:Select(permission-mode)" })
  const plan = frame(ft, "gk:Switch(plan)", "HORIZONTAL", 6, [0, 10], { h: 28, cross: "CENTER" })
  const trk = frame(plan, "track", "HORIZONTAL", 0, 2, { w: 24, h: 14, fill: P.input, r: 7, cross: "CENTER" })
  dot(trk, P.background, 10, "thumb"); text(plan, "Plan", 13, 500, P["muted-fg"])
  spacer(ft)
  const stop = button(ft, P, null, { icon: "square", variant: "outline", iconFill: P.foreground, name: "gk:Button(icon) stop" })
  stop.itemSpacing = 0; stop.children[0].resize(12, 12)
  const send = button(ft, P, null, { icon: "arrow-up", variant: "primary", round: true, name: "gk:Button(icon) send" })
  ft.itemSpacing = 6
  const sub = frame(inner, "workspace row", "HORIZONTAL", 2, [0, 4], { cross: "CENTER" }); fill(sub, "w")
  button(sub, P, "Local", { icon: "laptop", right: "chevron-down", size: "xs", color: P["muted-fg"], name: "gk:Select(workspace)" })
  button(sub, P, "main", { icon: "git-branch", right: "chevron-down", size: "xs", color: P["muted-fg"], name: "gk:Select(branch)" })
  button(sub, P, "New worktree", { icon: "plus", size: "xs", color: P["muted-fg"], name: "gk:Button(new-worktree)" })
  return wrap
}

function timeline(col, P) {
  const sc = frame(col, "gk:MessageScroller", "VERTICAL", 0, [20, 0], { cross: "CENTER", clip: true }); fill(sc, "w"); fill(sc, "h")
  const vl = frame(sc, "gk:VirtualList(messages)", "VERTICAL", 18, 0, { w: LAYOUT.chatMax })
  // user bubble
  const ur = frame(vl, "user message", "HORIZONTAL", 0, 0, { main: "MAX" }); fill(ur, "w")
  const bub = frame(ur, "gk:Bubble", "HORIZONTAL", 0, [10, 14], { fill: P["message-surface"], r: 16 })
  text(bub, "The WS client sometimes drops the first frame after a reconnect. Can you find the race and fix it?", 14, 400, P.foreground, { w: 420 })
  // work log
  const wl = frame(vl, "gk:Collapsible(work log)", "VERTICAL", 2, 0, {}); fill(wl, "w")
  const wh = frame(wl, "gk:Collapsible/Trigger", "HORIZONTAL", 6, 0, { h: 22, cross: "CENTER" })
  icon(wh, "chevron-down", 14, P["muted-fg"]); text(wh, "Worked for 38s", 12, 500, P["muted-fg"]); text(wh, "4 steps", 12, 400, P["muted-fg"])
  const logRow = (ic, segs, extra) => {
    const r = frame(wl, "work log row", "HORIZONTAL", 6, [0, 0, 0, 20], { h: 22, cross: "CENTER" })
    icon(r, ic, 13, P["muted-fg"])
    for (const [s, m] of segs) m ? mono(r, s, 12, P.foreground, { lh: 16 }) : text(r, s, 12, 400, P["muted-fg"])
    if (extra) { text(r, "+24", 12, 500, P["success-fg"]); text(r, "\u22126", 12, 500, P["error-fg"]) }
  }
  logRow("file-text", [["Read 3 files"]])
  logRow("search", [["Searched "], ["reconnect", 1], [" in "], ["crates/", 1]])
  logRow("file-pen", [["Edited "], ["crates/tern-server/src/ws.rs", 1]], true)
  logRow("terminal", [["Ran "], ["cargo test -p tern-server", 1]])
  // assistant reply
  const as = frame(vl, "gk:TextView(markdown)", "VERTICAL", 8, 0, {}); fill(as, "w")
  text(as, "Root cause", 16, 600, P.foreground, { w: 736 })
  text(as, "The reader task is spawned before the new sink is installed, so the first outbound frame is dropped. Fix:", 14, 400, P.foreground, { w: 736, lh: 21 })
  for (const li of ["Install the sink under the connection lock, then spawn the reader", "Buffer outbound frames in a bounded queue while reconnecting"]) {
    const r = frame(as, "list item", "HORIZONTAL", 8, [0, 0, 0, 6], {}); text(r, "\u2022", 14, 400, P["muted-fg"]); text(r, li, 14, 400, P.foreground, { w: 700, lh: 21 })
  }
  const cb = frame(as, "gk:TextView(markdown)/CodeBlock", "VERTICAL", 0, [10, 14], { fill: P["code-bg"], stroke: P.border, r: RADIUS.lg }); fill(cb, "w")
  mono(cb, "let sink = self.install_sink(conn).await;", 12.5, P.foreground, { lh: 19 })
  mono(cb, "self.reader = tokio::spawn(read_loop(conn, sink.clone()));", 12.5, P.foreground, { lh: 19 })
  // working
  const wk = frame(vl, "gk:Shimmer(working)", "HORIZONTAL", 8, 0, { h: 22, cross: "CENTER" })
  icon(wk, "loader-circle", 14, P.primary); text(wk, "Working for 14s", 13, 400, P["muted-fg"])
  return sc
}

function header(col, P) {
  const h = frame(col, "gk:Toolbar(chat header)", "HORIZONTAL", 8, [0, 16], { h: LAYOUT.topbar, cross: "CENTER" }); fill(h, "w")
  text(h, "Fix reconnect race in WS client", 14, 600, P.foreground)
  const chip = (ic, label, nm) => { const c = frame(h, nm, "HORIZONTAL", 4, [0, 7], { h: 22, cross: "CENTER", stroke: P.border, r: RADIUS.md }); icon(c, ic, 12, P["muted-fg"]); text(c, label, 12, 500, P["muted-fg"]) }
  chip("folder-git-2", "tern", "gk:Badge(project)"); chip("git-branch", "main", "gk:Badge(branch)")
  spacer(h)
  button(h, P, null, { icon: "code-xml", name: "gk:Button(icon) open-in-editor" })
  button(h, P, null, { icon: "git-commit-horizontal", name: "gk:Button(icon) git" })
  button(h, P, null, { icon: "terminal", active: true, name: "gk:Button(icon) toggle-terminal Ctrl+J" })
  button(h, P, null, { icon: "diff", name: "gk:Button(icon) toggle-diff" })
  button(h, P, null, { icon: "panel-right", active: true, name: "gk:Button(icon) toggle-details" })
  return h
}

function details(body, P) {
  const d = frame(body, "gk:Dock(details)", "VERTICAL", 0, 0, { w: LAYOUT.details, fill: P.background }); fill(d, "h")
  const hd = frame(d, "gk:Dock/Header", "HORIZONTAL", 0, [0, 16], { h: LAYOUT.topbar, cross: "CENTER" }); fill(hd, "w")
  text(hd, "Thread details", 14, 600, P.foreground); spacer(hd); button(hd, P, null, { icon: "x", size: "xs", name: "gk:Button(icon) close" })
  divider(d, P)
  const c = frame(d, "gk:DescriptionList", "VERTICAL", 18, 16, {}); fill(c, "w")
  const label = (p, s) => text(p, s, 11, 500, P["muted-fg"])
  const kv = (name, l) => { const g = frame(c, name, "VERTICAL", 4, 0, {}); fill(g, "w"); label(g, l); return g }
  let g = kv("Provider", "PROVIDER"); let r = frame(g, "row", "HORIZONTAL", 6, 0, { cross: "CENTER" }); icon(r, "sparkles", 14, P.foreground); text(r, "Claude Opus 4.5", 13, 500, P.foreground)
  text(g, "Anthropic \u00b7 effort High \u00b7 Supervised", 12, 400, P["muted-fg"])
  g = kv("Workspace", "WORKSPACE"); r = frame(g, "row", "HORIZONTAL", 6, 0, { cross: "CENTER" }); icon(r, "folder-git-2", 14, P.foreground); mono(r, "D:\\Projects\\Tern", 12, P.foreground)
  text(g, "Local environment", 12, 400, P["muted-fg"])
  g = kv("Branch", "BRANCH"); r = frame(g, "row", "HORIZONTAL", 6, 0, { cross: "CENTER" }); icon(r, "git-branch", 14, P.foreground); mono(r, "main", 12, P.foreground); text(r, "\u00b7 2 ahead", 12, 400, P["muted-fg"])
  g = kv("Changes", "CHANGES THIS TURN")
  for (const [f, a, b] of [["ws.rs", "+24", "\u22126"], ["reconnect.rs", "+41", "\u22122"], ["ws_reconnect.rs", "+58", "\u22120"]]) {
    r = frame(g, "file row", "HORIZONTAL", 6, 0, { cross: "CENTER", h: 20 }); fill(r, "w")
    icon(r, "file-pen", 13, P["muted-fg"]); mono(r, f, 12, P.foreground); spacer(r); text(r, a, 12, 500, P["success-fg"]); text(r, b, 12, 500, P["error-fg"])
  }
  const vb = button(g, P, "View diff", { icon: "diff", variant: "outline", name: "gk:Button(view-diff)" }); fill(vb, "w")
  g = kv("Usage", "USAGE")
  const u = (k, v) => { const rr = frame(g, "row", "HORIZONTAL", 0, 0, { h: 20, cross: "CENTER" }); fill(rr, "w"); text(rr, k, 12, 400, P["muted-fg"]); spacer(rr); text(rr, v, 12, 500, P.foreground) }
  u("Input tokens", "41.8k"); u("Output tokens", "6.4k"); u("Cost", "$0.42")
  const pr = frame(g, "gk:Progress", "HORIZONTAL", 0, 0, { h: 4, fill: P.accent, r: 2 }); fill(pr, "w")
  rect(pr, "bar", 62, 4, P.primary, { r: 2 })
  text(g, "Context 48.2k / 200k", 11, 400, P["muted-fg"])
  return d
}

function statusBar(root, P) {
  divider(root, P)
  const s = frame(root, "gk:StatusBar", "HORIZONTAL", 12, [0, 12], { h: LAYOUT.statusbar, cross: "CENTER", fill: P.sidebar }); fill(s, "w")
  dot(s, P.success, 6); s.children[0].name = "dot:connected"; text(s, "Local", 11.5, 400, P["muted-fg"]); text(s, "Connected", 11.5, 400, P["muted-fg"])
  spacer(s); text(s, "48.2k tokens \u00b7 $0.42", 11.5, 400, P["muted-fg"]); text(s, "Claude Opus 4.5", 11.5, 400, P["muted-fg"])
  return s
}

function mainWindow(P, name, x = 0, y = 0) {
  const root = frame(null, name, "VERTICAL", 0, 0, { w: 1440, h: 900, fill: P.background, clip: true })
  root.x = x; root.y = y; figma.currentPage.appendChild(root)
  const body = frame(root, "body", "HORIZONTAL", 0, 0, {}); fill(body, "w"); fill(body, "h")
  sidebar(body, P); divider(body, P, true)
  const chat = frame(body, "chat column", "VERTICAL", 0, 0, {}); fill(chat, "w"); fill(chat, "h")
  header(chat, P); divider(chat, P)
  timeline(chat, P)
  composer(chat, P)
  divider(chat, P)
  terminal(chat, P)
  divider(body, P, true)
  details(body, P)
  statusBar(root, P)
  return root
}
