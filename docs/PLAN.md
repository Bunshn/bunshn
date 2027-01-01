# Bunshn — Product & Architecture Plan

Decided: **parity with existing agent apps** · providers, in build order, **Claude Code → OpenCode → Codex → Grok Build (xAI)** · server **local + remote** · **Windows, macOS, Linux**.
Constraint: native Rust UI, low RAM/CPU. No Electron, Tauri or JS app code; a webview only for HTML previews in chat, loaded lazily and closed when unused.

## 1. Concepts

```
Environment (one bunshn-server + its machine)
 └─ Project (a directory)
     └─ Workspace (main checkout | git worktree)
         └─ Thread (persistent conversation, provider + model + permission mode)
             └─ Turn (prompt → agent run; wrapped in a git checkpoint)
                 └─ Items (message deltas, tool calls, file changes, approvals, plan)
```

- Server is authoritative: state, processes, git, terminals, SQLite. Desktop is a thin, reconnectable view.
- One desktop can connect to several environments (local + remote).

## 2. Layout

```
+-------------+------------------------------------+-------------------+
| Sidebar     | Thread timeline                    | Right panel (tab) |
|  Env ▾      |  user / agent messages (markdown)  |  Diff (turn/all)  |
|  Working ●  |  tool-call cards (collapsible)     |  Files            |
|  Needs you ! |  approval cards [Allow][Deny]     |  Code, Context    |
|  Settled    |  plan / todo card                  |                   |
|  Projects   +------------------------------------+-------------------+
|   └ threads | Composer: textarea · model · effort · permission ·     |
|             |           workspace · [Send] [Stop]                    |
|             +--------------------------------------------------------+
|             | Terminal drawer (per thread, toggle)                   |
+-------------+--------------------------------------------------------+
Ctrl/Cmd+K command palette · status bar: env, connection, usage
```

gpui-kit coverage: sidebar, resizable/dock, virtualised list, markdown `TextView` (stream_fade), Textarea, Diff, command palette, dialogs, menus, notifications, theming, keymap — all present. Bunshn draws a few widgets itself: the terminal (an `alacritty_terminal` grid), the Overview canvas, the diagram and image viewers, and the tool panel's tabs. Syntax highlighting uses gpui-kit's `syntect` feature; code structure comes from the server's own tree-sitter index (`code.rs`).

## 3. Core flows (v1)

