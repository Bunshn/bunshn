// Diff panel + command palette screens. Build: cat lib.js main-window.js diff-palette.js | openpencil eval diff-palette.fig --stdin -w
// Own helpers only; relies on lib.js + main-window.js being prepended.

function hl(parent, P, s, q, size = 13, weight = 400, color) {
  // one text node; matched substring (case-insensitive) recoloured via range API
  const t = text(parent, s, size, weight, color || P.foreground, { name: "label(match)" })
  const i = q ? s.toLowerCase().indexOf(q.toLowerCase()) : -1
  if (i >= 0) { t.setRangeFills(i, i + q.length, [solid(P.primary)]); t.setRangeFontName(i, i + q.length, { family: SANS, style: "SemiBold" }) }
  return t
}

function shadow(n, a) { n.effects = [{ type: "DROP_SHADOW", color: { r: 0, g: 0, b: 0, a }, offset: { x: 0, y: 16 }, radius: 40, spread: 0, visible: true, blendMode: "NORMAL" }] }

// ---------- Diff panel ----------
const FILES = [
  ["crates/bunshn-server/src/ws.rs", "M", "+24", "\u22126", 1],
  ["crates/bunshn-server/src/reconnect.rs", "M", "+41", "\u22122"],
  ["crates/bunshn-server/tests/ws_reconnect.rs", "A", "+58", "\u22120"],
]
// [old, new, kind(" ", "+", "-"), code]
const HUNK = [
  [40, 40, " ", "    pub async fn reconnect(&mut self) -> Result<()> {"],
  [41, 41, " ", "        let conn = self.dial().await?;"],
  [42, null, "-", "        self.reader = tokio::spawn(read_loop(conn.clone()));"],
  [43, null, "-", "        self.sink = Some(conn.sink());"],
  [null, 42, "+", "        // Install the sink first so the reader never races it."],
  [null, 43, "+", "        let _guard = self.lock.lock().await;"],
  [null, 44, "+", "        let sink = self.install_sink(&conn).await;"],
  [null, 45, "+", "        self.reader = tokio::spawn(read_loop(conn, sink.clone()));"],
  [null, 46, "+", "        self.flush_pending(&sink).await?;"],
  [null, 47, "+", "        self.sink = Some(sink);"],
  [null, 48, "+", "        self.state = State::Connected;"],
  [44, 49, " ", "        self.backoff.reset();"],
  [45, 50, " ", "        Ok(())"],
  [46, 51, " ", "    }"],
]

