# SPEC: what Bunshn is meant to be

Decided by the user. Build to it; ask before going against it. Code differs and the chapter does not say so → tell the user.
Goal: one light native app to run any coding agents side by side. Works at once; the user arranges it.

```
┌ navigation ─────┬ chat ─────────────────┬ tools (groups of tabs) ┐
│ New, Search     │ conversation   ┌ side ┤ Changes  Files         │
│ Observability   │                │panel │ Terminal Sub-threads   │
│ Automations     │                │=cards│ Scratchpad Preview     │
│ main threads    │ question from below   │                        │
│ by state        │ message box           │ also below chat/window │
└─────────────────┴───────────────────────┴────────────────────────┘
phone: the same three, side by side, one at a time, mic first
```

## Principles

1. Small journey, never a fixed one: no setup needed, no step required, all arrangeable.
2. Three sections, each a stack of parts. Nothing above them.
3. Nothing covers the chat or opens by itself. Empty part → hidden.
4. Needs the user → stays in sight. Unsettled threads never leave the list. Trouble shows in place, with its button.
5. Hand, agent, script: same commands, same checks. Built-in widgets use the public API.
6. Only the user sets: permission mode, access, model, shell, allow list, trust, widget rights.
7. Nothing speaks as the user: text goes into the message box; they send.
8. Nothing lost silently: text, files, messages, context. Undoable → do it, offer Undo. Not undoable → ask.
9. Unknown → say so. Never 0, never empty.
10. Voice first on the phone; voice never allows anything.
11. Idle → no polling, no redraw.

## Thread states

```
needs you, finished, working, settled     order in the list; settled is one line
main thread, fork of a main thread        in the list
sub-thread, its fork, helper, side chat   in the Sub-threads tool
sub-thread asks → one line in the main chat → opens the sub-thread
user settles → thread's own automations deleted (Undo); new message → reopened
```

## Chapters (`docs/spec/`)

| Touching | Read |
|---|---|
| navigation, tools, tabs, windows, where a setting lives | `layout.md` |
| thread list, states, settling, sub-threads | `threads.md` |
| message box, side panel, output, errors, first start | `chat.md` |
| widgets, agents changing the layout | `widgets.md` |
| "Always allow", Luau, code mode | `scripts-and-rights.md` |
| automations | `automations.md` |
| time, cost, events | `observability.md` |
| files, editing, project actions, Preview | `files-and-preview.md` |
| branches, conflicts, PRs, worktrees | `git.md` |
| harnesses, effort, limits, goals, memory, skills, trust | `agents.md` |
| phone | `phone.md` |
| notifications, tray, keys, install, update | `comfort.md` |
| **agreed, not built** (never build unasked) | `README.md#not-built` |

## Words (app, docs, reports)

| Say | For |
|---|---|
| main thread / sub-thread | started by the user / below another |
| helper | a harness's own sub-agent, read only |
| side chat | `/btw`, only reads |
| harness | the vendor's program (Claude Code, Codex, ...) |
| tool | Changes, Files, Terminal, Sub-threads, Scratchpad, Preview |
| side panel | the chat's own cards |
| widget, part | a card; what it is made of |
| settle | user: "done with this" |
| configuration (not "tuning") | what a part lets you set |

## Turned down (don't propose without new facts)

| No | Because |
|---|---|
| sub-threads in the thread list | the list is what the user started |
| "views" above the three sections | solve nothing |
| setup wizard | work comes before learning |
| widgets or tools with own drawing | parts look like Bunshn and work on the phone |
| one yes for a whole script, or for all later edits | covers more than was read |
| model-written summary when a harness takes over | costs, invents, fails at a limit |
| managed "programs" | a command is a command: allow list |
| asking before an agent moves a tool | Undo is cheap |
| Rhai, JavaScript for scripts | Luau chosen after measuring all three |
| Git screen, commit graph | git is a side of a thread |
| Allow/Deny in a desktop notification | read what you allow |
| relay or push service for the phone | no third party |

## Changing the design

```
picture (SVG or screenshot, never ASCII) → user's yes → code + chapter in one commit
chapter: what, why, what was turned down; keep **Not built** and **Differs** true
```