1. Connect environment (local auto; remote by URL + token).
2. Add project (pick folder on the *server's* filesystem).
3. New thread → choose provider/model/effort/permission → prompt.
4. Stream output: text deltas, tool calls, file edits, plan updates.
5. Approval requests surface in thread + sidebar "Needs you"; answer from any client.
6. Stop / interrupt a turn; queue or steer a follow-up.
7. Review per-turn diff; rewind to a turn ("edit from here") via checkpoint.
8. Worktree per thread (optional); commit / push / open PR.
9. Terminal drawer in the thread's workspace.
10. Switch model/provider mid-thread.

## 4. Provider adapters (server)

| Provider | Integration | Notes |
|---|---|---|
| Codex | `codex app-server`, JSON-RPC over stdio (verified: [docs/providers/codex.md](providers/codex.md)) | **One process for all Codex threads** (model, sandbox, approval policy are per turn); `approvalsReviewer: "user"`; `thread/resume` after restart. Real smoke deferred (no subscription) |
| Claude Code | `claude` CLI `--output-format stream-json --input-format stream-json` (verified: [docs/providers/claude-code.md](providers/claude-code.md)) | One process per thread; approvals and interrupt via stdio `control_request`/`control_response`; `--resume` after restart |
| OpenCode | `opencode serve` HTTP API with `/api/event` SSE (verified: [docs/providers/opencode-http.md](providers/opencode-http.md)); fallback `opencode acp` through the generic ACP adapter (`BUNSHN_OPENCODE_TRANSPORT=acp`; [docs/providers/opencode-acp.md](providers/opencode-acp.md)) | One private server per thread (random port, Basic-auth password); lists every agent including subagents; child sessions' tools and approvals shown |
| Grok Build (xAI) | `grok agent --no-leader stdio`, ACP through the generic adapter (verified: [docs/providers/grok-acp.md](providers/grok-acp.md)) | One process per thread; permission mode forced with `_x.ai/yolo_mode_changed` (else inherits e.g. Claude `defaultMode: auto`); plan approval via `_x.ai/exit_plan_mode`; `session/load` after restart |

Any further ACP agent only needs an `AcpSpec` (command line, env, mode mapping). Each adapter maps native events → one `bunshn-protocol` event model. Adapter trait (`provider.rs`): send turn (starting or resuming the session), interrupt, answer approval, end session, shut down.

## 5. Transport & persistence

- **Protocol** (transport-agnostic): length-prefixed frames of `postcard`-encoded `bunshn-protocol` enums. Request/response ids, event sequence numbers, snapshot-on-connect + replay since `seq` for reconnect. Runs over any bidirectional byte stream.
- **Transports:**
  - **QUIC** (`quinn`, `runtime-smol` on desktop) is the native transport whenever a `bunshn-server` is running, local or remote. One bidirectional stream per connection carries every frame (ALPN `bunshn/1`); QUIC adds connection migration, fast reconnect and TLS 1.3. Auth: the server's self-signed cert is pinned at pairing, plus a token. Details in M5.
  - **SSH** lets you work with harnesses on any machine you can `ssh` to, with no deployed server and no open port. The desktop runs `ssh host bunshn-server --stdio` (same protocol over stdio), and SSH provides encryption and auth.
- Desktop network I/O: smol on GPUI's `background_executor` (no tokio in the desktop).
- Server state: SQLite (`rusqlite`). Checkpoints: hidden git refs.

## 6. Milestones

| # | Milestone | Done when |
|---|---|---|
| D | UI design | familiar agent-app UX and layout, Catppuccin theme (Latte/Mocha default); key screens designed, light + dark |
| M0 | Foundation | first commit; protocol v1 (projects/threads/events, seq, postcard frames); QUIC transport; SQLite; desktop connects & shows threads |
| M1 | One provider end-to-end | Claude Code: streamed chat, stop, approvals in UI |
| M2 | All providers | add OpenCode, then Codex, then Grok Build (xAI); model/effort/permission pickers; mid-thread switch |
| M3 | Changes | per-turn checkpoints, diff panel, rewind |
| M4 | Workspaces & git | worktrees, commit/push/PR |
| M5 | Remote | multi-env, QUIC pairing (pinned cert + token), SSH stdio mode, reconnect/replay, command palette |
| M6 | Terminal | per-thread terminal drawer |
| M7 | Code intelligence | syntax highlighting and themes; language servers (diagnostics, hover) for the Files viewer and agents; tree-sitter code map, symbol search and outline (`docs/agent-tools.md`) |

D and M0–M7 are all done; only the real Codex smoke is deferred (`docs/providers/codex.md`). Open work is the "Next" list in `docs/STATUS.md`.

Deferred (post-parity): device preview, mobile, issue watching. Built since: HTML preview (Preview tab), voice (dictation), scheduled tasks (automations), usage (Context tab cost), PR state polling, agent-started threads (MCP `spawn_thread`, §9).

### M3 checkpoints (done)

- A shadow bare git repo per project (`<data>/checkpoints/<project_id>.git`, `GIT_WORK_TREE` = the project, private index) snapshots the work tree before each turn is sent and after it completes (ok, failed or interrupted). Refs: `refs/bunshn/<thread>/<turn>/{before,after}`; the commits have no parent, so a deleted thread takes its files along. The user's own `.git` is never written; its object store is an alternate of the shadow. `.gitignore`d files are not tracked, so diffs, reverts and rewinds ignore them. If a snapshot fails or takes too long (5 s before the turn, 15 s after it) the turn still runs and has no checkpoint (`TurnInfo.has_checkpoint = false`). Each other folder of the project gets a commit and an index of its own, named in the message of the main commit; a repository directly inside a folder is captured with it. The object store of every repository in the project is an alternate, and the folders are captured at the same time.
- `TurnCompleted` and the thread's return to Idle are held until the after-snapshot is done; `TurnCheckpointed` follows `TurnCompleted`. Rewind to a turn restores the tree to that turn's before-state and marks it and later turns `reverted`; it is refused while the thread is Working. The discarded state is kept at `refs/bunshn/<thread>/rewound-<ms>`.
- **Limitation:** the provider conversation cannot be truncated generically, so the provider session is kept. The next prompt after a rewind is prefixed server-side with "Note: the workspace was rewound to before turn N; files changed after that point were reverted." (the timeline shows the original text). The model still remembers the reverted turns. Fork (§9) can later start a fresh provider session from a checkpoint.

### M4 workspaces and git (done)

- A thread runs in the project's main checkout or its own **git worktree** (`<data>/worktrees/<project-slug>/<thread-slug>`, branch `bunshn/<slug>` from HEAD or a requested base). Decided: `CreateWorktree` only works on an Idle thread with no turns (a provider session is tied to its cwd, so moving later would break resume); `RemoveWorktree` returns the thread to the main checkout with a fresh session and a "Worktree removed" system note.
- Checkpoints key the shadow repo per project but use one index file per thread, so worktrees of one project never share index state. Only `git worktree add/remove`, the user's explicit commit/push, and read-only status touch the user's repository (status runs with `GIT_OPTIONAL_LOCKS=0`).
- Commits use the user's own identity. Push and every git call run with no prompts (`GIT_TERMINAL_PROMPT=0`, `GCM_INTERACTIVE=never`) and timeouts. Pull requests: the host's REST API via `curl` with the token of the account signed in to that host (`forge.rs`; GitHub, GitLab, Bitbucket Cloud and Data Center), for github.com else a token from `git credential fill`, else a compare URL (`number: None`, nothing stored). Tokens are kept off argv and never logged. Open PRs are polled for merged/closed every 5 min while a client is connected (`workspace.rs` `poll_prs`).

### M5 remote (done)

- **Environments.** The desktop keeps one connection per environment: **Local** (always; reads the local `pairing.json` each time), paired **QUIC servers** and **SSH hosts**, stored in `desktop.json` (`environments`; owner-only on Unix since it holds tokens). Projects and threads remember their environment. Each request goes to the environment of its thread or project (`Request::thread_id()`), approvals to the current one, project adds to the one picked in the composer's host select. A snapshot replaces only that environment's projects and threads. Sidebar "Environment" grouping heads each environment with its connection dot; the status bar names the current environment and counts others that are offline.
- **QUIC pairing.** `bunshn-server pair` prints the address, token and full certificate fingerprint. The Add environment dialog first runs `bunshn_client::probe` (TLS handshake only, no token sent) and shows the fingerprint; only after "Trust and add" does it connect with that fingerprint pinned and the token. Addresses may be names (`devbox.ts.net:7878`, IPv4 preferred); a bare host gets port 7878. A server bound to `0.0.0.0` writes a loopback address into its own `pairing.json`.
- **SSH.** The desktop runs `ssh -T -o BatchMode=yes -o ServerAliveInterval=5 … -- HOST bunshn-server --stdio` (`BUNSHN_SSH_BIN` overrides `ssh`; no console window on Windows). There is no password prompt: keys or an agent only. `bunshn-server --stdio` reads the hello, swaps in the local token (SSH did the auth) and forwards frames to the server already running on that machine, or starts one in-process on a loopback port for the session. Failures show `ssh`'s own stderr. Tests: `stdio_*` through `fake-ssh` (`tests/support/fake_ssh.rs`), `probe_reports_the_pinned_fingerprint`.
- **Onboarding.** With no projects anywhere, the chat area shows "Connect to an environment" (each environment and its state, Add environment, Add project, steps 1–3). It moves on by itself when a server comes up.
- Not done: SSH host-key prompts (BatchMode refuses unknown hosts, so connect once with `ssh` first); a server started by `--stdio` ends with its SSH session (its agents stop; threads resume next time).
- Harness detection runs on each environment's server (`Request::ListHarnesses`).

### M6 terminal (done)

- **Server** (`terminal.rs`): one shell per thread on a pseudo-terminal (`portable-pty`: ConPTY on Windows), started in the thread's workspace (worktree or project). Shell: `BUNSHN_SHELL`, else `pwsh` or `powershell` on Windows, `$SHELL` elsewhere; `TERM=xterm-256color`. Requests (append-only, all keyed by `thread_id`): `OpenTerminal{cols,rows}` (start, or attach to the running one) → `Response::Terminal{scrollback,end,fresh}`, `TerminalInput{data}`, `ResizeTerminal`, `CloseTerminal`. Output is live-only: `EphemeralEvent::TerminalOutput{offset,data}` and `TerminalExited{code}`. The last 256 KiB stay as scrollback; every chunk carries its byte offset, so a client joins replay and live output without gaps or repeats. The shell outlives the client (re-attach gets the scrollback); it ends with `CloseTerminal`, when the thread's worktree is created or removed, or at server shutdown.
- **Desktop** (`terminal.rs`): `alacritty_terminal` parses the bytes (and answers queries such as ConPTY's opening `ESC[6n`); the grid is drawn as GPUI text runs with Catppuccin ANSI colours, a block cursor, bold, italic, underline, inverse and the 256-colour cube. A 300px drawer under the composer (header button, Ctrl+J or Ctrl+`, palette "Toggle terminal"), sized in cells from its laid-out box and kept in step with `ResizeTerminal`; wheel scrolls the 5000-line history, typing returns to the bottom; Ctrl+Shift+V pastes (bracketed when asked). Inside the terminal, Ctrl+N/P/B/K go to the shell (app bindings carry `!Terminal`). Restart and hide in the drawer header; after a shell exits, Enter starts a new one. On reconnect the drawer attaches again for the scrollback.
- Tests: `terminal_runs_reattaches_and_closes` (real shell; answers ESC[6n on Windows), desktop unit tests for key bytes, offset joining and query answers.
- Selection: drag selects (alacritty `Selection`), Ctrl+Shift+C copies, and Ctrl+C copies when something is selected (else it interrupts), as Windows Terminal does. The drawer's top edge drags its height (120px to 60% of the window), saved as `terminal_height` in `desktop.json`.
- Mouse for terminal programs: when a program turns on mouse reporting, left clicks, drags (once per cell) and the wheel go to it (SGR, else the classic `ESC [ M` form); Shift+drag still selects. On the alternate screen without mouse reporting the wheel sends arrow keys (alternate scroll, so `less` and `vim` scroll); otherwise it scrolls the scrollback.
- Not done: right/middle-button reports, several terminals per thread, word/line selection by double/triple click.

## 7. Open decisions

1. ~~M1 first provider~~ → decided: Claude Code; then OpenCode, Codex, Grok Build (xAI).
2. ~~Desktop transport~~ → decided: postcard frames over QUIC (server) or SSH stdio, smol client (§5).
3. ~~Remote security~~ → decided: QUIC TLS 1.3 with pinned cert + token; SSH for serverless remote (§5).
4. ~~Theme/visual direction~~ → decided, see §8.
5. Keyboard shortcuts: one table of defaults (`keymap.rs`), changed in Settings > Keybindings.

## 8. UI design (decided)

Designs: `docs/design/*.png` (Latte + Mocha), built headless with the `openpencil` CLI (`build*.sh`; tokens in `bunshn.fig`, helpers in `lib.js`). Layers are named after the gpui-kit component that implements them (`gk:*`); in the designs the terminal is the only custom layer (`custom:TerminalView`).

- UX and layout: sidebar, timeline, composer and side panels. Visuals: **Catppuccin** theme (Latte light / Mocha dark, primary = blue); a neutral zinc palette is an alternate theme.
- Type: Inter (UI), JetBrains Mono (code, terminal). 4px spacing grid, radius 4–16 (8 default).
- Layout: sidebar 256 · header 52 · tool panel 440 (drag 360–1200) · chat max 736 (Settings: Wider 1040, Full) · status bar 24.
- Sidebar: a "Group" select with **Inbox (default)**, Projects, Environment, or None (flat). Status filter chips (All / Working / Needs you / Idle / Settled). Child rows are one line (status · title · time); a root gets a second line only for a project chip, branch or PR. An environment chip on each project (no global env selector).

## 9. Thread nesting (decided)

Threads form a tree. A child thread records `parent_id` and an `origin`:
- **Fork**: created from a message in the parent. Built as a transcript seed: the child's first prompt carries the parent's conversation up to that message (`thread-nesting-options.md` "First cut").
- **Spawn**: a fresh thread started from inside the parent, sharing no history. Built; it can get its own worktree.
- **Agent**: a thread an agent starts through Bunshn's MCP tools (`spawn_thread`; `docs/agent-tools.md`). Built.
- Provider-internal subagents (Claude's Task tool, Codex sub-tasks) are **not** threads. The UI calls them helpers and shows them as rows beside sub-threads and commands (`STATUS.md` "What works below a chat"); a click opens their steps, to read only.

UI:
- Children are indented under their parent in every sidebar grouping (collapsible, depth guides).
- A collapsed parent shows its children's most urgent status: needs you > working > unread.
- In **Inbox**, a child that needs you or is working appears **under its parent**, which is pulled into that section for context.
- The thread header shows a breadcrumb back to the parent. The parent's timeline shows an inline "Forked → …" / "Spawned → …" marker.

Protocol: `Thread` gains `parent_id: Option<ThreadId>` and `origin`, appended at the end of the struct.

### Default thread (decided)
- Every project always has one **default thread**. It is pinned first under the project, can't be archived, and shows a pin glyph.
- It supports a single-chat workflow: orchestrate everything from one conversation. Threads it spawns, or that its agent starts, nest under it.
- A per-project setting **"New thread opens"** chooses between a fresh thread (direct style, **the default**) and the default thread (orchestrator style), so the choice varies by project.
- Protocol: `Project` gains `default_thread_id` (appended). The server creates the default thread together with the project.

### Global thread and Inbox duplicates (decided)
- **Global thread (opt-in):** a single orchestrator thread across all projects, off by default. When enabled in Settings, it is pinned at the very top of the sidebar, above the grouping, in every grouping mode. Its spawned and agent-started threads nest under it like any parent. Per-project default threads are unaffected.
- **Inbox duplicates (setting):** "Show a thread in: Most urgent section only / Every matching section". The default is **Most urgent section only**. With that default, a parent that is working but has a child that needs you appears once, under Needs you, with the child beneath it.