function diffPanel(body, P) {
  const d = frame(body, "gk:Resizable(diff panel)", "VERTICAL", 0, 0, { w: 640, fill: P.background }); fill(d, "h")
  // header
  const hd = frame(d, "gk:Dock/Header", "HORIZONTAL", 8, [0, 12, 0, 16], { h: LAYOUT.topbar, cross: "CENTER" }); fill(hd, "w")
  text(hd, "Changes", 14, 600, P.foreground)
  const seg = frame(hd, "gk:Tab(segmented)", "HORIZONTAL", 2, 2, { fill: P.accent, r: RADIUS.lg, cross: "CENTER" })
  for (const [l, sel] of [["This turn", 1], ["All changes"]]) {
    const s = frame(seg, "gk:Tab", "HORIZONTAL", 0, [0, 10], { h: 24, cross: "CENTER", main: "CENTER", fill: sel ? P.background : null, r: RADIUS.md })
    text(s, l, 12, 500, sel ? P.foreground : P["muted-fg"])
  }
  spacer(hd)
  button(hd, P, null, { icon: "rows-2", active: true, name: "gk:Button(icon) view-unified" })
  button(hd, P, null, { icon: "columns-2", name: "gk:Button(icon) view-split" })
  button(hd, P, null, { icon: "chevrons-down-up", name: "gk:Button(icon) collapse-all" })
  button(hd, P, null, { icon: "x", name: "gk:Button(icon) close" })
  divider(d, P)
  // file tree
  const tr = frame(d, "gk:Tree(files)", "VERTICAL", 2, 8, { fill: P.card }); fill(tr, "w")
  for (const [path, st, a, b, sel] of FILES) {
    const r = frame(tr, "gk:Tree/Item(file)", "HORIZONTAL", 8, [0, 8], { h: 28, cross: "CENTER", r: RADIUS.md, fill: sel ? P.accent : null }); fill(r, "w")
    icon(r, st === "A" ? "file-plus" : "file-pen", 14, st === "A" ? P["success-fg"] : P.primary)
    const i = path.lastIndexOf("/")
    const pp = frame(r, "path", "HORIZONTAL", 0, 0, { cross: "CENTER" })
    mono(pp, path.slice(0, i + 1), 12, P["muted-fg"], { lh: 16 }); mono(pp, path.slice(i + 1), 12, P.foreground, { lh: 16 })
    spacer(r)
    text(r, a, 12, 500, P["success-fg"]); text(r, b, 12, 500, P["error-fg"])
    badge(r, P, st, { tone: st === "A" ? "success" : "info" })
  }
  divider(d, P)
  // diff
  const df = frame(d, "gk:Diff(unified)", "VERTICAL", 0, 0, {}); fill(df, "w"); fill(df, "h")
  const fh = frame(df, "file header", "HORIZONTAL", 8, [0, 16], { h: 36, cross: "CENTER", fill: P.card }); fill(fh, "w")
  icon(fh, "chevron-down", 14, P["muted-fg"]); mono(fh, "crates/bunshn-server/src/ws.rs", 12.5, P.foreground, { lh: 16 })
  badge(fh, P, "M", { tone: "info" }); spacer(fh)
  text(fh, "+24", 12, 500, P["success-fg"]); text(fh, "\u22126", 12, 500, P["error-fg"])
  divider(df, P)
  const code = frame(df, "hunk", "VERTICAL", 0, [4, 0], { fill: P["code-bg"] }); fill(code, "w"); fill(code, "h")
  const line = (o, n, k, s, hunk) => {
    const bg = k === "+" ? P.success : k === "-" ? P.error : hunk ? P.primary : null
    const r = frame(code, hunk ? "hunk header" : "line", "HORIZONTAL", 0, 0, { h: 22, cross: "CENTER", fill: bg, opacity: hunk ? 0.1 : 0.16 }); fill(r, "w")
    const g = (v) => { const c = frame(r, "gutter", "HORIZONTAL", 0, [0, 8], { w: 44, h: 22, cross: "CENTER", main: "MAX" }); if (v != null) mono(c, String(v), 12, P["muted-fg"], { lh: 16 }) }
    if (hunk) { g(null); g(null) } else { g(o); g(n) }
    const sg = frame(r, "sign", "HORIZONTAL", 0, 0, { w: 18, h: 22, cross: "CENTER", main: "CENTER" })
    if (k !== " ") mono(sg, k === "+" ? "+" : "\u2212", 12.5, k === "+" ? P["success-fg"] : P["error-fg"], { lh: 16 })
    const t = mono(r, s, 12.5, hunk ? P["muted-fg"] : P.foreground, { lh: 16 })
    return r
  }
  line(null, null, " ", "@@ -40,7 +40,12 @@ impl WsClient", true)
  for (const [o, n, k, s] of HUNK) line(o, n, k, s)
  const more = frame(code, "expand", "HORIZONTAL", 6, [0, 16], { h: 28, cross: "CENTER" }); fill(more, "w")
  icon(more, "chevrons-up-down", 13, P["muted-fg"]); text(more, "Show 38 unchanged lines", 12, 400, P["muted-fg"])
  // footer
  divider(d, P)
  const ft = frame(d, "gk:Toolbar(diff actions)", "HORIZONTAL", 8, [0, 16], { h: 52, cross: "CENTER" }); fill(ft, "w")
  text(ft, "1 of 3 files", 12, 400, P["muted-fg"]); spacer(ft)
  button(ft, P, "Revert file", { icon: "undo-2", variant: "outline", size: "md", name: "gk:Button(revert-file)" })
  button(ft, P, "Rewind to this turn", { icon: "rotate-ccw-clock", variant: "outline", size: "md", name: "gk:Button(rewind-turn)" })
  return d
}

function shrinkChat(root) {
  const vl = root.findOne(n => n.name === "gk:VirtualList(messages)"); vl.resize(480, vl.height)
  for (const t of vl.findAll(n => n.type === "TEXT" && n.width > 480)) t.resize(t.parent.name === "list item" ? 450 : 480, t.height)
  for (const t of vl.findAll(n => n.type === "TEXT" && n.width === 420)) t.resize(380, t.height)
  const comp = root.findOne(n => n.name === "composer"); comp.resize(500, comp.height)
  root.findOne(n => n.name === "gk:Select(effort)").remove()
}

