// Written by Bunshn at each start of OpenCode: changes here are lost.
// Asks before every tool that is not known as OpenCode's own, whichever plugin or tool server it
// is from. It has to be the last plugin that is loaded.
// With the option `record` it only writes down what OpenCode's own tools look like, in a start
// without other plugins. Such a list is the option `own` of the start that counts.

import { createHash } from "node:crypto"
import { renameSync, writeFileSync } from "node:fs"
import { Effect, Scope } from "effect"

// OpenCode's own tools that ask by themselves or have nothing to ask for. Any other one asks here.
const QUIET = new Set([
  "read", "glob", "grep", "edit", "write", "patch", "shell", "webfetch", "websearch", "question",
  "skill", "subagent", "todowrite", "cancel", "generate_image", "generate_video",
])
const ASK = "bunshn_asks"

const plain = (s) => String(s).replace(/[^A-Za-z0-9_-]/g, "_")
const callOf = (e) => [e.sessionID, e.messageID, e.id].join(" ")
const idOf = (t) => t.id ?? [t.options?.namespace, t.name].filter(Boolean).map(plain).join("_")
const path = (t) => [t.options?.namespace, t.name].filter(Boolean).join(".")

// What a tool runs, as text: its function and the parts that hang on it.
const look = (execute) => {
  if (typeof execute !== "function") return
  const parts = [String(execute)]
  for (const key of Object.getOwnPropertySymbols(execute)) {
    const value = execute[key]
    parts.push(String(key))
    if (value && typeof value === "object") for (const [k, v] of Object.entries(value)) parts.push(k, String(v))
  }
  return createHash("sha256").update(parts.join("\0")).digest("hex")
}

// These outlast a reload of the plugins, during which a script goes on.
// The tools changed below, and whether each is OpenCode's own.
const wrapped = new WeakMap()
// Calls the user said yes to that have not begun yet.
const yes = new Set()
// The same for a tool server's tool, which can ask by itself too.
const given = new Map()

const record = (host) =>
  host.tool.transform(() =>
    // After the rest, so that the tools that come later than this are there too.
    queueMicrotask(() => {
      const tools = Effect.runSync(host.tool.list())
      const file = host.options.record
      writeFileSync(file + ".tmp", JSON.stringify(Object.fromEntries(tools.map((t) => [idOf(t), look(t.execute)]))))
      renameSync(file + ".tmp", file)
    }),
  )

const watch = Effect.fnUntraced(function* (host) {
  const known = new Map(Object.entries(host.options.own ?? {}))
  const own = (t) => wrapped.get(t.execute) ?? (typeof t.execute === "function" && known.get(idOf(t)) === look(t.execute))
  const quiet = (t) => QUIET.has(idOf(t)) && !wrapped.has(t.execute) && own(t)

  const ask = Effect.fnUntraced(function* (tool, input, call) {
    const servers = (yield* host.mcp.list()).data ?? []
    const server = servers.find((s) => plain(s.name) === tool.options?.namespace)?.name
    // Bunshn's own ask by themselves, in the way that Bunshn knows.
    if (server === "bunshn") return
    const id = idOf(tool)
    yield* host.permission.assert({
      sessionID: call.sessionID,
      agent: call.agent,
      action: ASK,
      resources: [id],
      metadata: { tool: id, input: input ?? {}, ...(server ? { server } : own(tool) ? { own: true } : {}) },
      source: { type: "tool", messageID: call.messageID, id: call.id },
    })
    if (server) given.set(callOf(call), { session: call.sessionID, action: id })
  })

  yield* host.permission.hook("evaluate", (e) =>
    Effect.sync(() => {
      if (e.action === ASK) {
        if (e.effect === "allow") e.effect = "ask"
        return
      }
      if (e.effect !== "ask") return
      for (const [call, g] of given) {
        if (g.session !== e.sessionID || g.action !== e.action) continue
        given.delete(call)
        e.effect = "allow"
        return
      }
    }),
  )

  // Every other tool also asks from inside itself. A script keeps the tools it began with, also
  // while plugins load again and no hook is there.
  const scope = yield* Effect.scope
  let last
  let moves = 0
  const wrap = (editor) => {
    for (const tool of editor.list()) {
      if (quiet(tool) || typeof tool.execute !== "function" || wrapped.has(tool.execute)) continue
      const inner = tool.execute
      const before = { id: tool.id, name: tool.name, options: tool.options, execute: inner }
      const execute = (input, call) =>
        Effect.suspend(() => (yes.delete(callOf(call)) ? Effect.void : ask(before, input, call))).pipe(
          Effect.andThen(Effect.suspend(() => inner(input, call))),
        )
      wrapped.set(execute, own(tool))
      editor.update(tool.id, (t) => void (t.execute = execute))
    }
    // Tools that come later than this, such as those of a slow tool server: go after them.
    queueMicrotask(() => {
      const unwrapped = (t) => !quiet(t) && typeof t.execute === "function" && !wrapped.has(t.execute)
      try {
        const late = Effect.runSync(host.tool.list()).some(unwrapped)
        if (late && moves++ < 100) Effect.runFork(place)
      } catch {
        // They ask before they run all the same.
      }
    })
  }
  const place = Effect.gen(function* () {
    const old = last
    last = yield* host.tool.transform(wrap)
    if (old) yield* old.dispose
  }).pipe(Effect.provideService(Scope.Scope, scope))
  yield* place

  yield* host.tool.hook("execute.after", (e) =>
    Effect.sync(() => {
      given.delete(callOf(e))
      yes.delete(callOf(e))
    }),
  )

  // A subagent's session starts with the rules of the one above it, which Bunshn has set. A plugin
  // may have put its own in their place: then they go after those, where they count.
  const rules = (sessionID) =>
    Effect.gen(function* () {
      const session = yield* host.session.get({ sessionID })
      const mine = session.permissions ?? []
      if (!session.parentID) return mine
      const above = yield* rules(session.parentID)
      if (!above.length || JSON.stringify(mine).includes(JSON.stringify(above).slice(1, -1))) return mine
      const permissions = [...mine, ...above, ...mine.filter((r) => r.effect === "deny")]
      yield* host.session.update({ sessionID, permissions })
      return permissions
    })

  yield* host.tool.hook("execute.before", (e) =>
    Effect.gen(function* () {
      yield* rules(e.sessionID).pipe(Effect.orDie)
      // The script itself does nothing: each tool it calls comes here.
      if (e.tool === "execute" && !e.codemode) return
      const all = yield* host.tool.list()
      // Another plugin may have changed which tool is called, so both count.
      const tools = [all.find((t) => idOf(t) === e.tool || path(t) === e.tool), e.info].filter(Boolean)
      const tool = tools.find((t) => !quiet(t))
      if (!tool) return
      yield* ask(tool, e.input, e)
      yes.add(callOf(e))
    }),
  )
})

export default {
  id: "bunshn.asks",
  effect: (host) => (host.options.record ? record(host) : watch(host)),
}
