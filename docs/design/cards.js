// Timeline cards board. cat lib.js cards.js build-cards.js | openpencil eval cards.fig --stdin -w
const COL = 736

function cLabel(parent, P, s) { return text(parent, s, 11, 500, P["muted-fg"], { name: "label" }) }
function variant(parent, P, label) {
  const v = frame(parent, "variant", "VERTICAL", 8, 0, {}); fill(v, "w"); cLabel(v, P, label.toUpperCase()); return v
}
function cardBox(parent, P, name, o = {}) {
  const c = frame(parent, name, "VERTICAL", 0, 0, { fill: P.card, stroke: o.stroke || P.border, r: RADIUS.xl, clip: true }); fill(c, "w"); return c
}
function codeBlock(parent, P, lines, name = "gk:TextView(markdown)/CodeBlock") {
  const cb = frame(parent, name, "VERTICAL", 0, [8, 12], { fill: P["code-bg"], stroke: P.border, r: RADIUS.lg }); fill(cb, "w")
  for (const l of lines) mono(cb, l, 12.5, P.foreground, { lh: 19 })
  return cb
}
function tile(parent, P, ic, tone, size = 28) {
  const t = frame(parent, "icon tile", "HORIZONTAL", 0, 0, { w: size, h: size, cross: "CENTER", main: "CENTER", fill: P[tone], r: RADIUS.lg, opacity: 0.16 })
  icon(t, ic, 15, P[tone]); return t
}
// status icon: circle states
function stepIcon(parent, P, st) {
  const s = frame(parent, "status:" + st, "HORIZONTAL", 0, 0, { w: 18, h: 18, cross: "CENTER", main: "CENTER" })
  if (st === "done") icon(s, "circle-check", 16, P["success-fg"])
  else if (st === "doing") icon(s, "loader-circle", 16, P.primary)
  else if (st === "error") icon(s, "circle-x", 16, P["error-fg"])
  else icon(s, "circle", 16, P.input)
  return s
}

