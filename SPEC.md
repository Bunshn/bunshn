# What Bunshn is meant to be

For agents and people who change Bunshn. Read this before you design or change what a user sees, then the one chapter in [docs/spec/](docs/spec/README.md) for your area. The user decided what is here: build to it, and ask before you go against it. If the code differs, the chapter says so; if it does not, tell the user.

**Goal:** one light, native app to run any coding agents side by side. It works at once, and the user arranges it as they like.

## Principles

1. **A small journey, never a fixed one.** Nothing needs configuring, no step is required, everything can be arranged.
2. **Three sections, each a stack of parts:** navigation, chat, tools. Nothing on top of them.
3. **Nothing interferes with the chat.** No part covers it or opens by itself; empty parts are hidden.
4. **What needs the user stays in sight.** An unsettled thread never leaves the list. Trouble shows where it belongs, with the button that helps.
5. **One set of commands** for hand, agent and script, with the same checks. Bunshn's own widgets use the API that users get.
6. **Only the user widens rights:** permission mode, access, model, shell, allow list, trust, a widget's rights. Nothing speaks as the user: text goes into the message box, and they send it.
7. **Nothing is lost silently:** text, files, messages, context. Undo is better than a question, except where it cannot be undone.
8. **Unknown is said,** never shown as 0 or as empty.
9. **Voice is first class on the phone,** but never allows anything.
10. **Light on the machine.** Nothing polls or redraws while idle.

## Which chapter

| You change | Read |
|---|---|
| Navigation, tools, groups, tabs, windows, where a setting lives | [layout](docs/spec/layout.md) |
| Thread list, states, settling, sub-threads, questions from below | [threads](docs/spec/threads.md) |
| Message box, side panel, what the chat shows, errors, first start | [chat](docs/spec/chat.md) |
| Widgets, or an agent changing the layout | [widgets](docs/spec/widgets.md) |
| "Always allow", Luau scripts, code mode | [scripts and rights](docs/spec/scripts-and-rights.md) |
| Automations | [automations](docs/spec/automations.md) |
| Time, cost, events | [observability](docs/spec/observability.md) |
| Files, editing, project actions, Preview | [files and preview](docs/spec/files-and-preview.md) |
| Branches, conflicts, pull requests, worktrees | [git](docs/spec/git.md) |
| Harnesses, effort, limits, goals, memory, skills, trust | [agents](docs/spec/agents.md) |
| Anything on the phone | [phone](docs/spec/phone.md) |
| Notifications, tray, keys, install, update | [comfort](docs/spec/comfort.md) |

## Our words

Use these in the app, the docs and reports.

| Word | Means |
|---|---|
| Main thread | A thread the user started, or a fork of one. The list shows these |
| Sub-thread | A thread below another. Read and answered in the Sub-threads tool |
| Helper | A harness's own sub-agent. Read only |
| Side chat | `/btw`: only reads; never listed |
| Harness | The vendor's program (Claude Code, Codex, ...) |
| Tool | A page beside or below the chat: Changes, Files, Terminal, Sub-threads, Scratchpad, Preview |
| Side panel | The chat's own cards: threads, context, plan, usage |
| Widget, part | A card in the side panel, and what it is made of |
| Settle | The user says "done with this" |
| Configuration | What a part lets you set (not "tuning", not "view") |

## Decided against

Do not build or propose these again without new facts.

| Turned down | Because |
|---|---|
| Sub-threads in the thread list | The list is what the user started |
| "Views" above the three sections | They solved nothing |
| A set-up wizard | A new user can work before learning anything |
| A script or agent drawing its own interface | Ready parts always look like Bunshn and work on the phone |
| One yes for a whole script, or for every later edit | It covers more than was read |
| A summary by a model when a conversation moves to another harness | It costs, can invent, and fails at a limit |
| "Programs" to manage beside the allow list | A command is a command |
| Asking before an agent moves a tool | Undo is cheap |
| Rhai or JavaScript for scripts | Luau was chosen after measuring all three: fastest, and stoppable by time; see [scripts and rights](docs/spec/scripts-and-rights.md#luau) |
| A Git screen, a commit graph | Git is a side of a thread |
| Allow or Deny in a desktop notification; permission by voice | The user should read what they allow |
| A relay server or push service for the phone | No third party |

What is agreed but not built: [the list](docs/spec/README.md#not-built). Do not build from it unasked.

## When you change the design

Show the user a picture first (SVG or a screenshot, not ASCII). After their yes, change the chapter in the same commit as the code: what it does, why, and what was turned down. Keep **Not built** and **Differs** true.
