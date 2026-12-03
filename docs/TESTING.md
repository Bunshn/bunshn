# Testing Tern by hand, and a brief for the review

Part 1 is a script for the owner: real machines, real harnesses, real git. Part 2 is a
brief for the Fable review: what changed, where the risk is, what to look at hard.
Resource figures are in Part 3.

Automated checks (run first; all must pass):

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace            # unit + QUIC integration tests with fake harnesses
```

Screenshot test (Windows, needs an unlocked desktop session; it takes over the keyboard for
~30 s): `cargo test -p tern-desktop --test screens -- --ignored`. It seeds a server with the
fake Claude, opens chat, diff, terminal, palette, settings and Latte in the real desktop, and
compares each with `crates/tern-desktop/tests/screens/*.png` (fails above 0.2% differing
pixels; `target/screens/out` gets `*.actual.png` and `*.diff.png`). References depend on
fonts and display scaling: after a deliberate UI change, or on another machine, regenerate
them with `TERN_UPDATE_SCREENS=1` and review the new images before committing.

Real-harness smokes (cost money, need logins): `cargo test -p tern-server --test integration -- --ignored real_claude real_opencode real_grok` (and `real_codex` once a Codex subscription is back).

---

## Part 1 · Hands-on script

Tick each step; note anything odd with the time, so it can be found in the logs
(`tern-server` logs to stderr).

### 0. Setup

- [ ] Build release: `cargo build --release -p tern-server -p tern-desktop`.
- [ ] On this computer: `tern-server` (leave running), then `tern-desktop`.
- [ ] First run with no projects shows **Connect to an environment**; once the server is up it moves to **Add a project**.

### 1. Each harness (one short task per harness, in a scratch git repo)

For each of Claude Code, OpenCode, Codex (when subscribed) and Grok Build:

- [ ] Settings › Providers shows the harness as installed, with a version, under **Local**.
- [ ] New thread (Ctrl+N), pick the harness and a cheap model, ask: "Create hello.txt containing hi, then run `git status`".
- [ ] Text streams; the tool rows appear; an **approval card** appears for the write/command in Default mode; Enter allows, Esc denies.
- [ ] **Stop** mid-turn ends the turn within ~5 s, even if the harness ignores it.
- [ ] The details panel shows tokens, cost and (except Grok) the **context bar**.
- [ ] Restart the server mid-thread; the desktop reconnects within ~10 s and the next prompt **resumes** the same conversation.
- [ ] Switch harness mid-thread from the composer: a "Switched to …" note, and the next turn runs on the new harness.
- [ ] OpenCode / Grok: the **Agent** select lists the harness's agents and switching works.

### 2. Changes, diff and rewind

- [ ] After a turn that edits files: "Changed N files · View diff" under it; the diff panel (Ctrl+Shift+G) shows the files.
- [ ] Toggle **unified / split** in the diff header; line numbers on both sides; the choice is remembered.
- [ ] Revert one file from the diff; the file on disk returns to its pre-turn state.
- [ ] **Rewind** to an earlier turn (confirm dialog); files return; later turns show "Reverted".
- [ ] "Edit from here" on a user message: rewinds and puts the prompt back in the composer.

### 3. Worktrees, commit, push, PR (use a throwaway GitHub repo)

- [ ] New thread with **New worktree** (pick a base branch) → the first prompt runs in `<data>/worktrees/...` on branch `tern/<slug>`.
- [ ] Header git menu: **Commit…** with Generate, choose files, Commit & push.
- [ ] **Create pull request…**: with `gh` logged in a PR is opened; without `gh`, the GitHub API with your git credentials; without either, a compare link opens.
- [ ] **Remove worktree…** (with Delete branch): the thread returns to the main checkout with a note.

### 4. Terminal

- [ ] Ctrl+J (or the header button) opens the drawer in the thread's workspace (worktree if it has one).
- [ ] Run `git log`, a long `ls`, arrow-up history, Ctrl+C on a running command, Ctrl+L.
- [ ] Ctrl+N / Ctrl+P / Ctrl+B / Ctrl+K reach the shell while the terminal has focus.
- [ ] Drag to select, Ctrl+Shift+C copies (paste elsewhere); Ctrl+C with a selection copies, without one interrupts.
- [ ] `less` a long file: the wheel scrolls it; `vim` with `:set mouse=a`: clicks move the cursor.
- [ ] Drag the drawer's top edge; restart the desktop: the height is kept and the shell's **scrollback is replayed**.
- [ ] Two threads: each has its own shell.

### 5. A second machine over the network (QUIC)

On machine B:

- [ ] `tern-server --addr 0.0.0.0:7878` (allow it through the firewall, UDP 7878).
- [ ] `tern-server pair` → note address, token, certificate.

On this machine:

- [ ] Settings › Environments › **Add environment** › Server: address `B-name:7878`, token → **Pair** shows a certificate; compare with B's `pair` output → **Trust and add**.
- [ ] A wrong token says "the server rejected the pairing token"; a wrong address says no server answered.
- [ ] B's projects appear under its name (sidebar **Group: Environment**); add a project on B from the composer's host select.
- [ ] Run a turn and open a terminal on B; both run on B (check `hostname` in the terminal).
- [ ] Settings › Providers shows B's harnesses separately.
- [ ] Pull B's network cable / stop its server: its dot turns red within ~10 s and the status bar says "1 other environment offline"; reconnects by itself.
- [ ] Settings › Environments › remove B (confirm); its projects leave the sidebar.

### 6. An SSH host

Needs key or agent sign-in, and the host already in `known_hosts` (`ssh host` once by hand). `tern-server` must be on the host's PATH, or give its full path as the remote command.

- [ ] Add environment › **SSH host**: `user@host` (or a Host from `~/.ssh/config`, offered as chips) → **Test connection** shows "Connected over SSH · tern-server x.y · N projects" → **Add**.
- [ ] A host that rejects the key shows ssh's own message (e.g. "Permission denied (publickey)").
- [ ] Projects, turns, terminal and git all work on the host.
- [ ] Kill the ssh connection (e.g. drop Wi-Fi briefly): it reconnects; if no tern-server was running on the host, the one started for the session went away with it, so threads resume their sessions on the next prompt.

### 7. Settings

- [ ] Appearance: Latte / Mocha / System, font size, reduce motion, density.
- [ ] Sidebar grouping in the sidebar and in Settings stay in step.
- [ ] Advanced: versions per environment, Open data folder, **Reset desktop settings** keeps paired environments.
- [ ] Appearance: UI, code, diagram and chat fonts; chat width; Ctrl+`+` / `-` / `0` zoom the whole window and the zoom is kept.
- [ ] Syntax theme: each theme recolours chat code blocks and the Files viewer; "Match palette" follows Latte/Mocha.

### 8. Threads: settle, archive, children

- [ ] Hover tick settles a finished thread (chip **Settled**); a new prompt reopens it.
- [ ] Archive a thread (hover button or palette); the header toggle shows archived threads muted; restore works.
- [ ] Palette **New child thread** and **Fork from here** on a user message: the child appears nested and reports back when done.

### 9. Code tools (a git repo in Rust, Go, TypeScript or Python)

- [ ] **Files**: a source file opens highlighted. With the language server installed (e.g. `gopls`) the toolbar says "Checking…" then a count; squiggles and the problems strip appear for an error; hover shows the type. Without it: "No language server" with the reason on hover.
- [ ] Click a problem row: the cursor jumps to it.
- [ ] **Outline** (list icon in the Files toolbar): the file's definitions, nested; a click jumps to the line.
- [ ] **Code** tab ("+" › Code): files ranked with importance bars; expand one, click a definition → Files opens at that line with its folders expanded.
- [ ] Type in **Find a symbol**: results by name with path:line; clear it to return to the map.
- [ ] After an agent turn that edits code, the map refreshes.
- [ ] Ask an agent "use code_map, then lsp_diagnostics on a file you change": both tools run without an approval.

---

## Part 2 · Brief for the Fable review

Scope: commits from `cab7e27` (M2 Codex/Grok) to `HEAD`, about 25 commits. Earlier
milestones (M0, M1, M3, M4 server) were reviewed with their own milestones.

### What changed, by area

| Area | Files | Summary |
|---|---|---|
| Providers | `tern-server/src/{codex,grok,acp_adapter,opencode}.rs`, `docs/providers/*` | Codex app-server (one process, per-turn policy), Grok Build over ACP with vendor extensions, agent (mode) listing, live model lists, context usage, kill after an ignored cancel. |
| Remote (M5) | `tern-client/src/lib.rs`, `tern-server/src/{stdio,identity,main}.rs`, `tern-desktop/src/{env,net,remote}.rs` | Stream-agnostic client, certificate probe, `--stdio` proxy, `pair`, one connection per environment, request routing, add/remove UI, onboarding. |
| Terminal (M6) | `tern-server/src/terminal.rs`, `tern-desktop/src/terminal.rs` | portable-pty shell per thread, offset-tagged output and scrollback; alacritty_terminal grid rendered as text runs; selection, mouse reporting, resize. |
| Harness detection | `tern-server/src/harness.rs`, `prefs.rs`, `composer.rs` | `ListHarnesses` from each server. |
| Desktop UX | `chrome.rs`, `shell.rs`, `sidebar.rs`, `composer.rs`, `diff.rs`, `prefs.rs`, `timeline.rs` | Frameless window, settings pages (all built), split diff, sidebar naming, plan card kept in place in history (`Timeline.plan_after_message_id`), no idle redraws. |
| Since (0.1.3–0.1.8) | `tern-server/src/{mcp,automation,lsp,code,polish}.rs`, `tern-desktop/src/{diagram,html,preview,files,codemap,zoom}.rs` | Agent tools and automations, orchestrator, archive/settle, diagrams and HTML previews, dictation polish, syntax highlighting, language servers, tree-sitter code index, fonts and zoom (patched `gpui-pre-windows` in `vendor/`). |

### Where the risk is (look here hardest)

1. **Pairing security** (`remote.rs` `AddEnvView`, `tern-client` `probe`/`SeenCert`). The token must never be sent before the user trusts the certificate; `SeenCert` accepts any certificate but still checks the handshake signature. Tokens are stored in `desktop.json` (owner-only on Unix; on Windows it relies on the profile folder's ACL).
2. **`--stdio` proxy** (`tern-server/src/stdio.rs`). It replaces the hello token with the server's own, i.e. anyone who can run `tern-server --stdio` as that user gets full access. That is intended (SSH did the auth) but worth a second opinion. It also starts an in-process server when none answers within 3 s.
3. **Request routing** (`main.rs` `route`, `Request::thread_id()`). A request routed to the wrong environment acts on the wrong machine. `AnswerApproval` has no thread id and goes to the *current* environment; check that an approval card can only be answered while its thread is selected.
4. **Terminal** (`terminal.rs` both sides). Shell lifetime (waiter thread, ConPTY close ordering), the 256 KiB scrollback and 16 KiB chunks, input written on a blocking thread, the re-attach-on-gap path. Keys: app shortcuts win over the terminal except Ctrl+N/P/B/K.
5. **Codex adapter**: never run against the real service in this period (no subscription); the sandbox issue in `docs/providers/codex.md` is open.
6. **Append-only protocol**: new variants and fields (`HarnessInfo`, terminal requests, `Usage.context_*`, `Thread.agent`) were appended; confirm none were inserted mid-enum.
7. **Concurrency in the desktop**: per-environment network loops end when their command channel closes (environment removed); confirm no task leaks and no events from a removed environment are applied.
8. **Language servers run workspace code** (`lsp.rs`): rust-analyzer runs build scripts and proc macros, and gopls runs `go list`, as soon as a file is viewed or an agent calls an `lsp_*` tool. That is normal for an editor, but viewing a file from an untrusted repo now has that effect too.
9. **Workspace escapes** (`files.rs` `resolve`, used by Files, LSP and the code index): `..`, absolute paths, `.git` and symlinks out of the workspace must be refused for every request that takes a path.
10. **HTML previews** (`html.rs`, `preview.rs`): CSP, scripts off in snapshots, navigation refused; the live preview turns inline scripts on but keeps the network off.

### Known gaps (not bugs)

- Thread nesting (DCHALK-20) awaits a decision: `docs/thread-nesting-options.md`.
- No SSH host-key prompt; no per-environment harness *enable* switches; one terminal per thread; no right-button mouse reports.
- Language servers are found on `PATH` only; none is installed by Tern. Mic capture is Windows-only; zoom works on Windows only.
- The screenshot test runs on Windows only and its references are machine-specific (1600×1000 at 150% here).

---

## Part 3 · Resource use

Release builds (`cargo build --release`), Windows 11, i7-13700H (20 threads), 16 GB, at
2200×1300 with 150% scaling. Measured on 2026-12-02 with a PowerShell sampler: working set
(WS), private bytes, and CPU averaged over 15–20 s as a percentage of one core. The desktop
was connected to two servers (Local and a second "devbox" server on the same machine) with
three projects. Agent processes (claude, opencode, …) are the harnesses' own and are not
counted.

| State | tern-desktop WS / private | tern-desktop CPU | tern-server WS / private | tern-server CPU |
|---|---|---|---|---|
| Server alone, no client | – | – | 13.7 / 3.5 MB | 0% |
| Idle, connected to 2 servers | 103 / 82 MB | 0.6% | 11.5 / 5.9 MB (each ~12) | 0% |
| Terminal drawer open, idle | 104 / 86 MB | 1.5% | 11.5 / 5.9 MB | 0% |
| Terminal printing ~8,400 lines/s | 124 / 103 MB | 11% (was 124%) | 23 / 5.7 MB | 15% (was 47%) |
| After an agent turn, terminal open | 119 / 101 MB | 0.7% | 12.7 / 6.4 MB | 0.1% |

Binary sizes: `tern-desktop.exe` 38 MB, `tern-server.exe` 7.7 MB.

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

| State | tern-desktop WS / private | tern-desktop CPU | tern-server WS / private | tern-server CPU |
|---|---|---|---|---|
| Server alone | – | – | 12.7 / 3.6 MB | 0% |
| Idle, Context tab | 104 / 86 MB | 1.8% | 15.1 / 4.0 MB | 0% |
| Code tab (map built) | 107 / 89 MB | 1.7% | 28.3 / 16.0 MB | 0% |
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
- Binary sizes: `tern-desktop.exe` 63 MB (was 38), `tern-server.exe` 21 MB (was 7.7; the
  tree-sitter grammars). Only touched pages are resident.

To repeat: start release builds, then `scratchpad/measure.ps1`-style sampling
(`Get-Process tern-server, tern-desktop` → `WorkingSet64`, `PrivateMemorySize64`,
`TotalProcessorTime` deltas).
