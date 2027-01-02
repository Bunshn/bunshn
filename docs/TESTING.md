# Testing Bunshn by hand, and a review guide

Part 1 is a hands-on script: real machines, real harnesses, real git. Part 2 is a review
guide: where the risk is and what to look at hard.
Resource figures are in Part 3.

Automated checks (run first; all must pass):

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace            # unit + QUIC integration tests with fake harnesses
```

Screenshot test (Windows, needs an unlocked desktop session; it takes over the keyboard for
~30 s): `cargo test -p bunshn-desktop --test screens -- --ignored`. It seeds a server with the
fake Claude, opens chat, diff, terminal, palette, settings and Latte in the real desktop, and
compares each with `crates/bunshn-desktop/tests/screens/*.png` (fails above 0.2% differing
pixels; `target/screens/out` gets `*.actual.png` and `*.diff.png`). References depend on
fonts and display scaling: after a deliberate UI change, or on another machine, regenerate
them with `BUNSHN_UPDATE_SCREENS=1` and review the new images before committing.

Try a build while you work in Bunshn (Windows): `pwsh -File scripts/try.ps1`. It builds this
checkout, ends the test instance that still runs, and starts the new one from a copy, so the next
build is not blocked. The test instance has its own data (`%APPDATA%\bunshn-test`), port and tray
icon, and shows **test** at the top of the sidebar. It goes on when the agent or terminal that
started it ends. For a fresh start quit it and delete that folder. Its agents are real, and work on
the projects that you add there. Elsewhere, or for a build you downloaded:
`bunshn-desktop --instance test`.

Real-harness smokes (cost money, need logins): `cargo test -p bunshn-server --test integration -- --ignored real_claude real_opencode real_grok` (and `real_codex` once a Codex subscription is back).

---

## Part 1 · Hands-on script

Tick each step; note anything odd with the time, so it can be found in the logs. Logs (the first two
are in the data folder, `%APPDATA%\bunshn` on Windows):

| File | Written by |
|---|---|
| `server.log` (previous run: `server.log.1`) | the server the desktop starts itself |
| `desktop.log` | desktop panics, with a backtrace, and why an update failed |
| stderr | a `bunshn-server` you start by hand |

### 0. Setup

- [ ] Build release: `cargo build --release -p bunshn-server -p bunshn-desktop`.
- [ ] Run `bunshn-desktop`. With no server running it starts `bunshn-server --owned` from beside its exe and connects in well under a second. (Starting `bunshn-server` first by hand also works; the desktop then uses that one.)
- [ ] First run on new data opens on the message box in **No project**, with a line that says which agents are ready; a signed-out one has **Sign in**. A message can be sent with no setup.

### 1. Each harness (one short task per harness, in a scratch git repo)

For each of Claude Code, OpenCode, Codex (when subscribed) and Grok Build:

- [ ] Settings › **This computer** shows the harness with its version under **Agents**.
- [ ] New thread (Ctrl+N), open the picker (the "Harness · model · effort · agent" button, or Ctrl+Shift+M), pick the harness and a cheap model, ask: "Create hello.txt containing hi, then run `git status`".
- [ ] Picker by keyboard: Ctrl+Shift+M focuses its search; typing filters, Up/Down move across harness and model rows, Enter opens a harness or picks a model, Esc closes.
- [ ] Text streams; the tool rows appear; an **approval card** appears for the write/command in Default mode; Enter allows, Esc denies (Esc only while the chat or composer has focus).
- [ ] With an approval waiting, type a reason in the composer and press Enter: the approval is denied with that text as feedback.
- [ ] **Stop** (button or **Ctrl+.**) mid-turn ends the turn within ~5 s, even if the harness ignores it.
- [ ] The chat's panel (Ctrl+Shift+S): the Usage card (click to open) shows cost per turn, and the Context card (except Grok) the **context bar**.
- [ ] Restart the server mid-thread; the desktop reconnects within ~10 s and the next prompt **resumes** the same conversation.
- [ ] Switch harness mid-thread from the picker: a strip above the message box says what goes along, the next turn runs on the new harness and knows the earlier turns, and "View" on the line in the chat opens what it got.
- [ ] Claude / OpenCode / Grok: the picker's **Agent** row lists the harness's agents (OpenCode also a **Subagent** row of `@name`s) and switching works.
- [ ] **Thinking row**: with a reasoning model, a collapsed "Thinking… Ns" row appears and becomes "Thought for Ns"; a click opens the text. It does not animate, and it is gone after a reload.
- [ ] Claude: a prompt that makes it use `TodoWrite` shows a **plan card**.
- [ ] Composer completions: `/` at the start, `@` and `$` open a list from the harness; Up/Down, Enter or Tab inserts, Esc closes. `@` lists files of the workspace too; picking a folder goes on inside it.
- [ ] Attachments: paste a screenshot, drop a file, pick one with **+**: chips with an x. Send: they show on the message, also after a restart, and the agent can say what is in the picture.
- [ ] Attach a picture without sending, end the app in the Task Manager and start it again: the chip is back with its picture. A second device shows it too; × there removes it on both. The same in New thread, and after a restart of the server.
- [ ] Type in a thread without sending, open another thread and come back: the text is still there, and the other thread had its own. The same goes for New thread, also after picking another project, and for a sub-thread between its panel in Sub-threads and its own page.
- [ ] Type in a thread, in New thread and in a sub-thread's panel, and quit right after the last key: all three texts are back at the next start.
- [ ] New thread with New worktree in a folder that is not a git repository: an error, no thread is left, and the text and choices are back in the box.

### 1a. Queue, retry and questions

- [ ] While a turn runs, type a prompt and press Enter (or **Queue** beside Stop): it becomes a chip above the composer and runs after the turn. Queue two: they run in order.
- [ ] Click a chip: edit it in place (Enter saves, Esc leaves it). The arrows move it earlier and send it now; x cancels it.
- [ ] Ctrl+Enter while a turn runs: the agent takes the message within the turn (Grok: the turn stops and the message goes). Settings > Chats > While an agent works, Enter swaps Enter and Ctrl+Enter.
- [ ] `/btw` and a question while a turn runs: a side chat opens beside the chat and answers; the turn goes on and the parent gets no report.
- [ ] Restart the server with prompts queued: they are still queued afterwards.
- [ ] Make a turn fail (e.g. stop the harness's network): a card says why, with **Details** and **Try again**; a stopped turn has **Retry** and **Edit and resend**. Queued prompts wait until you send something.
- [ ] Stop the server and send a message: it shows dimmed, "Goes when connected", with **Take back**; start the server and it goes by itself.
- [ ] Ask Claude to "ask me which colour I prefer, with options, before doing anything": a **question card** with radio buttons (checkboxes if multi-select) and an **Other** field; the thread shows as Needs you. several questions come one at a time, with **Next** and **Back**. Enter or **Submit** answers and the turn continues; **Decline** refuses. Real Claude has not been checked for this yet.
- [ ] Codex (when subscribed): a question asked during a turn is answered in place and the turn continues; a question in the final message appears when the turn ends, and the answer goes out as the next prompt.

### 2. Changes, diff and rewind

- [ ] After a turn that edits files: "Changed N files · View diff" under it; it opens the **Changes** tool (Ctrl+Shift+G toggles it) on that turn.
- [ ] Toggle **unified / split** in the Changes toolbar; line numbers on both sides; the choice is remembered.
- [ ] Drag beside some lines and write a comment; add one from the Files tab: both are chips above the composer. Switch threads and restart: still there. Edit one, remove one, send: the agent gets the rest with the message.
- [ ] Revert one hunk; change the file by hand and revert another one there: it is refused and the file stays as it is.
- [ ] In a git repository: **Uncommitted** and **Against** (another branch) show what git shows. Without git there are only the two scopes of checkpoints.
- [ ] Revert one file from the diff; the file on disk returns to its pre-turn state.
- [ ] **Rewind** to an earlier turn (confirm dialog); files return; later turns show "Reverted".
- [ ] "Edit from here" on a user message: rewinds and puts the prompt back in the composer.

### 3. Worktrees, commit, push, PR (use a throwaway GitHub repo)

- [ ] New thread with **New worktree** (pick a base branch) → the first prompt runs in `<data>/worktrees/...` on branch `bunshn/<slug>`.
- [ ] Header git menu: **Commit…** with Generate, choose files, Commit & push. Open a file with several changes and commit one hunk: the others stay uncommitted.
- [ ] **Create pull request…**: signed in to the host (Settings, the computer's page, Git) a PR is opened; on github.com without sign-in, the GitHub API with your git credentials, else a compare link opens; on any other host the error says to sign in.
- [ ] The computer's page in Settings lists, under **Git**, the hosts of your projects' remotes, each with one **Sign in**. With a sign-in app for the host: the dialog says what Bunshn will do, **Continue in browser** opens the host with the code on the clipboard, and the dialog closes by itself once you approve. Without one, or through **Use an access token instead**: step 1 opens the host's token page filled in; a wrong token is refused with the host's reason; a good one shows your name and **Sign out**.
- [ ] **Create pull request…** while signed out of the host shows **Sign in** inside the dialog; after signing in, **Create** works.
- [ ] The thread's sidebar row and header show a green **PR badge** (open).
- [ ] Merge the PR on GitHub: within 5 minutes (or at once when you select another thread and come back) the badge turns to merged; close another PR unmerged: it turns grey (closed).
- [ ] **Commit… › Generate** writes the message with the thread's own harness and model.
- [ ] **Remove worktree…** (with Delete branch): the thread returns to the main checkout with a note.

### 4. Terminal

- [ ] Ctrl+J (or **+** > Terminal) opens the **Terminal** tool in the thread's workspace (worktree if it has one).
- [ ] Run `git log`, a long `ls`, arrow-up history, Ctrl+C on a running command, Ctrl+L.
- [ ] Ctrl+N / Ctrl+P / Ctrl+B / Ctrl+K / Ctrl+F reach the shell while the terminal has focus.
- [ ] Drag to select, Ctrl+Shift+C copies (paste elsewhere); Ctrl+C with a selection copies, without one interrupts.
- [ ] `less` a long file: the wheel scrolls it; `vim` with `:set mouse=a`: clicks move the cursor.
- [ ] Drag the Terminal's tab below the chat and drag its top edge; restart the desktop: the height is kept and the shell's **scrollback is replayed**.
- [ ] Ask an agent to start a development server with `run_command`: a card asks with the whole command. Allow it: a chip with a green dot in the chat, a tab in the Terminal, a line under **Threads** in the chat's panel. Type in it. **Stop** ends it, and no process of it is left in the task manager.
- [ ] Two threads: each has its own shell. With the Terminal open, the second one starts on a click or Enter.

### 5. A second machine over the network (QUIC)

On machine B:

- [ ] `bunshn-server --addr 0.0.0.0:7878` (allow it through the firewall, UDP 7878).
- [ ] `bunshn-server pair` → note address, token, certificate.

On this machine:

- [ ] Settings › **Add computer** › Server: address `B-name:7878`, token → **Pair** shows a certificate; compare with B's `pair` output → **Trust and add**.
- [ ] A wrong token says "the server rejected the pairing token"; a wrong address says no server answered.
- [ ] B's projects appear under its name (sidebar **Group: Computer**); add a project on B from the composer's computer menu.
- [ ] Run a turn and open a terminal on B; both run on B (check `hostname` in the terminal).
- [ ] Type in a thread of B's without sending: a desktop on B shows the text within about a second. Clear it or send it there, and it goes here too.
- [ ] The same with New thread in a project of B's, with another model and New worktree: a row with a pencil shows on B, and opens with the text and those choices. Send it there: the row goes on both.
- [ ] B's page in Settings shows B's harnesses and their versions.
- [ ] Pull B's network cable / stop its server: its dot turns red within ~10 s and the status bar says "1 other computer offline"; reconnects by itself.
- [ ] B's page in Settings › **Remove computer** (confirm); its projects leave the sidebar.

### 6. An SSH host

Needs key or agent sign-in, and the host already in `known_hosts` (`ssh host` once by hand). `bunshn-server` must be on the host's PATH, or give its full path as the remote command.

- [ ] Add computer › **SSH host**: `user@host` (or a Host from `~/.ssh/config`, offered as chips) → **Test connection** shows "Connected over SSH · bunshn-server x.y · N projects" → **Add**.
- [ ] A host that rejects the key shows ssh's own message (e.g. "Permission denied (publickey)").
- [ ] Projects, turns, terminal and git all work on the host.
- [ ] Kill the ssh connection (e.g. drop Wi-Fi briefly): it reconnects; if no bunshn-server was running on the host, the one started for the session went away with it, so threads resume their sessions on the next prompt.

### 7. Settings

- [ ] Appearance: Light / Dark / System, font size, reduce motion. Chats: density.
- [ ] Appearance › Palette: Ai, Sumi or Catppuccin; all follow Light / Dark / System.
- [ ] Sidebar grouping in the sidebar and in Settings stay in step. The default is Inbox (by state).
- [ ] The list shows main threads and their forks only. One of them stands under the most urgent state of what is below it. In a project with **One main thread**, and for the orchestrator, the threads that it starts have rows too.
- [ ] A thread that starts sub-threads has one line for them in its chat, with how many work or need you; a click opens the Sub-threads tool. When all are done it opens to one line each, with the result and its document.
- [ ] A sub-thread asks a question: its main thread moves to Needs you, one line stands above the message box (two questions: one line with a count), and **Open** leads to the question in the tool. Nothing opens by itself.
- [ ] A sub-thread asks for permission: the command and Allow once, Always allow, Deny and Open stand above the main chat's message box. Answered there or in the tool, it is gone in both, and in the list.
- [ ] While the agent waits on its sub-threads, "Working" shows once, in the last row. A draft in a sub-thread's box stays with it, also after a look at another thread.
- [ ] Claude, Codex: ask for two sub-agents at once. Each row says its own current step. Click one: its steps and messages come in live in their tab of the Sub-threads tool, without a message box, and are still there when it has ended and after a restart of the server.
- [ ] Hover pin on a top-level thread moves it to the top; unpin puts it back by recency. A project's default thread has no settle, archive or delete.
- [ ] Projects › **One main thread** on for a project: its default thread is pinned, Ctrl+N opens an empty new thread beside it, and its agent starts a sub-thread for a piece of work.
- [ ] About and updates: the desktop and protocol versions, Data directory › Open, **What's new**; **Reset desktop settings** keeps computers, projects and their links, shortcuts and **Allow other devices**. Each computer's page shows its server version.
- [ ] Appearance: **Keep running in the tray when the window closes** (off: closing quits). Chats: **Archive settled threads** (1, 7, 30 days, Never).
- [ ] Appearance: UI, code, diagram and chat fonts; Chats: chat width; Ctrl+`+` / `-` / `0` zoom the whole window and the zoom is kept.
- [ ] Syntax theme: each theme recolours chat code blocks and the Files viewer; "Match palette" follows the palette (Ai for Ai and Sumi, Catppuccin for Catppuccin) and light/dark.

### 8. Threads: settle, archive, sub-threads

- [ ] Hover tick, **Settle** under the last answer or `/settle` settles a finished thread (the **Settled** line); a new prompt reopens it.
- [ ] Archive a thread (hover button or palette); the archive button (after **Search**) shows archived threads muted; restore works.
- [ ] Type words from an old message in the palette, then in the sidebar's search: its thread is listed with the line, archived ones marked; choosing it opens the thread at that message. A "quoted phrase" matches exactly.
- [ ] Ctrl+F in a thread of more than 200 messages: the count includes the ones not loaded; Enter and Shift+Enter go through all of them; Esc closes.
- [ ] Palette **New sub-thread** and **Fork from here** on a user message: the sub-thread appears in the Sub-threads tool and reports back when done; the fork of a main thread has a row in the list.
- [ ] New sub-thread with **New worktree** chosen in the composer: the sub-thread runs in its own worktree, based on the parent's HEAD (or the base you pick).
- [ ] **Delete thread…** (hover trash or palette): a confirmation, then the thread and its sub-threads leave the sidebar; a worktree only it used is removed. It is refused while the thread works, and for default threads and the orchestrator.
- [ ] **Remove project…** (right-click the project, Settings > Projects or palette): the project and its threads go; the project folder and your own branches are still there on disk; a deleted thread's `bunshn/…` worktree branch goes with its worktree.

### 8a. Notifications (Windows, Linux)

- [ ] Settings › Notifications on new data: everything but **A turn is finished** and **Sound** is on. With an old `desktop.json`, All, Needs you only and Off carry over.
- [ ] Close or minimise the window, start a turn that needs an approval: a notification says **Needs you**, the thread and what it wants to run, and the taskbar button flashes (Windows, X11). A click opens the window on that thread, in the chat view (also from Observability).
- [ ] A finished or failed turn on a top-level thread notifies as its switch says; sub-threads do not. Several events within 5 s give one notification with a count.
- [ ] **All accounts** in the Usage card opens **Limits** in Observability: each harness with its bars; selecting one shows its curve and threads.
- [ ] A limit that stops a thread gives **Limit reached** only, not a failed turn as well; **Goes on again** when the server resumes it.
- [ ] With the window focused, the open thread stays silent and others notify; with **Never**, nothing appears.

### 9. Code tools (a git repo in Rust, Go, TypeScript or Python)

- [ ] **Files**: a source file opens highlighted; type in it and press Ctrl+S, and it is on disk. With the language server installed (e.g. `gopls`) an unplugged icon says that errors and hints are off; after a click on it a spinner shows beside the wrap button while it checks; squiggles and the problems strip appear for an error; hover shows the type. Without it: an unplugged icon there, with the reason on hover.
- [ ] Each file opens in its own tab. A tab closes by its x or a middle-click, keeps its place in the file, and is still there after a visit to another thread. Two files of the same name show their folders.
- [ ] Click a problem row: the cursor jumps to it.
- [ ] Type in **Find a file**: the files that fit, with their folders. Enter opens the first, Esc brings the tree back.
- [ ] A Markdown file opens as a page: its links lead to files, lines and headings, project pictures show, and a picture from the web is a link until it is clicked. The eye button shows the source, also for the next Markdown file. The wrap button works in Files and in both Diff views.
- [ ] **Outline** (list icon above the Files tree): the file's definitions, nested; a click jumps to the line.
- [ ] **Files** tab, list **Names**: files ranked with importance bars; expand one, click a definition → the file opens beside it at that line with its folders expanded.
- [ ] Type in **Find a symbol**: results by name with path:line; clear it to return to the map.
- [ ] After an agent turn that edits code, the map refreshes.
- [ ] Ask an agent "use code_map, then lsp_diagnostics on a file you change": both tools run without an approval.

### 10. Tools, the chat's panel, Automations

- [ ] "+" lists Changes, Files, Terminal, Sub-threads, Scratchpad, Preview and Git; the selected tab has an x, middle-click closes any. Drag a tab to an edge, below the chat and out of the window. Maximise makes the tools take the chat's place.
- [ ] Ask an agent for "the terminal below the chat": it moves, one line says so, and **Undo** takes it back.
- [ ] The speech bubble (Ctrl+Shift+S) shows the chat's panel: **Threads**, **Context**, **Plan**, **Automations**, **Changes** and, folded, **Usage** and **Details** (with the agent's access and "Continue when a sub-thread finishes"). A card with nothing to show is absent. In a wide window it stands in the chat's margin, else among the tools.
- [ ] Ask an agent for a widget, and for one with a script that uses a website: Bunshn asks once. **Settings > Allowed** lists the right; the x stops the script.
- [ ] Ask Claude for a job with many steps: one line for the script opens to every step, and each step asks as usual.
- [ ] **Automations** (navigation, Ctrl+Shift+A): a sentence fills in the form and nothing is made before **Create**; settling a thread with an automation in it shows the line, and **Undo** brings both back. **New automation** with a name, a prompt and each trigger (Every N minutes, at least 5; Daily at HH:MM; When a sub-thread finishes a turn; When a sub-thread needs approval) and target (this thread, a new sub-thread, a new thread). The row shows Next / Last times; **Run now** runs it; Delete removes it.
- [ ] With access set to Its own sub-threads, ask the agent to "start a sub-thread that lists the files here and wait for it": the sub-thread appears in the Sub-threads tool and the parent continues with its report. A runaway loop stops after 25 automatic turns.
- [ ] Restart the server while the agent waits on a sub-thread: the agent's Bunshn tools reconnect and keep working.

### 11. Global orchestrator

- [ ] Settings › Chats › **Global orchestrator thread** on: one thread with no project is pinned above every sidebar group.
- [ ] Ask it to "list my projects, then start a thread in <project> that prints the git log": it uses `list_projects` and `spawn_thread`; the child runs in that project's main checkout.
- [ ] It cannot be archived or deleted. Turning the setting off unpins it; its children stand on their own.

### 12. Observability

- [ ] The sidebar's **Observability** row, Ctrl+Shift+O or the palette replaces the chat and tools; the same key goes back.
- [ ] **Timeline**: a lane per thread with turn bars, approval waits in red, beads sized by **Cost / Tokens / Time**, spawn and report curves, a "now" line. Hover shows a card; clicking a bead picks that turn.
- [ ] Ctrl+wheel zooms about the pointer; drag or Shift+wheel pans; drag across the activity strip picks a window; double-click it or **Fit** resets.
- [ ] **Breakdown** (project › thread › child blocks) and **Workload** (agents working at once above the line, waiting on you below) follow the chosen measure.
- [ ] One thread: **Events** (filter, Longest first, an event's input and output, **In the chat**) and **Figures**; **With sub-threads** adds theirs. A turn's button in the chat opens that turn.
- [ ] With nothing running it does not redraw (CPU near 0 in Task Manager).

### 13. Chat content

- [ ] A ```` ```mermaid ```` fence in a reply renders as a diagram (a ```` ```plantuml ```` one stays code); a broken one shows the error and the source. Maximise (or click) opens the viewer: zoom, 1:1, drag, copy source, Esc closes.
- [ ] A click on a picture in a reply, on one you sent and on one in a Markdown file shows it large: wheel, drag, double-click, `+`/`-`/`0`. Esc closes it and does not answer a waiting approval.
- [ ] A ```` ```svg ```` fence renders as an image. A ```` ```html ```` fence renders as a snapshot; its **Interactive** button opens the **Preview** tool with a live page (inline scripts run, the network stays off). Opening settings or the palette hides the Preview page and closing them shows it again.
- [ ] Run a development server with `run_command` or an action: **Preview** ("+") offers its address. It opens; a link to another site opens the browser; the camera and **Add to message** put a picture and an error in the message box, and × takes each out. Security (Windows, opens WebView2): `cargo test -p bunshn-desktop -- --ignored the_users_app a_way_out`.
- [ ] A linked image in a reply shows a preview; several show as a gallery.
- [ ] **Long threads**: a thread with more than 200 messages opens on the newest ones. Scrolling to the top (the first wheel there is enough) or **Load earlier messages** loads older ones, and the row you were reading stays in place. New output follows only while you are at the bottom.

### Play on shell blocks

- [ ] A reply with `bash`, `powershell`, `console` and `rust` blocks: all but `rust` get a play button, none while the reply streams. A press opens a tab with the output, and the button says done or failed (code). Stop works, and typing into a `read`.
- [ ] A block with a zero-width or bidirectional character, or `<name>`, asks first and shows it. The phone asks before every run.

### 14. Dictation (Windows and Linux)

- [ ] The composer mic button, or Ctrl+Shift+Space, starts recording. The first time it downloads the model (~680 MiB) to `<data>/models`; interrupting and pressing again resumes the download. A corrupt download is deleted with a message.
- [ ] Press again: the text is inserted at the cursor (7 s of speech in about 1–2 s).
- [ ] Settings › Voice › **Tidy dictation**: Off inserts the raw text; Clean up, Agent prompt, Concise and Custom rewrite it with the chosen harness. If the rewrite fails the raw text is inserted. Pressing the button during the rewrite inserts it at once.
- [ ] From the first press until the text is in, the sidebar's other threads and New thread are dimmed, and a click on one says "Finish dictating to change thread".

---

## Part 2 · Review guide

### What changed, by area

| Area | Files | Summary |
|---|---|---|
| Providers | `bunshn-server/src/{codex,grok,acp_adapter,opencode}.rs`, `docs/agents/providers/*` | Codex app-server (one process, per-turn policy), Grok Build over ACP with vendor extensions, agent (mode) listing, live model lists, context usage, kill after an ignored cancel. |
| Remote (M5) | `bunshn-client/src/lib.rs`, `bunshn-server/src/{stdio,identity,main}.rs`, `bunshn-desktop/src/{env,net,remote}.rs` | Stream-agnostic client, certificate probe, `--stdio` proxy, `pair`, one connection per environment, request routing, add/remove UI, onboarding. |
| Terminal (M6) | `bunshn-server/src/terminal.rs`, `bunshn-desktop/src/terminal.rs` | portable-pty shell per thread, offset-tagged output and scrollback; alacritty_terminal grid rendered as text runs; selection, mouse reporting, resize. |
| Harness detection | `bunshn-server/src/harness.rs`, `prefs.rs`, `composer.rs` | `ListHarnesses` from each server. |
| Desktop UX | `chrome.rs`, `shell.rs`, `sidebar.rs`, `composer.rs`, `diff.rs`, `prefs.rs`, `timeline.rs` | Frameless window, settings pages (all built), split diff, sidebar naming, plan card kept in place in history (`Timeline.plan_after_message_id`), no idle redraws. |
| Since (0.1.3–0.1.8) | `bunshn-server/src/{mcp,automation,lsp,code,polish}.rs`, `bunshn-desktop/src/{diagram,html,preview,files,codemap,zoom}.rs` | Agent tools and automations, orchestrator, archive/settle, diagrams and HTML previews, dictation polish, syntax highlighting, language servers, tree-sitter code index, fonts and zoom (patched `gpui-pre-windows`, `gpui-pre-linux` and `gpui-pre-macos` in `vendor/`). |
| Since 0.3.0 | `bunshn-server/src/{automation,store,workspace,claude,codex}.rs`, `bunshn-protocol/tests/golden.rs`, `bunshn-desktop/src/{timeline,delete,notify,modelpick,cards}.rs` | Protocol v3, prompt queue, agent questions, reasoning stream, delete thread / remove project, child worktrees, PR state polling, tray notifications, paged and virtualised chat timeline. |

### Where the risk is (look here hardest)

1. **Pairing security** (`remote.rs` `AddEnvView`, `bunshn-client` `probe`/`SeenCert`). The token must never be sent before the user trusts the certificate; `SeenCert` accepts any certificate but still checks the handshake signature. Tokens are stored in `desktop.json` (owner-only on Unix; on Windows it relies on the profile folder's ACL).
2. **`--stdio` proxy** (`bunshn-server/src/stdio.rs`). It replaces the hello token with the server's own, i.e. anyone who can run `bunshn-server --stdio` as that user gets full access. That is intended (SSH did the auth) but worth a second opinion. It also starts an in-process server when none answers within 3 s.
3. **Request routing** (`main.rs` `route`, `Request::thread_id()`). A request routed to the wrong environment acts on the wrong machine. `AnswerApproval` and `AnswerQuestion` have no thread id and go to the *current* environment; check that an approval card can only be answered while its thread is selected.
4. **Terminal** (`terminal.rs` both sides). Shell lifetime (waiter thread, ConPTY close ordering), the 256 KiB scrollback and 16 KiB chunks, input written on a blocking thread, the re-attach-on-gap path. Keys: app shortcuts win over the terminal except Ctrl+N/P/B/K.
5. **Codex adapter**: never run against the real service in this period (no subscription); the sandbox issue in `docs/agents/providers/codex.md` is open.
6. **Append-only protocol**: new variants and fields must be appended, never inserted mid-enum. `crates/bunshn-protocol/tests/golden.rs` encodes a sample of every variant against `tests/golden.txt`; review any diff after `BUNSHN_UPDATE_GOLDEN=1`. Version 3 was a deliberate bump (the desktop needs `GetTimelinePage`): a mismatch must fail fast with "Server speaks protocol X, this app Y".
7. **Concurrency in the desktop**: per-environment network loops end when their command channel closes (environment removed); confirm no task leaks and no events from a removed environment are applied.
8. **Language servers run workspace code** (`lsp.rs`): rust-analyzer runs build scripts and proc macros, and gopls runs `go list`, so they start in a project only after the user's yes: a click in Files, or the card when an agent calls an `lsp_*` tool. In a thread with full access they start unasked.
9. **Workspace escapes** (`files.rs` `resolve`, used by Files, LSP and the code index): `..`, absolute paths, `.git` and symlinks out of the workspace must be refused for every request that takes a path.
10. **HTML previews** (`html.rs`, `preview.rs`): CSP, scripts off in snapshots, navigation refused; the live preview turns inline scripts on but keeps the network off. On Linux (`browser.rs`) the picture comes from an installed browser and the page opens in the default one; check both against a real browser with `pages_cannot_reach_the_network` (ignored).
11. **Delete and remove** (`store.rs` `doom_thread`/`doom_project`/`delete_rows`, `lib.rs` `Core::delete`): must refuse busy subtrees, default threads and the orchestrator, never touch the project folder or branches outside `bunshn/`, and leave no turn, child or new thread starting in a doomed thread. Old `events` rows keep deleted text until they are pruned.
12. **Prompt queue** (`automation.rs`, `store.rs`): order, the hold after a failed turn (persisted in `queue_hold`), and that automation prompts still run past held user prompts.

### Known gaps (not bugs)

- Thread nesting: only the first cut is built (`docs/agents/thread-nesting-options.md`).
- No SSH host-key prompt; no per-environment harness *enable* switches; one terminal per thread; no right-button mouse reports.
- Language servers are found on `PATH` only; none is installed by Bunshn. Dictation is not available on macOS.
- OpenCode over HTTP shows no plan card (it has no todo event). Question cards are not yet checked against real Claude.
- The screenshot test runs on Windows only and its references are machine-specific (1600×1000 at 150% here).

---

## Part 3 · Resource use

Release builds (`cargo build --release`), Windows 11, i7-13700H (20 threads), 16 GB, at
2200×1300 with 150% scaling. Measured on 2026-12-02 with a PowerShell sampler: working set
(WS), private bytes, and CPU averaged over 15–20 s as a percentage of one core. The desktop
was connected to two servers (Local and a second "devbox" server on the same machine) with
three projects. Agent processes (claude, opencode, …) are the harnesses' own and are not
counted.

| State | bunshn-desktop WS / private | bunshn-desktop CPU | bunshn-server WS / private | bunshn-server CPU |
|---|---|---|---|---|
| Server alone, no client | – | – | 13.7 / 3.5 MB | 0% |
| Idle, connected to 2 servers | 103 / 82 MB | 0.6% | 11.5 / 5.9 MB (each ~12) | 0% |
| Terminal drawer open, idle | 104 / 86 MB | 1.5% | 11.5 / 5.9 MB | 0% |
| Terminal printing ~8,400 lines/s | 124 / 103 MB | 11% (was 124%) | 23 / 5.7 MB | 15% (was 47%) |
| After an agent turn, terminal open | 119 / 101 MB | 0.7% | 12.7 / 6.4 MB | 0.1% |

Binary sizes: `bunshn-desktop.exe` 38 MB, `bunshn-server.exe` 7.7 MB.

Found and fixed while measuring (commit "Desktop: stop redrawing every frame while idle"):
the sidebar's Working chip always held an animated spinner, which redraws the window every
frame. Before the fix the desktop idled at 0.5% with the terminal closed but **72% of a
core with the terminal drawer open** (each frame re-laid out the terminal grid); after it,
1.5%. Idle redraws went from ~77 per second to none.

Terminal floods, three fixes (124% → 54% → 11% of a core on the desktop):

1. Redraws caused by output are spaced at least 33 ms apart (desktop `terminal.rs`
   `term_redraw`; the first chunk after a quiet spell draws at once), and output for a hidden
   terminal redraws nothing.
2. ConPTY hands over output about one line at a time, so a flood was ~10,000 events a second
   of ~48 bytes. Measured with redraws off, parsing took 1% and applying 4%; the rest was
   per-event overhead (QUIC frames, waking the UI thread). The server now gathers reads that
   follow each other within 2 ms (at most 8 ms, up to 16 KiB) into one event (server
   `terminal.rs` `gather`): ~120 events a second. A keystroke's echo waits at most 2 ms.
3. The desktop applies every queued network event in one UI-thread pass (`main.rs`).

Profiling showed no single panel dominates a frame (sidebar, timeline, details and the
terminal grid each cost a few percent), so splitting the terminal into its own cached view is
not worth it now. The
desktop's ~100 MB is mostly GPUI (GPU buffers, glyph atlases, fonts); the timeline, sidebar
and terminal state are small by comparison.

### 2026-12-03: after syntax highlighting, language servers and the code index

Same machine and method, one server, a clone of this repo (111 indexed files) as the project.

| State | bunshn-desktop WS / private | bunshn-desktop CPU | bunshn-server WS / private | bunshn-server CPU |
|---|---|---|---|---|
| Server alone | – | – | 12.7 / 3.6 MB | 0% |
| Idle, Context tab | 104 / 86 MB | 1.8% | 15.1 / 4.0 MB | 0% |
| Files tab, by name (then the Code tab; map built) | 107 / 89 MB | 1.7% | 28.3 / 16.0 MB | 0% |
| Files: 36 KB file highlighted + outline | 128 / 108 MB | 2.0% | 27.9 / 15.0 MB | 0.2% |
| Scrolling that file (wheel 20/s) | 129 / 110 MB | 12% | 27.9 / 15.0 MB | 0% |

- Idle CPU is not a regression: the 12-02 build (99e2089), measured the same day, idled at
  1.8–3.4% too. The 0.6% above came from a quieter machine.
- Desktop +20 MB private once a file is highlighted (syntect's syntax set, loaded on first use
  and shared with chat code blocks).
- Server: the index holds ~3 MB for this repo (59k references, 3.3k definitions); the rest of
  the +11 MB is heap left committed after parsing, which grows with parse threads (1 thread
  +8 MB, 16 threads +17.5 MB), so parsing uses 4 (`code.rs` `PARSE_THREADS`; cold parse 0.6 s).
- Every code request used to re-run `git ls-files -co`, 0.45 s here because of 5,000 untracked
  files; the listing is now reused for 10 s (`LIST_TTL`), so a search keystroke costs 13 ms.
  Queries compile per language on first use (all nine took 200 ms).
- Language servers run as their own processes (not counted); at most 4, closed after 10 min idle.
- Binary sizes: `bunshn-desktop.exe` 63 MB (was 38), `bunshn-server.exe` 21 MB (was 7.7; the
  tree-sitter grammars). Only touched pages are resident.

To repeat: start release builds, then `scratchpad/measure.ps1`-style sampling
(`Get-Process bunshn-server, bunshn-desktop` → `WorkingSet64`, `PrivateMemorySize64`,
`TotalProcessorTime` deltas).

### 2026-12-21: text to speech at the longest request

Release build, the server in the `real_speech` integration test process, `Speak` of 2,000
characters of prose in `bf_emma` (2,108 sounds, the cap is 3,000): peak working set
**1,012 MB**, peak private 1,020 MB, 29 s for 112 s of speech (2.68 M samples, a 4.6 MB
frame). The model is dropped after 5 min idle. 2,000 digits (9,999 sounds) are refused in
under 1 ms, before any model work.

### 2026-12-27: reading a reply aloud in the app

Release build, a reply of four short paragraphs, the output muted. First sound **2.3 s** after the
press, loading the model included. While the next part is made the server uses about two cores;
in between, and paused, nothing (app and server 0.00 s in 5 s; 0.00 and 0.00 s in 5 s when idle).
Playing: app 0.03 s of CPU in 5 s. Working set: server 15 MB before, 363 MB after the first parts;
app 102 → 107 MB. An unoptimised build takes 8.6 s to the first sound.

### 2026-12-28: read aloud sentence by sentence

Release `bunshn-speak`, `bf_emma`, one process for each row, Ryzen 7 9800X3D that was also
running builds: the best of several runs, so compare rows loosely. "First sound" is loading the
model and dictionaries plus the first request, in a process that had spoken one word.

| Request | First sound, model not loaded / loaded | Speech per second of work | Peak working set |
|---|---|---|---|
| before: 2 short sentences (82 characters) | 1.9 s / 1.0 s | 5.3 s | 542 MB |
| before: 2,000 characters in one | 22 s / 21 s | 5.3 s | 1,003 MB |
| now: first sentence of those (96 characters) | about 2.1 s / 1.3 s | about 4 s | 542 MB |
| now: a first sentence of 19 characters | 1.4 s / 0.5 s | about 3.8 s | 542 MB |
| now: 2,000 characters in one | (clients no longer send it) 33 s for all | 3.7 s | 542 MB |

542 MB is reached while the model loads; speaking stays below it now, whatever the length.
Splitting costs speed: each sentence is padded and paced by itself, so the same 2,000 characters
are 119 s of speech (112 s before) after the silence between sentences is trimmed (131 s
untrimmed), and one long request takes about a third longer in all.

Half precision (fp16) was tried and left out: loaded as `DType::F16`, the first request fails
(`dtype mismatch in cat, lhs: F16, rhs: F32`), and the convolution, LSTM and normalisation
kernels are written for f32. Using it needs those ported or the weights widened on every use,
and this CPU has no fp16 arithmetic (AVX512-FP16), so it would not be faster.
