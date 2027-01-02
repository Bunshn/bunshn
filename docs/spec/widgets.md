# Widgets and changing the layout

A widget is a small card of live information and actions that stands beside the chat. Bunshn's own cards are widgets, and agents make more. The wire messages are in [PROTOCOL.md](../PROTOCOL.md), the tools in [agent-tools.md](../agent-tools.md), and use in the [user guide](../USER_GUIDE.md).

## Why

- The chat already had questions, goal, queue and plan, each built by itself, and the Session tab was a stack of cards. Widgets give them one shared way.
- **The proof:** a built-in widget is made with the same calls and parts as anyone's, with no private way in. If it needs something that the API lacks, the API gets it for everybody.
- Anything else (a bug list, a release checklist) is for users and agents to make. Bunshn ships none.

## Built in

![The built-in widgets, each open or folded](img/widgets-built-in.svg)

Built: Threads, Context, Plan, Automations (of this thread), Changes, Pull request, Stashed, Usage, Tools, Details.

**Differs from the design:** goal, queue and read aloud are not widgets; they are still built into the strip above the message box.

**Pull request** was the hard test. It does everything the former card did: checks with their logs, push, force-push, update, mark as ready, merge when ready, merge, delete branch, remove worktree.

- Force-push, Merge and Merge when ready ask in a dialog that names pull request, branch and commit.
- The git host is asked only while an app is watching.
- An agent may put the pull request into a widget of its own, to read, without buttons that change anything.

## Parts

![The designed parts](img/widgets-parts.svg)

| | Parts |
|---|---|
| Built | text, facts, list, steps, notice, group (folds), button, choice, switch, progress |
| **Not built** | table, tree, charts (line, bar, area, pie, radar, flow), changes of a file, code, tags; text, number, date, check box, one-of-several and slider inputs; tabs and columns |
| Never for a widget | dialogs, sheets, pop-up notices, docks, title and side bars |

Rules:

- Parts are only components of the desktop's UI library (GPUI kit). No drawings of one's own and no foreign code, so every widget looks like Bunshn and works on the phone. Drawings with clickable areas were considered and turned down.
- The excluded ones could cover the chat or pose as Bunshn.
- **Parts have names of Bunshn's own,** not those of the kit, so a new kit version breaks no widget.
- The phone draws each part natively, so a part is in the API only once both apps can draw it.
- A widget names states (`none, current, working, done, skipped, warning, failed`), never colours, sizes or fonts.
- One shared reader turns the content into a flat list; computer, phone and server all use it.

## Content and updates

- The protocol carries an envelope (id, scope, place, maker, revision) with the content as JSON text, so new parts need no protocol change. Layout and settings follow the same idea.
- The server checks content when it is put in. Wrong content is refused with place and reason, so that an agent can correct it. Unknown fields are refused there.
- The server makes each part's plain text. Written by an agent, it could contradict the part.

**Older app:**

| It meets | It shows |
|---|---|
| A part it does not know | That part's plain text |
| A field marked as one it must know (a warning, say) | "Update the app to use this" |
| A higher content schema | Texts, no buttons |
| Any other unknown field or value | Dropped, or the default |
| A server without widgets | The old plan card |

New abilities are announced by the server and used only then.

| Limit | Value |
|---|---|
| One widget | 64 KB, 500 rows, groups 4 deep |
| Agents' widgets per thread | 20 and 1 MB |
| Per project | 50 and 4 MB |
| Changes | 2 a second per widget; the last counts |

| Kept up to date by | How |
|---|---|
| Bunshn's data | `widget_put` names a source; the server builds the parts. What a source makes is cut with "N more", never refused |
| A script | See [scripts-and-rights.md](scripts-and-rights.md) |
| Nothing | Stays as put |

| When | The widget |
|---|---|
| Thread settled or archived | Kept, no updates, buttons off (the pull request widget stays usable) |
| Thread deleted | Removed. A project's widget stays; only the user changes it |
| Project on several computers | Lives on the computer it was put on |

## Sizes, place, configuration

- Two sizes: open, or folded to its name and one key fact.
- **One place: beside the chat** (the chat's panel; on the phone Plan is above the message box and the rest in a sheet). **Not built:** widgets in the navigation or in a tool.
- The user can fold, hide (and bring back) and remove. Bunshn's own can be hidden, not removed.
- A fold is kept on the server: for a built-in one it counts in all threads, for computers and phones apart; for another it is that widget's own. A new widget is added at once.
- **Not built:** the designed settings form per widget (maker lists the settings, Bunshn draws the form, plus place, folded, "counts for", maker, remove), and moving a widget.
- Too many widgets: the section scrolls them and the content keeps at least half the height (not checked).

## Rights and buttons

| Button action | Effect |
|---|---|
| `message` | Text goes into the message box, marked as the widget's. The user sends it. It never counts as the user's words and may not begin with `/` |
| `open` | A tool, thread, file in the workspace, turn and so on; a web address is shown first |
| `command` | Merge, push and the like. Bunshn's own widgets only |
| `run`, `script` | See [scripts-and-rights.md](scripts-and-rights.md) |

- Bunshn writes every confirmation question. A yes counts once, for 60 s, for the same button, values and effect.
- A changed button is refused on an old press; unchanged buttons keep working while the widget updates.
- A paired phone cannot do by a widget what it may not do directly.
- The app shows the maker outside the content, also when folded. Others may not use Bunshn's icon, a lock or a shield. The server sets the maker.
- Nothing can be put where permission requests and questions show.
- An agent reads all widgets it can see, and changes or removes only its own. It cannot override a fold the user set.

## An agent changes the layout

| Call | Does |
|---|---|
| `layout_read` | Where the tools are and what can be set |
| `layout_change` | Opens, closes, moves and groups tools, sets a view setting. All steps or none |
| `layout_undo` | Takes back the last change |

![An agent moves a tool; one line offers Undo](img/widgets-layout-undo.svg)

**Why no question first:** the user usually asked for it, and Undo is cheap. "It asks first" was turned down.

- It happens in the app that sent the message, and nowhere if that is gone (the server waits 10 s).
- One line above the message box says what changed, with **Undo**. Undo reaches 20 changes back and leaves alone what someone has changed since.
- Refused: opening a window; moving or hiding what the user is typing in; hiding a sub-thread's question; closing a Preview with a page; covering the chat.
- The keyboard stays where it was.
- Never through this: permission mode, access, model, shell, allow list, trust, a widget's rights.
- Settings an agent may change: changes side by side, line wrap, thread grouping.

**Differs from the design:** widget scripts have no layout functions; and parts have no general configuration at everywhere / project / thread with Reset (**not built**).

## Left for later

Charts, tree, slider and the other missing parts; widget places other than beside the chat; tools made of parts (a user's own Release tool, say; **not built**, the tools are a fixed six); the settings form; `widget.configured` as an event; widgets scoped to everywhere. Observability's figures are to become widgets once there is a table part.