// ---- Approval cards
function approvalHeader(card, P, ic, title, sub) {
  const h = frame(card, "header", "HORIZONTAL", 10, [12, 14, 0, 14], { cross: "CENTER" }); fill(h, "w")
  tile(h, P, ic, "warning-fg")
  const t = frame(h, "titles", "VERTICAL", 0, 0, {})
  text(t, title, 14, 600, P.foreground)
  badge(h, P, "Needs you", { tone: "warning", dot: true }); h.children[2].name = "gk:Badge(needs-you)"
  return h
}
function approvalButtons(card, P, allowLabel) {
  const bar = frame(card, "actions", "HORIZONTAL", 8, [10, 14, 12, 14], { cross: "CENTER" }); fill(bar, "w")
  button(bar, P, allowLabel, { variant: "primary", size: "md", kbd: "Enter", name: "gk:Button(allow-once)" })
  button(bar, P, "Always allow\u2026", { variant: "outline", size: "md", right: "chevron-down", name: "gk:Button(always-allow)" })
  spacer(bar)
  button(bar, P, "Deny", { variant: "ghost", size: "md", kbd: "Esc", name: "gk:Button(deny)" })
  return bar
}
function approvalCmd(parent, P) {
  const c = cardBox(parent, P, "gk:Alert(approval: run command)", { stroke: P["warning-fg"] })
  approvalHeader(c, P, "terminal", "Run command?")
  const body = frame(c, "body", "VERTICAL", 8, [10, 14, 0, 14], {}); fill(body, "w")
  const cb = codeBlock(body, P, ["$ npm install && cargo build"])
  const cwd = frame(body, "cwd", "HORIZONTAL", 6, 0, { cross: "CENTER", h: 18 })
  icon(cwd, "folder", 13, P["muted-fg"]); text(cwd, "in", 12, 400, P["muted-fg"]); mono(cwd, "D:\\Projects\\Bunshn", 12, P["muted-fg"], { lh: 16 })
  text(body, "Installs web deps and rebuilds the server so the new reconnect tests can run.", 13, 400, P.foreground, { w: COL - 28, lh: 19, name: "reason" })
  approvalButtons(c, P, "Allow once")
  return c
}
function diffLine(parent, P, kind, no, s) {
  const bg = kind === "-" ? P["error-fg"] : kind === "+" ? P["success-fg"] : null
  const r = frame(parent, "diff line " + kind, "HORIZONTAL", 8, [0, 12], { h: 19, cross: "CENTER", fill: bg, opacity: bg ? 0.14 : null }); fill(r, "w")
  mono(r, no, 11.5, P["muted-fg"], { lh: 19, w: 22, align: "RIGHT" })
  mono(r, kind === " " ? " " : kind, 12.5, kind === "-" ? P["error-fg"] : kind === "+" ? P["success-fg"] : P["muted-fg"], { lh: 19 })
  mono(r, s, 12.5, P.foreground, { lh: 19 })
}
function approvalEdit(parent, P) {
  const c = cardBox(parent, P, "gk:Alert(approval: edit file)", { stroke: P["warning-fg"] })
  approvalHeader(c, P, "file-pen", "Edit file?")
  const body = frame(c, "body", "VERTICAL", 8, [10, 14, 0, 14], {}); fill(body, "w")
  const fr = frame(body, "file", "HORIZONTAL", 6, 0, { cross: "CENTER", h: 18 })
  icon(fr, "file-code", 13, P["muted-fg"]); mono(fr, "crates/bunshn-server/src/ws.rs", 12, P.foreground, { lh: 16 })
  text(fr, "+3", 12, 500, P["success-fg"]); text(fr, "\u22122", 12, 500, P["error-fg"])
  const d = frame(body, "gk:Diff(preview)", "VERTICAL", 0, [6, 0], { fill: P["code-bg"], stroke: P.border, r: RADIUS.lg, clip: true }); fill(d, "w")
  diffLine(d, P, " ", "41", "async fn reconnect(&mut self) -> Result<()> {")
  diffLine(d, P, "-", "42", "    self.reader = tokio::spawn(read_loop(conn));")
  diffLine(d, P, "-", "43", "    self.sink = self.install_sink(conn).await;")
  diffLine(d, P, "+", "42", "    let sink = self.install_sink(conn).await;")
  diffLine(d, P, "+", "43", "    self.flush_queue(&sink).await?;")
  diffLine(d, P, "+", "44", "    self.reader = tokio::spawn(read_loop(conn, sink));")
  text(body, "Install the sink before the reader task starts so the first frame is not dropped.", 13, 400, P.foreground, { w: COL - 28, lh: 19, name: "reason" })
  approvalButtons(c, P, "Allow once")
  return c
}
function approvalResolved(parent, P, ok) {
  const r = frame(parent, "gk:Collapsible(approval resolved)", "HORIZONTAL", 6, [0, 2], { h: 24, cross: "CENTER" }); fill(r, "w")
  icon(r, ok ? "circle-check" : "circle-x", 14, ok ? P["success-fg"] : P["error-fg"])
  text(r, ok ? "Allowed" : "Denied", 12, 500, P["muted-fg"]); text(r, "\u00b7", 12, 400, P["muted-fg"])
  text(r, ok ? "ran in 2.1s" : "command not run", 12, 400, P["muted-fg"])
  mono(r, "npm install && cargo build", 12, P["muted-fg"], { lh: 16 })
  return r
}

