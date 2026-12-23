# Changelog

All notable changes to Bunshn are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and Bunshn uses
[Semantic Versioning](https://semver.org) (see `docs/RELEASING.md`).

Newer versions are described on the [releases page](https://github.com/Bunshn/bunshn/releases).

## [0.4.0] - 2026-12-23

The first release with a ready-made download, for 64-bit Windows.

### Added

- **Calmer look.** No sidebar header, one-line thread rows, a flat list by default and the new
  Ai palette, indigo ink with a vermilion accent (Sumi replaces Neutral; Catppuccin stays in
  Settings › Appearance). Palette, grouping and density are reset once, with a notice.
- **Sub-threads in the parent's chat.** Each sub-thread has a card where it was started. The card
  says what it is doing, shows its last reply, and asks you there when it needs an approval or an
  answer. A click opens the sub-thread's chat beside the parent.
- **Session and Activity tabs.** Session shows a thread's tasks, sub-threads, changes, cost and
  context use. Activity lists the turns; pick one to see its steps, where the time went and what
  it cost.
- **Pull requests without `gh`.** Sign in to GitHub, GitLab or Bitbucket, also self-hosted, under
  Settings › Git & worktrees. A dialog leads you through it.
- **Ready for the phone app**, which is not public yet. Settings › Environments shows a QR code to
  pair it. This computer turns its speech into text and reads replies aloud.
- **Unsent text is kept.** Each thread keeps what you typed but did not send, also after a
  restart, and shows it on your other devices. A new thread you have not sent yet has a row
  with a pencil in the sidebar and keeps its model, mode and worktree too.
- **Dictation holds its thread.** You cannot open another thread until your words are in.
- **Sub-thread views.** Folded (default), Always nested, Tabs in the chat, or Chat only.
- **Pin threads** to the top of the sidebar. A project's default thread can no longer be
  settled, archived or deleted.
- **One main thread per project** (Settings › Appearance › Sidebar): the project keeps a single
  pinned thread whose agent starts a sub-thread for each piece of work.
- **Queue prompts while a turn runs.** Enter (or the Queue button beside Stop) queues the
  prompt; queued prompts show as chips above the composer. Click a chip to edit it, or x to
  cancel it. After a failed turn your queued prompts wait until you write again.
- **Agents can ask you questions.** Claude's `AskUserQuestion` and Codex's questions open a
  question card with choices, multi-select and an "Other" field. The thread shows as Needs you.
- **Thinking row.** Agent reasoning streams into a collapsed "Thinking…" row that becomes
  "Thought for Ns"; click it to read the text. Works for Claude, Codex, OpenCode and Grok.
- **Delete threads and remove projects** from a hover button or the palette, behind a
  confirmation. Bunshn's own data, worktrees and checkpoints go; the project folder and your
  own branches are never touched; a deleted thread's `bunshn/…` worktree branch goes with its
  worktree.
- **Child threads in their own worktree.** "New child thread" follows the composer's
  Local checkout / New worktree choice; agents can ask for one through `spawn_thread`.
- **Notifications (Windows).** While the window is hidden or unfocused, approvals (and, with
  "All", finished turns) show a tray balloon and flash the taskbar. Clicking opens that thread.
  Settings › General › Notifications: All, Needs you only (default), Off.
- **Retry** and **Edit and resend** on a failed or interrupted turn.
- **Ctrl+.** stops the running turn; **Ctrl+Shift+M** opens the model picker, which now works
  from the keyboard (type to search, Up/Down, Enter, Esc).
- **Pull request badges update by themselves.** Open pull requests are re-read every 5 minutes
  while a desktop is connected, so the badge turns merged or closed.
- **Claude plans.** Claude's `TodoWrite` list shows as a plan card.
- **Claude models and agents** are listed live from Claude Code; picking an agent runs Claude
  with `--agent`.
- **Deny with a reason.** Typing in the composer and pressing Enter while an approval waits
  denies it with that text as feedback.
- **Long threads load in pages.** The chat opens on the newest 200 messages; scrolling to the
  top loads older ones and keeps your place. The chat list is virtualised, so only visible rows
  are built.
- **Paired devices** (Settings › Environments) lists every phone and computer that may use this
  one, also while it is away. Remove cuts it off at once.
- **Files open rendered.** The Files tab shows Markdown as a page, and Mermaid, SVG and HTML files
  as a picture. The eye button switches to the source, and each kind opens the way you left it.
- **Long lines wrap** in the Files and Diff tabs. A button in their toolbars turns it off.
- Crash logs: the desktop appends panics to `desktop.log` in the data folder.

### Changed

- **Breaking: protocol v6.** Every token now expires, and remote clients pair with a one-time
  code, then ask for their own device token. Threads carry a pin, projects a one-main-thread
  setting, and the server keeps unsent text, which older apps cannot read. Update every desktop
  and phone app together with the server, also servers on remote machines: the handshake refuses
  any other version.
- **PlantUML diagrams removed.** ```` ```plantuml ```` blocks show as code. The renderer embedded
  a GPL-3+ theme and needed an EPL-2.0 layout engine, which Bunshn's permissive-only licence rule
  does not allow. Mermaid diagrams are unchanged.
- **A version mismatch is explained.** It now says "Server speaks protocol X, this app Y:
  update …" instead of failing silently, the version is checked before the token (so you are
  told to update, not to re-pair), and the desktop retries every 60 s.
- Switching a thread to another harness says first that it will not know what was said so far.
- Generated commit messages use the thread's own harness, model and effort.
- One-shot harness calls (commit messages, dictation rewrites) run with every tool disabled.
- Esc denies an approval only when the chat or composer has focus, and a key answers an approval
  only once it has been in view for 0.7 seconds.
- An agent whose thread has been idle for 30 minutes stops, which frees hundreds of MB; the next
  message resumes it. It stays while something it started still runs or a timer it set itself has
  yet to go off.
- With the terminal drawer open, looking at another thread no longer starts a shell there: a click
  or Enter does.
- Reverting a file is refused while another thread works in the same folder. What it overwrites or
  deletes is kept in the snapshots first.
- With more than one computer, Settings › Git & worktrees has a Computer choice.
- `server.log` is kept as `server.log.1` when the desktop starts a new server.
- Palettes, fonts and the logo come from the shared `bunshn-brand` crate.

### Fixed

- Very long threads no longer drop the connection in a reconnect loop.
- A prompt that fails to send goes back into the composer (or into an error notification if you
  have moved to another thread).
- The agent tools reconnect after a server restart instead of failing for the rest of the session.
- Automation queues and the automatic-turn limit survive a server restart.
- Claude starts a new session when `--resume` finds no conversation; Claude and Codex turns that
  ignore Stop end after a short grace period.
- Codex questions (sent at the end of a turn) are shown instead of being lost.
- Real Claude now shows its thinking (it needs `--thinking-display summarized`).
- A thread shows as working while agents that Claude started work in the background, or Claude goes
  on by itself after a command or a timer; it looked idle, and Stop was missing.
- The lock file Claude keeps in the project while it has a timer is not listed as a change.
- A failing harness listing no longer starts `claude` again for every request.
- The dictation model's SHA-256 is checked after download; a bad or oversized file is deleted.
- Diagram render errors are no longer logged as crashes; failed settings saves are reported.
- Restoring a thread that was archived by itself lasts; it was archived again within seconds. New
  work in an archived thread restores it, and is no longer stopped when another one is archived.
- The Windows release starts on a PC without the Visual C++ runtime.
- Closing a terminal ends the programs that run in it, and a worktree with an open terminal can be
  removed.
- Closing the window to the tray ends a dictation (its words go in the message box) and an HTML
  preview.
- Opening an HTML preview while other cards are drawn no longer ends the app, nor do three cases in
  the Overview.
- A slow push, sign-in or prompt holds up only its own thread, and Stop works while an agent starts.
- A git command past its time limit ends with everything it started. An SSH connection ends with its
  server.
- A settings or sign-in file that is locked by another program is no longer replaced with an empty
  one.
- Pictures in a chat leave the graphics memory with their thread; each visit to a thread with big
  diagrams used to keep 64 MB more.
- The code map also works for very big workspaces.
- What an agent had said before it crashed or was ended stays in the chat.
- A worktree that could not be made leaves no folder and no branch behind.
- A server that listens on one address of its computer lets the desktop on that computer in.
- Off Windows, what an agent started ends with it, and the server ends its agents when the system
  or a closing terminal ends the server.
- While an agent works, the desktop no longer builds its whole window again for every step of a
  turning spinner. With many threads that kept a processor core busy.
- An opened step shows the whole command and all of its output in one box that scrolls.
- An automation form, a code search and an opened file stay with the thread they belong to.
- The list of commands closes when the word it completes is gone.
- Terminals work again after the server restarts.
- The first screen says what is wrong when Bunshn was started from inside the zip, or when its server
  does not start.
- Alt+Tab, the taskbar and screen readers name the window, and Windows shows the version of the
  program.
- A changed line is coloured across the whole Diff tab.
- The window can be moved from every screen, also before the first thread is open and when a long
  title fills the header. The title itself drags the window too.

### Security

- A drawing in a chat cannot open files or connect to other computers, and HTML in a chat cannot
  reach the network.
- A link in a chat opens a web page or a file of the project, never a program. Its tooltip shows
  where it leads.
- An approval shows everything it allows: the whole command or edit, the folder it runs in, and
  hidden characters written out.
- "Always allow" covers one exact command in PowerShell too, as it does in Bash. Where OpenCode or
  Grok keep a wider rule, the card says so.
- Deleting a thread also removes its files from the snapshots and its texts from the event log.
- A git sign-in goes to the computer named in the dialog, never to the one of the open thread.
- Hidden control characters in pasted text are left out: they could run a command in the terminal.
- A client without a token can no longer fill the server's memory.
- A data folder outside your Windows profile is closed to the computer's other accounts, and the
  server asks an agent for its default model there, no longer in the shared temp folder.

## [0.3.0] - 2026-12-09

### Added

- Image previews and galleries in chat.
- Open-source release: dual MIT/Apache-2.0 licence, security policy, code of conduct, CI.

### Changed

- Renamed from Tern to Bunshn, with a new app icon.
- Faster answers on large data: messages, turns and child threads are indexed.

### Fixed

- Approval bypasses: OpenCode code-mode `execute` always asks; Claude's "Always allow" for Bash
  covers only that exact command.
- Reverting a file whose name has brackets (such as `[id].tsx`) no longer touches other files.
- A wedged agent or slow git write no longer freezes a connection.
- Harness probes no longer leak processes; Codex turns no longer get stuck; OpenCode approvals
  are no longer lost.
- Errors no longer flash briefly while connecting; forced worktree removal is reliable on Windows.

## [0.2.0] - 2026-12-03

### Changed

- Releases are made with cargo-release, one version for the whole workspace.

### Fixed

- Hardening: the pairing token is compared in constant time; Windows `.git` aliases are refused
  in the Files tab; the data folder and secret files are owner-only on Unix; `desktop.json` is
  saved atomically; the dictation model download is pinned.
- An agent's whole process tree is killed on Windows, and agents stop when their thread is
  archived.
- The event log is pruned, checkpoint repos are repacked daily, and unused code indexes and
  language servers are dropped.

## [0.1.11] - 2026-12-03

- Composer completions for `/` commands, `@` agents and `$` skills from each harness.
- Overview: timeline, breakdown and workload of every thread's activity.

## [0.1.10] - 2026-12-03

- OpenCode over its HTTP API, a unified model picker, a full-window diagram viewer and harness
  icons. The picker shows what harness defaults resolve to.
- Fixed: harnesses installed after the terminal was opened are found (Windows); caption buttons
  work on the settings screen.

## [0.1.9] - 2026-12-03

- The desktop connects in about 160 ms on start (was about 8 s).

## [0.1.8] - 2026-12-03

- Syntax highlighting in chat and Files, language servers and a tree-sitter code index.

## [0.1.7] - 2026-12-03

- Virtualised diff, font settings, window zoom and settling threads.

## [0.1.6] - 2026-12-03

- Global orchestrator thread, archive, and a Close button setting.

## [0.1.5] - 2026-12-03

- Tool panel tabs open from "+" and close one by one.

## [0.1.4] - 2026-12-03

- Mermaid, PlantUML, SVG and HTML in chat; chat width setting.

## [0.1.3] - 2026-12-03

- Add project opens a folder browser.

## [0.1.2] - 2026-12-02

- Dictation: local speech to text, with rewrite modes.

## [0.1.1] - 2026-12-02

- The desktop starts its own server when none answers, has no console window, hides to the
  tray on close, and has an app icon.

## [0.1.0] - 2026-12-02

- First tagged version: QUIC client and server, Claude Code, OpenCode, Codex and Grok Build,
  approvals, checkpoints with diff and rewind, worktrees with commit, push and pull requests,
  remote environments over QUIC or SSH, a terminal, child threads, agent tools and automations.

[0.4.0]: https://github.com/Bunshn/bunshn/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/Bunshn/bunshn/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/Bunshn/bunshn/compare/v0.1.11...v0.2.0
[0.1.11]: https://github.com/Bunshn/bunshn/compare/v0.1.10...v0.1.11
[0.1.10]: https://github.com/Bunshn/bunshn/compare/v0.1.9...v0.1.10
[0.1.9]: https://github.com/Bunshn/bunshn/compare/v0.1.8...v0.1.9
[0.1.8]: https://github.com/Bunshn/bunshn/compare/v0.1.7...v0.1.8
[0.1.7]: https://github.com/Bunshn/bunshn/compare/v0.1.6...v0.1.7
[0.1.6]: https://github.com/Bunshn/bunshn/compare/v0.1.5...v0.1.6
[0.1.5]: https://github.com/Bunshn/bunshn/compare/v0.1.4...v0.1.5
[0.1.4]: https://github.com/Bunshn/bunshn/compare/v0.1.3...v0.1.4
[0.1.3]: https://github.com/Bunshn/bunshn/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/Bunshn/bunshn/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/Bunshn/bunshn/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/Bunshn/bunshn/releases/tag/v0.1.0
