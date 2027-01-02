# Layout

Three sections, each a stack of parts. Nothing needs configuring, and nothing stands in the way of the chat. How to use it: [User guide](../USER_GUIDE.md#the-window).

A part marked **Not built** or **Differs** is not what the design says. Everything else is built.

## Sections and parts

![Each section is a stack of parts, each with its own configuration](img/layout-parts.svg)

*The picture shows the whole design. Widgets in the navigation and in tools are not built.*

| Section | Part | Its configuration | Its widgets |
|---|---|---|---|
| Navigation | Actions | Which commands, in which order (**Not built**) | none |
| | Threads | Group, filter, sort (**Differs:** no sort) | none |
| | Widgets | Which, in which order (**Not built**) | Usage, your own (**Not built**) |
| Chat | Conversation | How much work shows, width | none |
| | Strip above the message box | none | Only what is about your next message: question, queue, goal |
| | [Side panel](chat.md#side-panel) | Which, in which order | Threads, context, plan and so on, your own |
| | Message box | Model, permission, where it runs | none |
| Tools | Each tool | Its own | Its own (**Not built**) |

Rules:
- No widgets, no space. No open tool, no tools section.
- What you change often stays in sight (model, permission). The rest is behind the part's button, which shows when you point at the part. **Not built:** no part has such a button; settings are in Settings and in the tools themselves.
- A tool's widgets belong to the tool: they come and go with it. **Differs:** widgets stand only in the chat's side panel; the pull request card is there too, not in Changes.
- New thread and Search are configured apart from the thread list.
- No named views.

**Why:** the chat already had such a place (questions, goal, queue, player, the old session cards), each built by itself. One shared way lets the user, an agent and a program change the same things.

## Configuration

A part's configuration is saved data, so a button, an agent and a program change the same thing.

```
everywhere  →  this project  →  this thread
your usual     only what        only what
setup          differs          differs
```

- The closest one counts, as for the model (default, project's own, thread's own).
- The design puts this choice at the top of every part's configuration, opening on Everywhere, with **Reset** for what differs.
- **Not built** as a general mechanism. It exists only for single things such as the model and "Always allow".

| Kept on the server, same on every device | Kept on each device |
|---|---|
| Widgets, their content and folds; project settings | Which tools are open and where; look, keys, zoom, windows, read aloud, connections |

- "Everywhere" means one computer's server. Each server keeps its own projects' and threads' settings.
- A new device starts with the arrangement used last. **Why each device keeps its own:** an arrangement that suits a big screen gets tight on a laptop, and a change there would also change the desktop. Turned down: the same arrangement everywhere.
- What belongs to one part can also be set in Settings: one setting, two places.

## Tools

Six to start with: **Changes, Files, Terminal, Sub-threads, Scratchpad, Preview**. A **+ menu** at the end of the tabs opens them (also a Git submenu).

![Groups, each with tabs](img/layout-tool-groups.svg)

| Action | How |
|---|---|
| Put a tool in a group | Drag its tab onto the group |
| New group | Drag to an edge, or below the chat |
| Own window | Drag out, the button at the right of the tabs, or Ctrl+Shift+P |
| By keyboard | Ctrl+K, "move" and the tool's name |

- One mechanism for tools and sub-thread panels. A dot marks a tab behind that wants a look.
- Tabs that do not fit are shown whole or not at all: "3 more" lists all.
- The Terminal opens with the other tools, not along the bottom. **Why:** the chat keeps its height. Any group can still stand below the chat, which then keeps at least 360 px of height where the window has it.
- **Why a + menu:** you see only what you opened. Turned down: a row of icons always in sight.
- Observability and Automations are rows at the top of the navigation, as neither belongs to one thread. Turned down: icons at the bottom (names unknown until pointed at).
- Files holds the code overview (one tool, not two). The old Session tab is now the [side panel](chat.md#side-panel).
- An empty tool says in one sentence what will be there.
- **Not built:** your own tools. The design: full pages of the same ready parts as widgets. Own drawings were turned down: ready parts always look like Bunshn and work on the phone.

## Agents and the layout

An agent rearranges at once when asked; one line above the message box says what changed, with **Undo**. Turned down: asking first.

- Tools: `layout_read`, `layout_change`, `layout_undo` ([agent tools](../agent-tools.md#layout)). More: [Widgets and changing the layout](widgets.md).
- It changes the app that sent the user's last message, and none if that is gone.
- Settings an agent may set: Changes side by side, wrapped lines, grouping of threads. **Differs:** the design allows any part's configuration.
- Refused: opening a window, moving or hiding what the user types in, hiding a sub-thread's question, closing a Preview that holds a page.
- Undo goes back 20 changes and leaves what somebody has changed since.
- Permission mode, access, model, shell, allow list, trust and a widget's rights are set by the user alone, through every API. **Why:** an agent could otherwise raise its own rights.

## Own windows

Settings > Appearance > **Tools open in**: beside the chat (default), one window with tabs, or a window for each tool. A button moves a single tool the other way. Changing the setting moves all open tools at once.

- A window follows the thread you have open. Holding one on a thread is not part of the design.
- Closing a window closes its tools; "+" opens them again. Typed text is never lost.
- Closing the main window to the tray leaves tool windows open. Quit closes all.
- Size, place and maximised state are remembered; if the monitor is gone, the window opens beside the main one. On Wayland the place cannot be set.
- Settings is a window of its own above the main one, so you see each change. There is no Save button.
- **Differs:** Sub-threads and Preview cannot leave the main window (a Preview's web page cannot move without loading again).
- The agent opens no window and raises none. Not checked: dragging a window back into the main window.

## Narrow window

1. The navigation folds away first.
2. Then **chat or tools, one at a time**, with a switch. A dot on it says that the other side wants a look.

The chat never gets narrower than it can be read. Turned down: the tool below the chat, which leaves each half the height. The [phone](phone.md) lays the three sections side by side.

## Light theme

The same layout and parts; only the colours change. A widget names a part, never a colour, so it is right in both.

## Keyboard

- **F6 / Shift+F6** goes from section to section (chat, each group of tools, thread list); a ring shows where you are. Then arrows, Enter, Tab.
- Moving, grouping and widening a tool are commands in Ctrl+K.
- Ctrl+W closes the tool or panel with the keyboard. Enter allows once and Esc denies an open request of the open thread. `/settle` settles.
- Every shortcut can be changed. Full list: [User guide](../USER_GUIDE.md#keyboard-shortcuts).

## The minimal journey

```mermaid
flowchart LR
  A[Open a project] --> B[Write a message] --> C[Agent works] --> D[Answer if it asks] --> E[Look at the changes] --> F[Settle]
  F --> B
```

| Step | There from the start |
|---|---|
| Open, write | New thread, Search, thread list, message box |
| Works, asks | The chat, and one line above the message box |
| Look | Changes, one click away |
| Settle | A button on a finished thread |

- It is only the default configuration, so it can be changed and brought back.
- No step is required and the order is free: a chat without a project, never settling.

## First start

The message box, at once, also without a project. One line says which agents are ready and which need a sign-in. No steps, no server address, no notices over it.

- Where Bunshn cannot tell whether an agent is signed in (Grok, Antigravity), it shows an open circle.
- A draft on a signed-out agent moves once to a ready one.
- **Why:** a new user can work before learning anything. Turned down: a few set-up steps (agents, project, theme).

## After an update

Settings, threads and open tools come along, and the user sees **the new arrangement at once**, with one line: "Things have moved in this version. **As before**".

- "As before" puts the Terminal under the chat again and the side panel among the tools; **Undo** takes it back.
- Turned down: keeping the old places and offering the new one.
- Notices of Bunshn's own use the same one line, one at a time. Errors and notices that need action stay where they belong.

## Limits

Only these cannot be changed, by hand or by program.

- Permission requests and questions always show. No program hides, covers or answers them.
- Stop and the permission mode stay in reach.
- **Nothing interferes with the chat:** no panel or widget covers it, moves its text or scrolls it. Only the user changes its width, and the line being read stays put.
- Nothing takes the keyboard from the user.
- A widget says who made it and gets only the rights shown when it was added.
- Too many widgets: their section scrolls, and content keeps at least half the height (not checked).