function diffWindow(P, name, x, y) {
  const root = mainWindow(P, name, x, y)
  const body = root.findOne(n => n.name === "body")
  root.findOne(n => n.name === "gk:Dock(details)").remove()
  const chat = root.findOne(n => n.name === "chat column")
  chat.findOne(n => n.name === "gk:Dock(terminal)").remove()
  // body: sidebar, div, chat, div(details side) -> drop trailing divider elements after chat, then re-add one
  const kids = body.children; const ci = kids.indexOf(chat)
  for (const k of kids.slice(ci + 1)) k.remove()
  const cc = chat.children; cc[cc.length - 1].remove() // divider above terminal
  shrinkChat(root)
  divider(body, P, true)
  diffPanel(body, P)
  return root
}

// ---------- Command palette ----------
function palette(P, name, x, y, scrimA) {
  const root = mainWindow(P, name, x, y)
  const sc = rect(root, "scrim", 1440, 900, "#000000", { opacity: scrimA }); sc.layoutPositioning = "ABSOLUTE"; sc.x = 0; sc.y = 0
  const card = frame(root, "gk:Command(palette)", "VERTICAL", 0, 0, { w: 640, fill: P.popover, stroke: P.border, r: RADIUS.xl, clip: true })
  card.layoutPositioning = "ABSOLUTE"; card.x = 400; card.y = 96; shadow(card, 0.3)
  // input
  const inp = frame(card, "gk:Input(search)", "HORIZONTAL", 10, [0, 16], { h: 52, cross: "CENTER" }); fill(inp, "w")
  icon(inp, "search", 16, P["muted-fg"])
  const qv = frame(inp, "query", "HORIZONTAL", 1, 0, { cross: "CENTER" })
  text(qv, "rec", 15, 400, P.foreground); rect(qv, "caret", 1.5, 18, P.primary)
  text(inp, "Search threads, projects, commands\u2026", 15, 400, P["muted-fg"], { name: "placeholder (hidden when typing)" }).visible = false
  spacer(inp); kbd(inp, P, "Esc")
  divider(card, P)
  const list = frame(card, "gk:List(results)", "VERTICAL", 0, 6, {}); fill(list, "w")
  const group = (label) => { const g = frame(list, "gk:Command/Group", "HORIZONTAL", 0, [0, 10], { h: 26, cross: "CENTER" }); fill(g, "w"); text(g, label, 11, 500, P["muted-fg"]); return g }
  const item = (ic, label, o = {}) => {
    const r = frame(list, "gk:Command/Item", "HORIZONTAL", 10, [0, 10], { h: 36, cross: "CENTER", r: RADIUS.md, fill: o.sel ? P.accent : null }); fill(r, "w")
    icon(r, ic, 15, o.sel ? P.foreground : P["muted-fg"])
    hl(r, P, label, "rec", 13, 400)
    if (o.sub) text(r, o.sub, 12, 400, P["muted-fg"])
    spacer(r)
    if (o.time) text(r, o.time, 11, 400, P["muted-fg"])
    if (o.kbd) kbd(r, P, o.kbd)
    if (o.enter) icon(r, "corner-down-left", 14, P["muted-fg"])
    return r
  }
  group("Threads")
  item("message-square", "Fix WS reconnect race", { sel: 1, sub: "bunshn", time: "now", enter: 1 })
  item("message-square", "Prune recent worktrees", { sub: "godot-game", time: "1d" })
  group("Commands")
  item("square-pen", "New thread", { kbd: "Ctrl+N" })
  item("terminal", "Toggle terminal", { kbd: "Ctrl+J" })
  item("diff", "Toggle diff")
  item("sparkles", "Switch model\u2026")
  item("plug", "Connect environment\u2026")
  group("Projects")
  item("folder-git-2", "bunshn", { sub: "D:\\Projects\\Bunshn" })
  item("folder-git-2", "godot-game", { sub: "D:\\GodotProjects\\godot-game" })
  divider(card, P)
  const ft = frame(card, "footer hints", "HORIZONTAL", 16, [0, 16], { h: 36, cross: "CENTER", fill: P.card }); fill(ft, "w")
  for (const [k, l] of [["\u2191\u2193", "navigate"], ["\u21b5", "open"], ["Esc", "close"]]) { const g = frame(ft, "hint", "HORIZONTAL", 6, 0, { cross: "CENTER" }); kbd(g, P, k); text(g, l, 12, 400, P["muted-fg"]) }
  return root
}