// ---- Tool-call cards
function toolRow(parent, P, state, label, cmd, dur, expanded) {
  const h = frame(parent, "gk:Collapsible/Trigger", "HORIZONTAL", 8, [0, 12], { h: 34, cross: "CENTER" }); fill(h, "w")
  if (state === "run") icon(h, "loader-circle", 14, P.primary)
  else if (state === "error") icon(h, "circle-x", 14, P["error-fg"])
  else icon(h, "terminal", 14, P["muted-fg"])
  text(h, label, 13, 400, P["muted-fg"])
  mono(h, cmd, 12.5, P.foreground, { lh: 18 })
  if (state === "error") badge(h, P, "exit 101", { tone: "error" })
  spacer(h)
  text(h, dur, 12, 400, P["muted-fg"])
  icon(h, expanded ? "chevron-down" : "chevron-right", 14, P["muted-fg"])
  return h
}
function toolCard(parent, P, state, expanded, name) {
  const c = cardBox(parent, P, name, { stroke: state === "error" ? P["error-fg"] : P.border })
  const label = state === "run" ? "Running" : state === "error" ? "Failed" : "Ran"
  toolRow(c, P, state, label, "cargo test -p bunshn-server", state === "run" ? "4.2s" : state === "error" ? "3.8s" : "12.4s", expanded)
  return c
}
function outBlock(card, P, lines, o = {}) {
  divider(card, P)
  const b = frame(card, "output", "VERTICAL", 0, [8, 14], { fill: P["code-bg"] }); fill(b, "w")
  for (const [s, c] of lines) mono(b, s, 12, c || P.foreground, { lh: 17 })
  if (o.more) {
    const m = frame(b, "gk:Button(show-more)", "HORIZONTAL", 4, [6, 0, 0, 0], { cross: "CENTER", h: 24 })
    text(m, o.more, 12, 500, P.primary); icon(m, "chevron-down", 12, P.primary)
  }
  return b
}
function workLog(parent, P) {
  const wl = frame(parent, "gk:Collapsible(work log)", "VERTICAL", 2, 0, {}); fill(wl, "w")
  const wh = frame(wl, "gk:Collapsible/Trigger", "HORIZONTAL", 6, 0, { h: 22, cross: "CENTER" })
  icon(wh, "chevron-down", 14, P["muted-fg"]); text(wh, "Worked for 38s", 12, 500, P["muted-fg"]); text(wh, "6 steps", 12, 400, P["muted-fg"])
  const row = (ic, segs, extra) => {
    const r = frame(wl, "work log row", "HORIZONTAL", 6, [0, 0, 0, 20], { h: 22, cross: "CENTER" })
    icon(r, ic, 13, P["muted-fg"])
    for (const [s, m] of segs) m ? mono(r, s, 12, P.foreground, { lh: 16 }) : text(r, s, 12, 400, P["muted-fg"])
    if (extra) { text(r, "+24", 12, 500, P["success-fg"]); text(r, "\u22126", 12, 500, P["error-fg"]) }
    spacer(r)
  }
  row("file-text", [["Read "], ["3 files"]])
  row("search", [["Searched "], ["reconnect", 1], [" in "], ["crates/", 1]])
  row("file-text", [["Read "], ["crates/bunshn-server/src/ws.rs", 1]])
  row("file-pen", [["Edited "], ["crates/bunshn-server/src/ws.rs", 1]], true)
  row("terminal", [["Ran "], ["cargo test -p bunshn-server", 1]])
  row("terminal", [["Ran "], ["cargo clippy --workspace", 1]])
  return wl
}

