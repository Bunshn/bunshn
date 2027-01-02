# Files and Preview

Small corrections happen in Bunshn, big ones in your editor, and you can see your app running beside the chat. Use is described in the [user guide](../USER_GUIDE.md).

## Files: by file and by name

One tool, two lists for the same open file.

![The two lists](img/files-lists.svg)

| List | Shows |
|---|---|
| Files | the tree, with **Find a file** above it |
| Names | the most important files with their definitions, and symbol search |

**Why one tool:** the former Code tab was a second way into the same files.

- **Find a file** searches names and paths in the project's main folder (not its extra folders), at most 100 hits, one search at a time. Enter opens the first; Esc brings the tree back.
- Highlighting, problems, hover, outline, comments on lines, and rendered Markdown, Mermaid, SVG and HTML.
- Opening the Code tab from old settings gives Files by name.

## Editing

The viewer is writable without becoming an IDE. No edit mode: click and type.

- Saved on leaving the editor or with Ctrl+S, not on every pause (builds and dev servers watch).
- The server saves only if the file is still what the edit started from. Otherwise both changes are combined; on the same lines both versions stand in the editor for the user to choose. Text is never silently lost.
- Unsaved text outlives the tab, the thread and the app. The agent is told which files the user changed.
- Read-only: over 1 MiB, binary or not UTF-8. Line endings and file rights stay.
- The same path rules as reading: nothing outside the project's folders, no `.git`, no links leading out.
- Out of scope: create, rename, delete, completion, format on save, editing on the phone.

**Not checked:** the choice buttons and edge cases in the running app.

## Open in an editor

A diff line, a file in the tree, a path in the chat or the project's name opens in an editor found on this computer (or one named in Settings); Ctrl+Shift+E uses the last one. Programs start directly, without a shell. For a thread on another machine no editor is offered; Files and the terminal are.

## Project actions

Named commands of a project, run in the shared terminal by a press, visible on every device. A failure offers to run again or to put the output into a message.

- Agents see the list but cannot add, change or run one. **Why:** an action that runs in every new worktree would get around approvals.
- A repository may bring actions in `.bunshn/actions.json`. None runs before the user has seen every command and trusted exactly that content, on that computer; any change asks again. It never pops up by itself.
- An action may run in every new worktree. The first message waits for it, with "Start anyway". Ignored files to copy come from `.worktreeinclude`, or the project's own list; nothing is overwritten.
- Trust covers the commands, not what they start.

**Not checked:** behaviour in the running app; built parts were confirmed only in the code.

## Preview

Preview shows an HTML page from the chat or Files (no network), or **your own app while it runs**. Showing only agents' pages was turned down: after an agent starts a dev server, its page should be one click away.

![Your app in Preview](img/preview-app.svg)

- Type an address or pick one a thread's commands printed (a dot says there is a new one). Nothing scans for ports.
- Back, Load again, address, phone size (390 x 844; only the size, the page is not told), camera, open in browser.
- The camera, and **Add to message** beside a page error, put a chip in the message box with a ×. **Nothing is sent by itself.**
- One Preview for the app, never in a window of its own.

### What the page may reach

The app under development is untrusted code.

| Rule | |
|---|---|
| Addresses | only this computer: `localhost`, `*.localhost`, 127.x, `[::1]` |
| Bunshn itself | its port is closed to the page; no bridge; no WebRTC or WebTransport |
| Profile | its own, in memory, gone when closed (so sign-ins too) |
| Leaving | other links open in the browser: once by itself per page, then after a click, else a line with a button |
| Permissions | camera, microphone, screen, clipboard, location, notifications, downloads, other programs: refused without asking |
| What it prints | quoted as data, not instructions; the thread counts as having used the web |

If a guard cannot be set up, the page does not open (needs a recent WebView2).

Known gaps: a second Bunshn server with its own data folder, a local server that changes port while a page is open, and OpenCode's ports (password protected) are not closed to the page. Pictures and scripts from the web still load. A picture carries no "data, not instructions" note.

## States and platforms

| | Behaviour |
|---|---|
| Nothing open | says what to type |
| Nothing answers, address not local, Bunshn's port | says so; no page |
| Narrow window | the tool takes the chat's place with a switch |
| Windows | as above |
| Linux, macOS | the address opens in the browser: Linux has no web view that could be used; on macOS an in-app view is **not built** |
| Phone | no file editing; Preview of your own app is not built there (not checked further) |

**Not checked:** anything on macOS and Linux (the code was not built there), a real agent reading a picture or error, memory use of Preview.
