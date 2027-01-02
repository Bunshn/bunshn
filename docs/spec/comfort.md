# Comfort

Notifications, tray, zoom, keys, editing and actions, installing and updating, and what long threads cost. How to use them: [user guide](../USER_GUIDE.md).

## Notifications

- One switch per kind: needs you, turn finished (off at first), turn failed, goal met or stopped, limit reached or over.
- While Bunshn is in front: nothing, or only threads other than the open one.
- Text names the thread and what it wants; a click opens it (for a sub-thread's request: the main thread, at the request). Several at once become one per 5 seconds.
- Sub-threads notify only when they need you, or fail where the thread above will not hear of it.
- **Phone:** a finished turn says nothing while sub-threads still work; a question says so at once.
- No Allow or Deny in a desktop toast: you should read what you allow. Do Not Disturb is the system's job.

## Tray and closing

| Close button | Result |
|---|---|
| Keep running in tray (default) | Hides; agents and tool windows go on |
| Off | Quits, with its tool windows and the server it started |

- One running Bunshn; a second start shows it.
- Never a window that cannot be got back: on Linux without a tray, or on Wayland, closing minimises. On macOS the Dock brings it back.

## Zoom and keys

- Zoom (Ctrl and `+`, `-`, `0`) on all three systems, through patched copies of the UI library, the price of having it at all.
- Every shortcut can be changed or added; search by name or by pressing keys. A taken key asks "Use it here" rather than letting the last rule win silently.
- Not bindable: plain letters, Enter, Esc, Tab, arrows, copy, paste, undo. Ctrl+letter goes to the shell while the terminal has focus. Cmd on macOS, so Ctrl stays the shell's.
- A new default key never overrides yours. Keys belong to the app on that computer.
- Not built: two-step shortcuts, shortcuts while another app is in front.

## Suggested next prompt

Off until you turn it on, per computer: one more request after each reply, from your plan. Shown grey; **Tab** puts it in the box; never sent by itself. Pauses at 75% of a plan limit. Claude only. **Not built:** Codex.

## Voice and previews

- The read-aloud voice (318 MB) is downloaded only after a yes, can be cancelled and removed. The computer you sit at speaks, also for remote threads.
- Dictation uses the system's own recorder (on Linux `pw-record`, `parec` or `arecord`), so no audio library with an unwanted licence is linked.
- HTML pictures: a web view on Windows, an installed Chrome-type browser on Linux. Pages get no network.
- **Not built on macOS:** dictation, read aloud, HTML pictures and the Preview tool.

## Editing, opening and project actions

See [files-and-preview.md](files-and-preview.md). Beyond what is there:

- A failed action leaves a card in the chat with Run again and Ask. Actions are suggested from `package.json`, `Cargo.toml` or a `Makefile`; none is added or run by itself.
- **Agents see the list but cannot run, add or change one:** an action that runs in every new worktree would be a way round approvals.
- Limits: 50 actions and 64 KB for a repository's file, 500 MB of files copied to a worktree, nothing through a link.
- Not built: ports, schedules (use [automations](automations.md)), per-system commands.

## Installing

- One line from the repository on GitHub, per system; `--dev` (`-Dev`) for test builds. Not from release assets (whoever edits a release could change script and file together) nor a second website to guard.
- The script installs **only what the release key signed** (checked with `ssh-keygen`; missing tool: it stops and names the package), then size and SHA-256. No option skips this.
- Your user only, no admin. It stops if Bunshn is running or a newer version is installed, and never touches threads or settings.
- Windows also has an installer; Linux a `.deb` and an archive (the script uses the archive: no sudo, and it updates itself).
- macOS: Apple Silicon, test builds only, ad-hoc signed without an Apple account, so macOS asks for permissions again after updates. A developer account would end that.
- Not built: Windows code signing; macOS releases from the stable branch.

## Updating

- The app follows its own line (release or test), downloads in the background, installs at the next start or "Restart to update", which asks if agents are at work.
- Accepted only if signed by a key built into the running app, for this version, newer, the exact file and size, and both programs answer. If the new version does not reach its server, **the old programs and data come back**.
- Any paired device may ask another computer to update, when idle or now.
- `.deb` installs only say that there is an update. A server started without the app cannot update itself.
- A macOS build that fails never delays Windows or Linux.
- "What's new" appears only after updates that changed something for you.
- The phone app updates itself from releases (Wi-Fi, or on a tap).

## Long threads

Measured: many turns cost almost nothing; many **sub-threads** do, if each one's chat is loaded.

- Settled sub-threads load only their last reply until opened or at work (computer and phone). Old turns load a page at a time.
- Nothing is pruned or deleted to save space: all context is kept.
- **Not built:** a server summary per sub-thread; `list_threads` paging (it stops at 100 and includes settled ones); "Continue in a fresh main thread" with a handoff you edit (high risk: reports and rights hang on the thread's id).
- Not checked: removing checkpoint index files of settled threads to save disk.

Rule for all of it: nothing redraws or polls while idle, and memory and CPU are measured before and after a heavy feature.