// ---- Plan cards
function planCard(parent, P, proposed) {
  const steps = [["done", "Reproduce the dropped first frame with a test"], ["done", "Find where the reader task is spawned"],
    ["doing", "Install the sink before spawning the reader"], ["todo", "Buffer outbound frames while reconnecting"], ["todo", "Run cargo test and clippy"]]
  const c = cardBox(parent, P, proposed ? "gk:Card(proposed plan)" : "gk:Card(plan)", { stroke: proposed ? P.primary : P.border })
  const h = frame(c, "header", "HORIZONTAL", 8, [12, 14, 8, 14], { cross: "CENTER" }); fill(h, "w")
  icon(h, "list-checks", 15, proposed ? P.primary : P["muted-fg"])
  text(h, proposed ? "Proposed plan" : "Plan", 14, 600, P.foreground)
  spacer(h)
  if (proposed) badge(h, P, "Plan mode", { tone: "primary" })
  else text(h, "2 of 5", 12, 500, P["muted-fg"], { name: "gk:Progress(count)" })
  if (!proposed) {
    const pr = frame(c, "gk:Progress", "HORIZONTAL", 0, 0, { h: 3, fill: P.accent }); fill(pr, "w")
    rect(pr, "bar", 294, 3, P.primary)
  }
  const list = frame(c, "steps", "VERTICAL", 2, [8, 14, proposed ? 4 : 12, 14], {}); fill(list, "w")
  steps.forEach(([st0, s], i) => {
    const st = proposed ? "todo" : st0
    const r = frame(list, "step:" + st, "HORIZONTAL", 10, 0, { h: 26, cross: "CENTER" }); fill(r, "w")
    if (proposed) text(r, String(i + 1), 12, 500, P["muted-fg"], { w: 18, align: "CENTER" })
    else stepIcon(r, P, st)
    const t = text(r, s, 13.5, st === "doing" ? 500 : 400, st === "done" ? P["muted-fg"] : P.foreground)
    if (st === "done") t.textDecoration = "STRIKETHROUGH"
    if (st === "doing") { spacer(r); badge(r, P, "In progress", { tone: "primary" }) }
  })
  if (proposed) {
    const bar = frame(c, "actions", "HORIZONTAL", 8, [10, 14, 12, 14], { cross: "CENTER" }); fill(bar, "w")
    button(bar, P, "Implement plan", { variant: "primary", size: "md", kbd: "Enter", name: "gk:Button(implement-plan)" })
    button(bar, P, "Revise", { variant: "outline", size: "md", name: "gk:Button(revise)" })
    spacer(bar); text(bar, "Nothing runs until you approve", 12, 400, P["muted-fg"])
  }
  return c
}

function cardsBoard(P, name, x, y) {
  const root = frame(null, name, "VERTICAL", 0, [48, 132, 56, 132], { w: 1000, fill: P.background })
  root.x = x; root.y = y; figma.currentPage.appendChild(root)
  const sec = (title) => { const s = frame(root, "section", "VERTICAL", 14, 0, {}); fill(s, "w"); text(s, title, 18, 600, P.foreground); return s }
  const gap = (n) => rect(root, "gap", 1, n, null)
  const V = (s, l) => variant(s, P, l)
  let s = sec("Approval"); s.parent.itemSpacing = 0
  const body = (s) => { const b = frame(s, "stack", "VERTICAL", 22, 0, {}); fill(b, "w"); return b }
  let b = body(s)
  approvalCmd(V(b, "Pending: run command"), P)
  approvalEdit(V(b, "Pending: edit file with diff preview"), P)
  approvalResolved(V(b, "Resolved: collapsed"), P, true)
  gap(36)
  s = sec("Tool call"); b = body(s)
  let v = V(b, "Collapsed"); toolCard(v, P, "ok", false, "gk:Collapsible(tool call)")
  v = V(b, "Expanded, truncated output"); let c = toolCard(v, P, "ok", true, "gk:Collapsible(tool call, open)")
  outBlock(c, P, [["running 14 tests"], ["test ws::reconnect_keeps_first_frame ... ok", P["success-fg"]], ["test ws::queue_flushes_in_order ... ok", P["success-fg"]], ["test ws::sink_installed_before_reader ... ok", P["success-fg"]]], { more: "Show 120 more lines" })
  v = V(b, "Error"); c = toolCard(v, P, "error", true, "gk:Collapsible(tool call, error)")
  outBlock(c, P, [["error[E0382]: borrow of moved value: `sink`", P["error-fg"]], ["  --> crates/bunshn-server/src/ws.rs:57:34", P.info], ["   |  let sink = self.install_sink(conn).await;", P["muted-fg"]], ["error: could not compile `bunshn-server` (lib test)", P["error-fg"]], ["Process exited with code 101", P["muted-fg"]]])
  v = V(b, "Running"); c = toolCard(v, P, "run", true, "gk:Collapsible(tool call, running)")
  outBlock(c, P, [["   Compiling bunshn-server v0.1.0"], ["running 14 tests"]])
  v = V(b, "Grouped work log"); workLog(v, P)
  gap(36)
  s = sec("Plan"); b = body(s)
  planCard(V(b, "Progress: 2 of 5"), P, false)
  planCard(V(b, "Plan mode: proposed plan"), P, true)
  return root
}
