# Bunshn user guide

How to use the Bunshn desktop app. For building and contributing, see [DEVELOPING.md](DEVELOPING.md).

## Contents

- [Install and run](#install-and-run)
- [The window](#the-window)
- [Computers](#computers)
- [Projects and threads](#projects-and-threads)
- [The composer](#the-composer)
- [Approvals and questions](#approvals-and-questions)
- [The chat](#the-chat)
- [Tools](#tools)
- [Diff, revert and rewind](#diff-revert-and-rewind)
- [Git: worktrees, commit, push, pull requests](#git-worktrees-commit-push-pull-requests)
- [Terminal](#terminal)
- [Automations](#automations)
- [Observability](#observability)
- [Notifications and tray](#notifications-and-tray)
- [Settings](#settings)
- [The phone app](#the-phone-app)
- [Keyboard shortcuts](#keyboard-shortcuts)
- [Platform support](#platform-support)

## Install and run

[Install Bunshn](../README.md#install), then start it.

Bunshn has two programs: `bunshn-desktop` (the window) and `bunshn-server` (runs the agents and
holds all state). Keep them in the same folder. You only start the desktop.

```mermaid
flowchart LR
  D[bunshn-desktop] --> Q{local server running?}
  Q -->|yes| C[connect]
  Q -->|no| S[start bunshn-server beside it, windowless] --> C
  C --> A[agents: claude, codex, opencode, grok, agy]
```

- If no local server is running, the desktop starts `bunshn-server --owned` from its own folder.
  That server stops when the desktop quits, and logs to `server.log` in the data folder.
- The machine that runs the server needs the agent CLIs you want (`claude`, `codex`, `opencode`,
  `grok`, `agy`) and `git` on `PATH`. Language servers are optional (diagnostics and hover).
- Data folder: `bunshn` inside your platform data folder (`%APPDATA%\bunshn` on Windows).
  Pass `--data-dir DIR` to use another one. Its server then listens on a free port, which it keeps
  if it can, so it can run beside the normal Bunshn on 7878.
- On Windows a second launch shows the window that is already running.

**First start.** A new install opens on the message box, in "No project". A line says which agents
are ready; one that is signed out has **Sign in** (on Windows) or **Copy sign-in command**. Type and
send; add a project when you need one. After an update from the earlier layout, one line says that
things have moved: **As before** puts the Terminal under the chat again and the chat's panel among
the tools, and **Undo** takes it back.

### macOS

There are only test builds for macOS so far, for Apple Silicon. The line in the
[README](../README.md#macos) installs the newest one. From the browser, macOS stops it once, as Bunshn
is not signed with an Apple certificate:

1. Download `bunshn-<version>-macos-aarch64.zip` of the newest test build from the
   [releases](https://github.com/Bunshn/bunshn/releases) and open it. In Finder, drag **Bunshn** to
   Applications **before you open it**: from Downloads it cannot update itself.
2. Open it. macOS says that it cannot verify the app. Choose **Done**, not Move to Trash.
3. Open **System Settings > Privacy & Security** and scroll down to **Security**.
4. Choose **Open Anyway**. The button is there for about an hour after step 2.
5. Confirm with your password.

- **Questions from macOS.** To macOS every version is a new app, so after an update it may ask again for
  what you had allowed: other computers on your network, projects in Documents, Desktop or Downloads,
  and the keychain. Agents run inside Bunshn, so it asks in Bunshn's name for them too. If something is
  switched on in System Settings and still does not work, switch it off and on.
- **Updates asked for from another device.** Such a question waits on the Mac's screen, and Bunshn may not
  reach other computers or stored keys until someone answers it.
- **The same protocol.** A test build for macOS comes some minutes after the others, and not at all if its
  build failed. When a build changes the protocol, the Mac connects to your phone and other computers
  again once it has that build too.
- **To remove it,** run the line with `--uninstall` in place of `--dev`, or delete `Bunshn.app` and
  `~/Library/Application Support/bunshn-app`. Your threads and settings stay in
  `~/Library/Application Support/bunshn`.

## The window

```
┌───────────────┬──────────────────────────────────┬─────────────────────────┐
│ New thread    │ Title · computer · project       │ Tool tabs +       ⤢ hide│
│ Search        ├──────────────────────────────────┼─────────────────────────┤
│ Observability │                                  │ Changes | Files |       │
│ Automations   │  Chat timeline        (chat's    │ Terminal | Sub-threads |│
│ threads       │                        panel)    │ Scratchpad | Preview    │
│               ├──────────────────────────────────┤ or another group below  │
│               │  Composer                        │                         │
│           + ⚙ ├──────────────────────────────────┤                         │
│               │  Tools below the chat, if any    │                         │
├───────────────┴──────────────────────────────────┴─────────────────────────┤
│ Status bar (only while something is wrong)                                 │
└────────────────────────────────────────────────────────────────────────────┘
```

- **Sidebar** (Ctrl+B, or the button at the window's top left, hides and shows it): rows for New
  thread, Search, [Observability](#observability) and [Automations](#automations), then the main
  threads; below them add project and settings. **Search** also shows how to group (Inbox, Projects,
  Computer or None), the filter chips (All, Working, Needs you, Idle, Settled) and show archived.
- **Inbox**, the grouping at the start: main and pinned threads on top, then **Needs you**,
  **Finished** and **Working**, and one line for **Settled**. A thread stays in the list until you
  settle it.
- **Tools** (Ctrl+Shift+D): in groups with tabs beside the chat, or below it ([more](#tools)). Drag
  an edge to resize.
- **The chat's panel** (Ctrl+Shift+S): cards about the open thread ([more](#the-chats-panel)).
- **In a narrow window** the sidebar goes first. Then you see the chat or the tools, and the switch
  at the top right changes between them; a dot says that there is something new on the other side.
- **Command palette** (Ctrl+K or Ctrl+P): threads, commands and projects, with fuzzy search.
- **Search in messages**: the palette and the sidebar's search also find what was said in any
  thread, its branch, PR and project, on every connected computer, archived threads too. Choose
  a line to open the thread at that message. Put a phrase in "quotes" to match it exactly.
- **Find in thread** (Ctrl+F): Enter and Shift+Enter go to the next and the previous match, also
  in messages that are not loaded yet.

## Computers

A computer here is a machine that runs a `bunshn-server`. Agents run on that machine, in its
folders. Add one with "Add computer…" in the composer's computer menu or the command palette, or
**Add computer** in Settings. Each has its own page in Settings, under **Computers** (your own is
**This computer**), where you also rename and remove the others. All of them are connected at once:
the sidebar lists the threads of every computer (group it by Computer to keep them apart), and
the composer's computer menu switches where a new thread starts. Each computer has an icon and a
colour, which its threads carry in the list and the open thread at the top; change them on its page
in Settings, and all your computers get the choice. A repository that is on
several of them shows once ([One project on several computers](#one-project-on-several-computers)).

| Kind | How it connects | What you need |
|---|---|---|
| This computer | Local QUIC, started for you | nothing |
| QUIC (paired) | Direct QUIC to `host:7878`, certificate pinned | On that machine: "Allow other devices" and its pairing link. Without a desktop: `bunshn-server --addr 0.0.0.0:7878`, then `bunshn-server pair` |
| SSH | `ssh <host> bunshn-server --stdio` | `bunshn-server` on that machine's `PATH`; SSH keys or an agent (no password prompts) |

**Sharing this computer.** Open Settings > This computer, or "Share this computer…" in the command
palette: turn on "Allow other devices", restart Bunshn, pick the address the others reach it on
and press "Show code". A phone scans it; on another computer, press "Copy link" and paste the link
in "Add computer…". A code works once, for 5 minutes. "Paired devices" lists every phone and
computer that has access; removing one closes its connections and
refuses it from then on. But a paired phone may open a terminal on this computer, and through one it
could have given itself access that outlasts its removal.

**Pairing by hand.** The link names the certificate, so there is nothing to compare. Without it,
`bunshn-server pair` prints the address, a pairing code and the certificate fingerprint. Enter the
address and code in Bunshn, then check that the certificate
Bunshn shows matches the printed one before you press "Trust and add".

**SSH.** Bunshn suggests hosts from `~/.ssh/config`. The remote command defaults to
`bunshn-server --stdio`; it uses the server already running there, or starts one.

Removing a computer (**Remove…** on its page) only removes its projects from the sidebar. Nothing on
that machine is deleted. A paired server needs a new code to come back. If a server no longer knows this computer,
add it again with a new link: it keeps its name and place.

## Projects and threads

A **project** is a name for work that belongs together, on one computer, mostly with a folder. A **thread** is one conversation with one agent
in that project, or in none.

- **Add project:** a folder browser that lists folders on the chosen machine (git repositories
  are marked). Works for other computers too.
- **A project without a folder:** **Without a folder…** in the same dialog, for work that is not
  about files, such as a trip or a course. It has threads and steering as any other. Each thread
  works in an empty folder of its own, which is deleted with it. Give the project a folder later
  with **Project folders…**: new threads start there, and the older ones may work in it too.
- **Several repositories in one project:** choose what suits you.
  - *One root folder:* check the repositories out side by side in one folder and add that folder.
    Agents start in the root and reach every repository in it.
  - *Folders anywhere:* add the repository where agents should start, then add the others with
    **Project folders…** (the project's menu, or the palette).
- **Manage projects:** right-click a project in the sidebar (grouped by Projects or Computer),
  or press **…** on it, to rename it, move it up or down, copy its path or remove it.
  Settings > Projects lists all of them with their settings. A new name does not touch the folder.
- **New thread** (Ctrl+N): opens a draft. The thread is created when you send the first prompt.
  Until then it has a row with a pencil in the sidebar, so you can come back to it; clear its
  text and the row goes.
- **No project:** the first choice in the project menu of a new thread, for a question, a plan or a
  lesson that belongs to no folder. The agent works in an empty folder of its own and shows you
  things on the [scratchpad](#scratchpad). When you start Bunshn for the first time, **Start
  without one** does the same.
- **Default thread:** each project has one, pinned at the top. Per project you can choose
  whether Ctrl+N opens the default thread or a fresh one (Settings > Projects).
- **Thread menu:** right-click a thread in the sidebar for everything you can do with it.
- **Rename:** double-click the title in the header, or "Rename…" in the thread's menu. A new thread is
  titled from the first line of its first prompt (up to 60 characters).

### One project on several computers

When two computers have a project with the same git remote (`origin`; the https and ssh forms
count as the same), the app shows them as one entry. Each computer keeps its own project, threads,
files and settings; only what you see is joined, and no computer gets a right it did not have.

- **Where it is:** the entry has one dot per computer: filled is on, hollow is off, amber means
  something is missing there (the folder, or a repository another computer has). Point at the entry
  for a card, or open its page under Settings > Projects: per computer each repository with its
  branch, and in words only what is not normal, such as commits not pushed or files not committed.
  "Not pushed" counts commits of any local branch that no known remote branch has; nothing is
  fetched. A folder that holds several repositories shows each of them.
- **Threads** of the entry carry their computer's icon, and it has one main thread per computer.
  Grouped by Computer, the computers stay apart.
- **New thread:** pick the computer in the message box's computer menu; the project and what you
  typed stay. The first choice is the computer you last sent something to for this project, else
  this one.
- **Automations:** the form has the computer too. It runs there, while that computer's Bunshn runs.
- **A computer that is off:** its projects stay listed, greyed, also after the app starts again;
  only names are kept, no thread titles or texts. It cannot be picked. Nothing moves to another
  computer by itself. A computer whose Bunshn is too old for this app says so on the card.
- **Link by hand:** right-click a project, or its main thread, and pick **Link to another
  computer…**. This is needed for folders that are not a git repository themselves, repositories
  without a remote, forks, ssh host aliases and two clones on one computer. **Unlink** in the same
  menu takes the entry apart for good. Both are also in Settings > Projects.
- **On all your devices:** the computers keep what you link and unlink, so say it once. Of two
  devices that say something at the same time, the later one holds. What you say of a computer
  that is off shows on this device at once and reaches that computer when this device meets it
  again; if something was said there meanwhile, that holds instead. Links made before are handed
  over once, when both computers are there; where devices kept different ones, an unlink beats a
  link. With a computer on an older Bunshn, and in an older app, links stay on the device.
  A link changes only what you see.
- **Also on …? Link:** shown at a project (in Inbox and None, at its main thread) that no remote could match, when exactly one project on
  another computer has the same name, or else holds one of its repositories. Nothing is linked until you press **Link**; the **x** says not
  to ask again.
- **Rename** renames it on every connected computer. **Settings > Projects** lists the entry once;
  pick a computer there for its folder and settings.

The phone app does not join projects yet.

### Sub-threads

```mermaid
flowchart TD
  P[Parent thread] -->|New sub-thread| C1[Sub-thread]
  P -->|Fork thread / Fork from here| F[Fork: starts with the parent's history]
  P -->|agent calls spawn_thread| C2[Sub-thread started by an agent]
  C1 -. report when its turn ends .-> P
```

- **New sub-thread** (palette): a draft under the current thread. It can use a new worktree,
  based on the parent's current commit.
- **Fork thread** (palette) or **Fork from here** (on a user message): a new thread seeded
  with the conversation so far.
- **Spawn:** agents can start, message, wait on and stop other threads through Bunshn's agent
  tools. What a thread's agent may reach is set on the **Details** card of the [chat's panel](#the-chats-panel): Off, Its
  sub-threads, and reads its project (default), Threads in this project (default for default
  threads) or All threads.
  With the default, an agent can also read the other threads of its project, but not write to them.
  The chat marks such a step “other thread”: the text goes to the agent as information, not as
  instructions.
- **A sub-thread that asks for more than its parent has** waits for your yes: a card shows its task
  and what goes beyond, such as a higher effort, an extra mode or a wider permission mode. Another
  harness or model asks too, unless you typed yourself that you want it ("use Opus for the
  review", in English) in that thread or one above it, or it is the project's default. Bunshn
  decides that, not the agent. No answer in 10 minutes is a no.
- **In the list** there are only main threads: those you start, and their forks. A row stands under the
  most urgent state of all that is below it, with the number of threads that need you. In a project
  with one main thread, and for the global orchestrator, the threads that it starts have rows of their
  own; the "+" of the main thread's Sub-threads tool lists them too, and what those start is under them
  there. Search and Ctrl+K find every thread.
- **In the chat** one line stands where sub-threads were started, with how many work, failed or need you; click
  it to open the Sub-threads tool. When all are done it opens to one line for each: the result in a
  sentence, and its document.
- **When a sub-thread asks** its main thread moves to Needs you, and you get a notification. A request
  for permission shows above the main chat's message box with its buttons; the oldest comes first, and
  once answered it is gone everywhere. The buttons are off for a second after it comes up, also from
  behind a page, a dialog or a picture. A question is
  one line, or one line with a count; **Open** leads to it in the Sub-threads tool. A request that
  is open in a panel shows only there, unless you scroll away from it. Nothing opens by itself. Ctrl+Shift+N goes through all that waits.
- **Panels:** the **Sub-threads** tool beside the chat has a tab for each open sub-thread, with its
  own panel ([more](#thread-panels)). "…" on a panel opens the sub-thread in full, and has what a
  right click in the thread list has, such as Rename, Settle and Merge.
- **In the thread list** a main thread shows the most urgent mark of itself and its sub-threads: a
  failed turn, a limit, a merge conflict, a goal that waits. A pencil: a message there is not sent yet.
- **What failed** is one line above the message box. It stays until you have read it in its own thread
  or close it; elsewhere it names the thread, and **Open** leads there.
- **Its message box** is the same as the open chat's: attach, `/`, `@`, `$`, harness, model,
  effort and mode, queue, steer, stop, voice and limits, all on the sub-thread; the open chat's
  box stays as it is. Where to run (machine, worktree and branch), the goal and the suggested
  prompt stay with the open chat. One box records your voice at a time: finish before closing it.
- **Helpers** are agents that Claude Code or Codex starts by itself. The row of one says what it
  does now; click it to read its steps and messages in a panel of its own, also after it has ended. You
  cannot write to a helper, and its view says **Read only**. Of a long one, only the latest steps are kept. With the other agents, the
  row opens in place with what the helper was asked and what it answered.

### Archive, settle, delete

| Action | Where | Effect | Not allowed on |
|---|---|---|---|
| Settle / Reopen | hover tick on a row, **Settle** under the last answer, `/settle`, palette | Marks the thread and its sub-threads as done (not forks of a main thread) and hides them from the sidebar; if one still works, or a sub-thread waits for you, Bunshn asks first and stops it; the Settled line and search show them. A new turn reopens it. Automations that work in the thread are deleted, with **Undo** on the computer. | default threads, the orchestrator |
| Pin / Unpin | the first icon of a thread's row (a pin on hover), the row's menu | Locks the thread at the top of the sidebar, oldest pin first. Activity does not move it. | |
| Archive / Restore | hover button on a row, palette | Hides the thread and its sub-threads (not forks of a main thread) from the sidebar. The sidebar's archive toggle shows them, muted. | busy threads, default threads, the orchestrator |
| Auto-archive | Settings > Chats | Archives settled, idle threads after 1, 7 (default) or 30 days, or never | default threads, the orchestrator |
| Delete thread… | hover trash, palette | Deletes the thread, its sub-threads and its forks, their history, Bunshn worktrees and, with no project, the folder they worked in. Asks first. | busy threads, default threads, the orchestrator |
| Remove project… | the project's menu, Settings > Projects, palette | Removes the project and its threads from Bunshn. Asks first. | busy projects |

Delete never touches your project folder or your own branches. An agent keeps its own copy of a
conversation, such as Claude in `~/.claude`; Bunshn does not delete that one.

An agent nobody has used for 30 minutes stops, which frees its memory. Your next message starts it
again where it left off. It stays while something it started still runs, such as a development
server or an agent of its own, and while it waits for a timer it set itself.

Claude can go on after its reply. The thread shows as working until the agents Claude started are
done. When a command it left running ends, or its timer goes off, Claude replies without a message
from you; that turn starts with the reason, such as "[Bunshn] A timer went off.".

### Global orchestrator

Settings > Chats > "Global orchestrator thread". This adds a thread with no
project, pinned above everything, whose agent can see all threads and projects. It can start
sub-threads in any project. It cannot be archived or deleted.

## The composer

```
┌─────────────────────────────────────────────────────────────────┐
│ Ask anything, / for commands, @ for agents, $ for skills        │
│                                                                 │
│ [computer] [project] [Harness · model · effort · agent] [mode]  │
│ [Local checkout ▾]                     🎤  [queue] (send)       │
└─────────────────────────────────────────────────────────────────┘
```

- **Picker** (Ctrl+Shift+M): one button labelled "Harness · model · effort · agent". It lists
  the harnesses (ones not installed on that machine are marked), the models of the browsed
  harness with search, an Effort row with the levels that the model has, and Agent
  and Subagent rows where the harness has them. "Default (…)" shows what the harness would use.
  Up/Down/Enter/Esc move through it. It stays open after a click on a model. The same picker is
  in the palette, the settings, a project's settings and the card of a usage limit.
- **At a usage limit** the card has "Switch harness or model": choose in the same picker, then
  "Go on" continues the task with it.
- **Extra mode:** a switch under Effort, only for models that have one. Claude's Ultracode and
  Codex's Ultra start agents of their own, which do not count among the 8 sub-threads a thread can
  have at work; OpenCode's Persistent works on until the result is checked. They reach a limit sooner.
- **New threads** start with the project's "New threads run on" (its settings), else with your
  default for the harness (Settings > Agents), else with the harness's own.
- **Switching harness** mid-thread takes the conversation along. A strip above the message box
  says what goes to whom; **View** opens the text, and **…** has "Start empty". Until you send,
  picking the old harness again takes it back. A line in the chat says what the new agent got.
  The same happens when a harness no longer has the session of a thread (Claude Code deletes
  old ones after 30 days).
- **Permission mode:** Default, Accept edits, Plan, Auto, Bypass. In Auto a reviewer of the harness decides instead of you; OpenCode has none, so there Bunshn lets edits and commands that only read run and asks about the rest. In every mode but Bypass, OpenCode also asks before it uses the web, goes outside the project, or makes an image or a video, and tools of your OpenCode plugins and tool servers ask first (what a plugin does outside its tools does not ask). In all modes, its own tools for sessions, worktrees and automations are off: Bunshn has its own.
- **Workspace** (new threads): Local checkout, or New worktree with a base branch.
- **Images and files:** paste (Ctrl+V) a screenshot or copied files, drop files on the
  message box, or pick them with **+**. They show above the text, × removes one, and they go with the message; the agent
  gets the files, on the server's computer also when you work from another one. A clipboard that
  holds text pastes as text. At most 10 files of 10 MB each; no folders. Files you
  have not sent stay with the text, like unsent text below. A file attached without a connection
  waits for it; until then it is only in the app. Files are deleted with their thread. A
  sub-thread may also read the files of the thread that started it, if that is in the same
  project (Claude Code and Codex; OpenCode and Grok ask first).
- **Goals**: `/goal` and what must be true at the end, such as
  `/goal all tests pass`. The agent works round after round until a check of its harness says it
  is so. OpenCode and Grok have no such check, so Bunshn asks the thread's model after each round
  whether the agent's last message shows it; that one small call counts towards the cap. Grok says
  what a round cost only at its end, so there one long round can go over the cap. The strip above the message box shows the round, the time and the cost. It stops at 25
  rounds or $10, for Codex and wherever the work has no price at 10 million tokens, and asks whether to go on; the numbers for new
  goals are on the computer's page in Settings. On a subscription the cost is what the tokens would cost, not a
  bill. The last reply is finished, so it can end a little above. Pause, edit and clear are on the
  strip; `/goal pause`, `/goal resume` and `/goal clear` do the same, `/goal` alone shows the
  rounds. What you queue meanwhile goes after the goal, unless you send it now. When a goal of
  Claude Code ends, what it left running, such as a development server, ends too; the chat says so.
  Settling the thread pauses its goal after the round that runs.
- **Suggested next prompt** (Claude Code): turn it on, on the computer's page in Settings. After a reply the
  empty message box then shows in grey what you may want to ask next. Tab puts it in the box;
  typing or Esc removes it. It is never sent by itself. Each one is one more request from your
  plan, so it pauses once a limit of your plan is at 75%.
- **Queue or steer while a turn runs:** Enter queues the prompt, Ctrl+Enter gives it to the
  running turn at once. Settings > Chats > "While an agent works, Enter" swaps the two; the button beside
  Stop says what Enter does. Grok takes nothing into a running turn: it is stopped, then gets the
  message.
- **The queue** shows as chips above the composer: click one to edit it there, the arrows move it
  earlier or send it now, × cancels it. They run in
  order. After a failed turn, queued prompts wait until you write again. While only agents that
  Claude started still work, a prompt does not wait: it goes at once.
- **Side chat:** `/btw` (or `/side`) and a question, or Ctrl+Shift+B, asks about this thread
  without adding to it or interrupting it. The answer opens beside the chat; its card stays in the
  chat, and you can ask on there. It only reads. On Grok that rests on Plan mode: it cannot edit
  files, may ask you to run a command, and can change files once you take it out of Plan mode.
- **Earlier prompts:** Up in an empty message box brings back what you sent in this thread, Down
  goes forward.
- **Without a connection** a message shows in the chat, dimmed: "Goes when connected", with
  **Take back**. It goes by itself, in order and with its files, also after a restart of the app. If
  its thread was settled meanwhile, it comes back to the box; if deleted, to a new thread.
- **Signed out:** a line above the message box offers **Use another agent** and **Sign in**. Your
  message stays.
- **Stop:** the Stop button or Ctrl+. stops the running turn, and the agents Claude started.
- **Unsent text** and its files stay with their thread, also after you close the app, and show on your phone
  and other computers that use the same server. So does a new thread you have not sent yet, with
  its model, mode and worktree. Text over 256 KB goes when you close the app.
- **Completions:** `/` at the start for commands, `@` for agents and the files of the
  workspace, `$` for skills. Commands, agents and skills are what the harness reports for that
  project. Up/Down, Enter or Tab to pick, Esc to close.
- **`/clear`** (every harness): the next prompt starts with an empty context. The chat history,
  worktree, model and settings stay. While a turn runs it waits in the queue like any prompt.
- **Dictation** (Windows and Linux): the mic button or Ctrl+Shift+Space starts recording; press again
  to transcribe into the composer. The first use downloads the speech model (about 0.7 GB) into
  the data folder. It runs locally, and unloads after 5 minutes idle. Settings > Voice > "Tidy dictation"
  picks a mode: Off, Clean up, Agent prompt, Concise or Custom. Every mode but Off asks a
  harness (with no tools) to rewrite the text; if that fails you get the raw transcript. Press
  the button during a rewrite to use your words as heard. You cannot open another thread until
  the words are in. A recording ends after 10 minutes, or when you close the window to the tray;
  the words so far are kept. On Linux it needs `pw-record`, `parec` or `arecord`, which most
  desktops have; if not, install the package `pulseaudio-utils`.

## Approvals and questions

When an agent asks to run a tool, an approval card appears and the thread shows **Needs you**.

| You do | Result |
|---|---|
| Enter (composer empty) or "Allow once" | allow this call |
| "Always allow" with an arrow | choose for how long: in this thread, in this project or everywhere. It counts until you take it back in Settings > Allowed |
| "Always allow" without one | allow calls like it on this thread until the server restarts (Codex: until its session ends; Claude: also until you change the permission mode) |
| Esc (in the chat or composer) or "Deny" | deny |
| Type a reply, then Enter | deny, and send your reply to the agent as feedback |

**What is always allowed.** Settings > Allowed (on the phone too) lists every command and tool that
runs without asking you, and for what. Press the x and it asks again. A command counts only word for
word and in the same folder, so a worktree asks again. "Everywhere" is offered only where a project's
files cannot change what runs: never for `git` or a build. Plan mode asks all the same.

**Many calls in one script.** Claude can write one small script for a job with many steps. The chat
shows one line for it, which opens to every step. You are asked about each step as you would be
without the script, and it waits for you; Deny refuses that step only, and Stop ends the script.
Settings > Computers > your computer has the switch. Where a hook or a company rule in Claude Code
could block a tool, Claude gets no scripts, as the hook would not see their steps. Bunshn does not
see every such rule: hooks of skills in folders below the project, hooks in a plugin's own skill or
agent folders, and Windows company rules when the server runs in WSL. If you rely on one of those,
switch scripts off.

**Widgets that keep themselves up to date.** An agent can give a widget a small script, which then
runs without the agent and with the app closed: when a turn ends, or every few minutes. On its own it
can only compute. Before it may fetch from a website, run a command or use a key, Bunshn asks you
once; you type the key on the card, and neither the agent nor the script sees it. The agent can
change the script later without asking you, as long as it stays within what you allowed; if the
script uses a key, Bunshn asks you again each time its code changes. Settings > Allowed
lists these too: press the x and the script stops. If it fails, the widget keeps its last content and
says so, and after three failures in a row it stops until you press "Try again". A widget of the whole
project also stops when you lower what its agent can use to less than the project.

**Questions.** When an agent asks you a question (Claude `AskUserQuestion`, Codex input
requests), a question card shows the options: radio buttons, check boxes for multi-select, and
an "Other" field where allowed. Several questions come one at a time: Next goes on, Back returns.
Submit on the last one sends them all (Enter with an empty composer does the same as the button);
Decline denies.

**Sub-threads.** What a sub-thread reports is one line in the chat above it: the result in a
sentence, and the document it made. Click the line to read the whole reply in the Sub-threads tool, or
the document to open it beside the chat.

**A project's own Claude settings.** Hooks, tool servers and other settings that come with a project
would run as you, without asking. So before the first prompt a card shows what they do. No key
answers it.

| Button | Result |
|---|---|
| Trust | loads exactly this content in this project, for good; only on the computer Bunshn runs on |
| Load once | loads it in this thread and its sub-threads, until the server restarts |
| Go on without | sends your prompt without the project's settings, tool servers, skills, commands and agents |

When the files change you are asked again, also in a worktree or on a branch where they differ. The
card covers plugins in `.claude/skills`, agents with hooks or tool servers, plugins that an
additional folder turns on, and marketplaces on this computer with their plugins. If Bunshn cannot
find out all that would run, as with settings that are not valid JSON or a marketplace on another
computer, the card offers only "Go on without". What a link or a path leads to outside the folder
that you opened is not shown, and you can then only load it once; a marketplace that you added to
Claude yourself is only named, and you can trust it. A link to another computer is not opened. The card does not cover
the scripts that a hook starts: a changed script does not ask again. Bunshn looks before each prompt:
settings that are changed while Claude runs can take effect before you are asked again. To take back
what you trusted, press "Ask again" in Settings > Projects, on the computer Bunshn runs on. It also
stops each Claude that runs with those settings; the chats go on with your next prompt.
Without a yes, Claude also leaves out servers that you added with `claude mcp add` for that project
alone.

The same card asks for OpenCode, Codex and Antigravity, and names what each would load. Your answer is
for all of them, but not for Grok, which has a trust of its own. Without a yes OpenCode and Codex
still get the project's `AGENTS.md`. Codex is not told of the project's skills, though it can still
read their files. It can only leave out its whole list, so where a project has skills, name your own
ones with `$` too until you say yes. If only Claude's settings cannot be read, the others can still load
theirs once. Codex also needs your yes to a project's hooks in Codex itself. Antigravity cannot
start without the project's settings: there, "Go on without" ends the turn and your prompt is not sent.
Its skills and rules in the project are neither shown nor checked.

A card like it asks when a repository's own git settings name a program that git would start. Without
a yes Bunshn runs no git there: no changes, branches or commits are shown, but your prompt goes out.
Git LFS and git's own credential helpers do not ask.

**Language servers** find errors and show hints, but can run the project's own code. An agent that
wants one asks you on a card. In Files, click the unplugged icon to turn them on for the project. A
thread with full access does not ask. "Ask again" in Settings > Projects takes back both this and the
git answer.

## The chat

- Replies stream in. Tool calls in a row are one line that says what was done ("Changed 3 files,
  ran 2 commands"); click it for the steps, and a step for its
  input and output. What a card beside them shows, such as the plan or a sub-thread, is not listed
  again; Observability lists every step.
- **Turns:** while the agent works, a "Working for" line below it names the current step; click it for
  the steps. When the turn ends, the work folds under "Worked for", at the top of the turn;
  click it to open. A stopped turn stays open until the next one.
  Settings > Chats > "Agent's work" sets what shows:
  - Show all: everything, with turns open and every step listed. "Working for" shows only while
    no step runs.
  - Summarised: each run of steps is one line, with failed steps named under it; the running
    step is on the "Working for" line.
  - Minimal: only the final reply of each turn.

  What needs you, questions, errors, changed files and sub-thread cards always show, as do the
  buttons at the end of a turn for what the agent showed, wrote on a page or started. The panels of
  sub-threads follow it too.
- **Thinking** rows ("Thought for Ns") open to show the agent's reasoning, where the harness
  shares it. They are not kept after a reload.
- **Plans** (to-do lists) show as a plan card.
- Each turn that changed files ends with "Changed N files · View diff".
- A failed turn ends with a card in plain words, with **Details** and **Try again**. A stopped one
  offers **Retry** and **Edit and resend**.
- **Agents know how you read.** With Summarised or Minimal the agent is told that its last reply must
  stand by itself; with replies read aloud, to keep it short. A permission request shows the last
  thing the agent said.
- Under the last answer, **Settle** marks the thread done.
- Hover a user message for **Edit from here** (rewind, then put the prompt back in the
  composer) and **Fork from here**.
- **Diagrams:** ```` ```mermaid ```` blocks render as images; so do
  ```` ```svg ```` blocks. Click one (or Maximise) to zoom: Ctrl+wheel, drag to pan, Esc to close.
- **HTML** blocks render as a snapshot (Windows; Linux with Chrome, Chromium, Edge or Brave). "Interactive" opens the page in the
  Preview tab (Windows) with scripts on and network off.
- **Images** linked in a message show inline, several as a gallery.

## Tools

Open one from the "+" menu at the end of the tabs. The selected tab has a ×; middle-click closes
any tab. The maximise button lets the tools take the chat's place.

Where not all tabs fit, those that do are shown whole, always with the selected one, and **3 more**
after them opens a list of all: click one, or use the arrows, Enter and Esc. The keyboard stays where
you were typing. A dot on the button means that a tab you do not see has something for you.

**Arrange them** by dragging a tab: into another group, to an edge of a group for a new one, below
the chat, or out of the window for a window of its own. Ctrl+K has the same moves: type "move" and
the tool's name. Each computer keeps its own arrangement, and a new one starts with the one used
last.

**An agent can arrange them too**, in the app that you wrote your message in: ask for "the terminal
below the chat". It happens at once. One line above the message box says what changed, and **Undo**
takes it back, except what you have changed yourself since. An agent opens no windows, moves no tool
that you are typing in, and changes only these settings: changes side by side, wrapped lines and how
the thread list is grouped.

The button at the right of the tabs (Ctrl+Shift+P) gives the tool a window of its own, and in that window brings it
back. To have tools always open in windows, set **Settings > Appearance > Tools open in**. Closing a
window closes its tools; "+" opens them again. Sub-threads and Preview stay beside the chat or below it.

| Tab | Shows |
|---|---|
| Sub-threads | the open chat's sub-threads in panels, each with its own message box; of a helper, its steps and messages ([more](#thread-panels)) |
| Changes | changes per turn or for the whole thread (Ctrl+Shift+G) |
| Files | two lists, **Files** (the tree; **Find a file** above it searches by name and path, Enter opens the first one) and **Names** (the most important files with their definitions, and a search by name), and a viewer with a tab for each open file, where you can edit, highlighting, language-server problems, hover and an outline; Markdown, Mermaid, SVG and HTML files open rendered (the eye button shows the source) |
| Terminal | your shell and the commands of agents ([more](#terminal)) |
| Scratchpad | pages that you and the agents write together ([more](#scratchpad)) |
| Preview | your own app while it runs, or a live HTML page from the chat or Files ([more](#preview)) |

The "+" menu also has a Git submenu.

### Files

Click into the viewer to edit a file. It is saved when you leave the editor or press Ctrl+S. If an
agent changed the file meanwhile, both changes are put together; where they meet on the same lines,
both versions stand there for you to choose.

### Preview

Type the address of your app, such as `localhost:3000`, or press one that the thread's commands
printed; a dot on the tab says that there is a new one. Above the page are Back, Load again, its
address, a button that makes the page as large as on a phone, a camera, and a button for your browser.

- The camera puts a picture of the page in the message box. Errors that the page prints stand under
  it, and **Add to message** puts one there too. Both wait there, each with a ×, until you send the
  message.
- Only pages on this computer open. A link to elsewhere opens in your browser. Without a click a page
  can open your browser once; after that you are asked.
- The page gets no camera, microphone, clipboard, downloads or other programs, and reaches nothing of
  Bunshn. What it keeps, such as a sign-in, is gone when you close it.
- It works on Windows. On Linux and macOS the address opens in your browser.

### The chat's panel

The speech bubble at the top right of a chat (Ctrl+Shift+S) shows and hides its panel. It stays
hidden until you open it; a dot on the button says that something in it wants a look.

It stands beside the chat when the chat's set width and the panel both fit, and the chat moves left
only as far as the panel needs. With **Chat width** "Full + session" (Settings > Chats) the chat takes
all the width the panel leaves; with "Full" the panel never stands beside it. Without that room it
stands among the tools, and you can drag its tab like any other. After **As before** it always stands
there, until you close its tab.

| Card | Shows |
|---|---|
| Threads | sub-threads, helpers and running commands; click one to open it |
| Context | how full it is, the notes in use, Compact and Clear ([more](#compact-clear-and-refresh)) |
| Plan | the agent's steps |
| Automations | those of this thread |
| Changes | files of the last turn, View diff |
| Pull request | checks, push, update and merge |
| Stashed | changes put aside: bring back, keep as a branch, delete |
| Usage | cost of each turn, tokens, and the limits of your plan |
| Tools | the agent's tool servers, Refresh |
| Details | agent, model, folder, branch, which threads the agent can use |

Click a card's title to fold it; its menu hides it. What is folded is the same on all your
computers.

**Widgets** are cards that agents add: ask for "a card with the open bugs". The menu of one also
removes it, and "1 hidden" at the end of the panel brings hidden ones back. A button that writes a
message only puts it in the message box; a web address, or a command, is shown and asked about
first. A widget can keep itself up to date with a
[script](#approvals-and-questions).

### Thread panels

- The sub-threads of a chat are tabs, which work as those of the [tools](#tools). The mark before
  the name says how the thread stands: a yellow dot when it needs you, and signs for working,
  finished and failed. A small dot after the name: there is something you have not seen. A pencil:
  a message there is not sent yet.
- A panel shows its chat as the main chat does: "Agent's work", fonts, sizes, timestamps, and
  **Retry** or **Try again** after a turn that failed. Its text is as wide as the panel. A helper that
  gave no reply shows its steps whatever you chose. **View diff** opens the sub-thread in full.
- A sub-thread that the open chat starts opens its tab by itself (unless it has a row of its own in
  the list), last and behind the one in front.
  It never switches tabs, opens hidden tools or takes the keyboard. Helpers and sub-threads of
  sub-threads open when you click them.
- "+" after the last tab lists the sub-threads below the chat that have no tab beside it: those that
  need you first, then the working ones, then the last 5 that finished. Settled and older ones are
  under **Finished**. Beside "+" is how many need you or work. In a project with one main thread, and
  for the orchestrator, the threads that the chat started are listed as well; their tabs do not open
  by themselves. Pick a thread to open its panel, or
  start one with **New sub-thread**.
- With more tabs than fit, the list behind **3 more** has them all, each with its full name, how long
  it has worked or when it ended. A dot or a pencil beside the button is for a tab you do not see.
- **As tabs** and **Side by side**, in the same menu, arrange the open chat that way at once. The one
  you pick also holds for every chat that you have not arranged yourself, on this computer.
- Drag a tab along its row to move it, to an edge to split, or to the middle of another panel to join
  it; drag the dividers to resize. Side by side, each panel has a button to enlarge it. No panel gets
  smaller than 360 by 280: where there is no room it becomes a tab, and in a narrower group only the
  one you used last shows, with the others as tabs above it.
- The message box is full in the panel you type in, and one line in the others.
- A panel stays when its thread ends, until you close it. Closing does not stop the thread.
  Archiving or deleting the thread removes its panel.
- A chat that you arranged yourself keeps its arrangement, also after a restart.

### What an agent shows you

An agent can show you the place it talks about: a file at a line, what it changed in its turn, a
scratchpad page, or the terminal of [a command it runs](#commands-an-agent-runs).

- **Ask for it:** "show me where that happens".
- The chat has a button for each place, so you can go back to it.
- **Nothing opens by itself**, but for a plan. A dot on the tool's tab, or on "+" while the tool is
  closed, leads to the place.
- **A plan that an agent writes** opens beside the chat once, if no other tool is on show, and grows
  as it is written. Your typing goes on where it was. You can type in the plan once the agent's turn
  is over. Closed, it stays closed: its button in the chat, or on the sub-thread's line, opens it.

### Scratchpad

Pages for a plan, notes or a drawing that you and the agents work on together. They are not files
of the project. A thread shares its scratchpad with all its sub-threads.

- **Ask for it:** "put the plan on the scratchpad", "draw how this works", "read what I changed".
  The chat shows a button for each page an agent wrote.
- **Change a page yourself:** the buttons on the right show the page, its text, or both side by
  side. Tasks can be ticked on the page. What you type is saved as you go and never overwritten:
  a change an agent makes at the same time is put together with yours.
- **Drawings** are Mermaid, in a code block that starts with three backticks and `mermaid`.
- **What is new:** a page an agent changed has its logo on the tab, and the new words are
  highlighted until you type, turn the page or send a message.
- **A dot** on its tab or on "+" says that an agent wrote on it.

The scratchpad goes when you delete the thread. To keep a page, ask the agent to save it as a
file, or press **Save as note** for a short one.

### Memory

Agents save short notes about what they learn, and every later agent in the project starts with
their titles, whichever harness it is. Claude's own memory is off meanwhile, because no other agent
could read it.

- **Each note is a card in the chat**, with **Edit** and **Undo**.
- **Some wait for you:** a note from a thread that has read pages from the web, or that may use only
  some tools, a note about you, and a change to a note that you wrote, edited or pinned. No agent
  uses it until you press **Keep**. Notes from Grok always wait, because Grok can search the web
  without saying so.
- **Settings > Memory** has the notes of each project and those about you. **To check** is what waits
  for you, and notes whose file is gone. **Agents start with these** shows what that costs each
  session. Open a note to read and keep it. The rest agents find by searching: notes that nobody has used for 90 days, or that there
  is no room for.
- **Click a note** to edit it, see who wrote it and in which thread, pin it, bring back an earlier
  text, or delete it. A deleted note can be restored for 30 days.
- **Make it steering** moves a note into the project's steering, which goes with every prompt.
- **Switch it off** at the top of the page, for everything or for one project. The notes stay.

### Shared tools

Settings > Tools holds MCP servers that every agent can use. Set one up once, instead of in each
agent.

- **Only in one agent** lists what you have set up in Claude Code and Codex. Press **Share** and
  every agent can use it, with the same keys. Your settings there stay as they are.
- **Add** lists well-known tools, such as Atlassian, GitLab and Linear: press one and sign in in your
  browser. GitHub needs a key instead, and Bunshn opens the page where you make it.
- **AWS** needs a user with the AWS policy `AWSMCPSignInOAuthAccessPolicy`, and asks you to sign in again
  after at most 12 hours. Agents get the same rights as that user, so give it few.
- For any other tool, **Add** asks where it is: a web address, or a command on your computer. You can also paste
  the whole settings block from the tool's help page. Bunshn tries the tool and then asks only for
  what it needs: a sign-in in your browser, a key, or nothing.
- **Or ask an agent:** "set up the Linear MCP server", or "write an MCP server for our API and add it".
  Bunshn asks you before anything is added, changed or removed. If it needs a key, type it on that
  question: it goes to the tool, not to the agent. For a sign-in, press **Set up** beside the tool here.
  Do not send keys in the chat.
- Keys and sign-ins are encrypted, with a key from the keychain of your system. If that key is lost, the
  tools stay and ask for theirs again. On macOS, the system may ask whether Bunshn may use the keychain:
  choose **Always Allow**.
- **Sign in** or **New key** appears beside a tool whose sign-in has run out or whose key no longer
  works.
- **One for all threads** runs one copy for all agents. Choose **One per thread** for a tool that
  works on the files of the thread, or that remembers things between calls.
- Bunshn asks you before a shared tool runs, by the thread's permission mode.
- A thread that is open already sees a change after **Refresh** on the Tools card in its [panel](#the-chats-panel).

### Compact, clear and refresh

The chat's [panel](#the-chats-panel) has these buttons. The command palette has them too, and you can type them in
the message box. They work while the agent is idle.

| Button | Type | Does |
|---|---|---|
| Compact | `/compact` | the agent sums up the conversation, which makes room in its context (not Grok) |
| Clear | `/clear` | the agent forgets the conversation; the messages stay in the chat, faded |
| Refresh | `/mcp` | starts the agent's MCP servers again; the conversation goes on |

The Tools card lists the MCP servers with their number of tools. Point at one that did not
start to see why. Grok does not report its servers.

## Diff, revert and rewind

Bunshn checkpoints the workspace before and after every turn, so changes can be undone even
without git.

```mermaid
flowchart LR
  T1[Turn 1] --> T2[Turn 2] --> T3[Turn 3]
  T2 -. Rewind to this turn .-> R[Files back to before turn 2; chat continues]
```

- **This turn / All changes:** switch the diff scope. Unified or split view. Long lines wrap, here
  and in the Files tab, until you turn off the wrap button.
- **Uncommitted / Against a branch:** in a git repository, also what is not committed yet, and
  everything since the branch left another one (the default branch, or one you pick).
- **Open in an editor:** right-click a line of the diff, a file in the tree or a path in the chat,
  or press the project's name in the header for the whole folder. The menu lists the editors on
  this computer; name another one in Settings > Appearance. For a thread on another machine it leads
  to the Files tab and the terminal instead.
- **Comments:** press the **+** beside a line, or drag over several, and write. In the Files tab,
  select lines and use the comment button. Comments wait as chips above the message box (click to
  edit, x to remove) and go to the agent with your next message. They are kept when you change
  thread or restart.
- **Revert hunk:** the arrow on a hunk's header takes back only that change. Bunshn refuses if the
  file has changed there since.
- **Revert file:** restores one file to before the turn (under All changes: to before the
  thread's first turn; a file the agent added is deleted). A reverted file stays listed with a
  "Reverted" tag.
- **Rewind to this turn:** after a confirmation, restores every file changed in this and later
  turns. The conversation is kept. Bunshn refuses, and says why, if another thread changed one of
  those files since, or a background helper may have after the turn that started it; also while
  such a helper is still at work, and across a turn that has no checkpoint but may have changed
  files.
- **Files a checkpoint could not read** (locked by another program, no permission): revert and
  rewind leave them as they are, and a rewind names them in the chat. A checkpoint made before
  Bunshn noted this can not tell, so a rewind to it deletes nothing and names what it kept. It
  can still put older content over a file that was locked then; what it replaced is kept.
- **What a rewind leaves alone**, and names in the chat: files that were ignored before the turn,
  and what is behind a link or junction to another folder. If an old file cannot be brought back,
  it restores the others and deletes nothing. While another program holds one of the files open,
  it changes nothing: close the file there and rewind again.
- **Turns without a checkpoint:** a message waits 5 seconds at most for the checkpoint before it,
  and the end of a turn 15 seconds for the one after it. In a very big folder a turn can so have no
  diff and no rewind; Bunshn goes on reading the folder, so that later turns have them again. Nor
  does a turn have them that Claude began by itself, as it was at work already.
- **Several folders or repositories:** the diff, revert and rewind cover all of them. Files in
  another folder are listed under its name.

## Git: worktrees, commit, push, pull requests

Of Bunshn's own git commands only Commit and Push run your git hooks. A new worktree therefore runs
no `post-checkout` hook: run such a setup step yourself, or ask the agent.

**New worktree:** pick it in the composer's Workspace select or the palette ("New worktree…").
The thread then works in its own worktree on branch `bunshn/<thread>` (the folder and the `bunshn/` prefix are settings). Only offered for a draft,
or an idle thread with no messages that is still in the main checkout.

The header shows the branch; its menu (and the palette, and the Git submenu of the tools' "+") has:

| Command | What it does |
|---|---|
| Commit… | pick files, or open a file to pick hunks, write or Generate a message (the thread's own harness writes it), Commit or Commit & push |
| Push | pushes the branch |
| Create pull request… | title, description, base branch, draft. Uses the account signed in to the remote's host (sign in on that computer's page in Settings): GitHub, GitLab, Bitbucket Cloud or Data Center, self-hosted too. On github.com without sign-in it tries your git credentials, else opens the compare page |
| Merge into parent | for a sub-thread with its own worktree, also on a right click on its row. Merges its branch into what the parent has checked out. See below |
| Remove worktree… | the thread returns to the main checkout, and its agent keeps the conversation. Options: Delete branch, Force (discards uncommitted changes) |

**Merge into parent** runs `git merge` without any git hook (`pre-merge-commit`, `commit-msg`,
`post-merge` and the rest): hooks kept in the repository would be those of the branch being
merged. Filters or a `gpg.program` in your git config that point to scripts kept in the repository
still run during a merge, in the merged branch's version. Run your checks yourself afterwards. Both threads must be idle
(an agent may merge its own sub-threads during its turn, with `merge_thread`) and the sub-thread
must have committed its work. Uncommitted changes in the parent stay; git refuses if the merge
would overwrite one. On conflicts nothing is merged and the files are named: have the sub-thread
merge the parent's branch into its own, solve them there and try again. The branch and the
worktree stay until you remove them.

**Branch menu:** click the branch under the message box or in the header. It shows what there is to
pull, to update from the branch yours came from (by merge) and to push, and lists the branches. Pick one to switch,
or type a name to find or create one. A branch that is checked out elsewhere names the thread that
has it. Threads in the local checkout share it, so switching moves them all; it waits until none of them works.
On conflicts nothing is changed and the files are named.

**Stash:** when uncommitted changes are in the way, commit them or choose **Stash and switch**.
Bunshn keeps them, new files too, for that thread and branch, apart from `git stash`, and brings
them back when the thread returns to the branch. If those files changed meanwhile, nothing is touched and a card
offers to keep the stash as a branch. The chat's [panel](#the-chats-panel) lists a thread's stashes. Deleting a
thread or project with stashes asks whether to keep them as branches.

Commits use your own git identity. Open pull requests are re-checked every 5 minutes, and the
sidebar badge follows their state.

## Terminal

Ctrl+J or Ctrl+` opens the Terminal, one shell per thread, started in the thread's workspace. It
opens with the other tools; drag its tab below the chat and from then on it opens there. With it
open, another thread's shell starts on a click or Enter.

- Ctrl+N, Ctrl+P, Ctrl+B, Ctrl+K and Ctrl+F go to the shell while the terminal has focus.
- Drag to select (Shift+drag when a program uses the mouse). Ctrl+Shift+C, or Ctrl+C with a
  selection, copies. Ctrl+Shift+V pastes.
- "Restart shell" starts a new
  one.

### Commands an agent runs

An agent can run something that goes on for longer, such as a development server or a long build,
on a terminal that you both see.

- **Ask for it:** "start the dev server and keep it running".
- **It asks you first** and shows the whole command. "Always allow" covers exactly this command in
  its folder, until you take it back. In the Bypass mode it runs at once, in Plan not at all.
- **Watch it:** click its button in the chat, or its line under **Threads** in the chat's panel. It
  has a tab in the Terminal, beside your own shell. You can type in it too, for example to
  answer a question.
- **Stop it** with the Stop button. That ends everything it started as well.

A command goes on after the agent's turn. It ends when you archive or delete the thread, or when
the server stops.

### Project actions

An action is a command of the project with a button in the Terminal, such as Dev or Test. Add them in
Settings > Projects; one can also run in every new worktree. An action that fails shows a card, where
you can run it again or ask the agent.

### Run a script from the chat

A finished reply's code block labelled `bash`, `sh`, `shell`, `zsh`, `powershell`, `pwsh`, `ps1`,
`cmd`, `bat` or `console` has a play button beside Copy. A press runs the block in a tab of the
Terminal, in the thread's folder, on the computer the thread runs on. You can type in it and
stop it; the button says running, done or failed with the exit code.

- It runs in the shell the label names: on Windows `bash`, `sh`, `shell` and `zsh` in Git Bash. A
  shell that is not installed is not replaced by another.
- Of a `console` block only the lines that begin with a prompt run. A block with a command that
  goes on over more than one line has no button.
- Bunshn asks first if the text has hidden characters, which it writes out, or a placeholder such
  as `<name>`. The phone always asks.
- It is your own act: the thread's permission mode does not limit it, and the agent is not told. An
  agent cannot press it.

## Automations

**Automations** at the top of the sidebar (Ctrl+Shift+A) lists the scheduled and triggered prompts of
every project, with how each last run went; pick one for its runs and their threads. An automation
either writes in a thread or starts a thread or sub-thread each run, on a timer, daily, or when a
thread finishes a turn or needs approval.

- **New:** say or type what should run and when, change what you like in the form, and press
  **Create**. Nothing is made before that. An agent can make one too, but none that may do more than
  it may itself.
- **Settle a run that ended well and asks nothing** tidies away the threads that runs start. It is
  off at first.
- Settling a thread deletes the automations that work in it; **Undo** brings both back.

## Observability

**Observability** at the top of the sidebar (Ctrl+Shift+O) shows where time and money went: all
threads, then one thread, a turn and a single step. Esc goes back.

| All threads | Shows |
|---|---|
| Timeline | one lane per thread: turns, cost/token/time beads, waits on you in red, spawn and report links |
| Breakdown | project › thread › child blocks sized by Cost, Tokens or Time |
| Workload | how many agents were working (above the line) or waiting on you (below) |
| Limits | what is left of your plans, and which threads used it |

Ctrl+wheel zooms, drag or Shift+wheel pans, drag across the activity strip picks a window and
Fit (or double-click the strip) resets. Click a bead to pick that turn; its **Changes** button opens
the diff.

| One thread | Shows |
|---|---|
| Events | thoughts, replies, tool calls and questions with their times; filter by kind, **Longest first**; click one for its input and output, and **In the chat** leads to it |
| Figures | time, calls, failed calls, cost and tokens; where the time went; each tool and turn; what was touched; goal rounds |

**With sub-threads** adds theirs. A turn's button in the chat opens that turn here. What was not
measured says "not recorded", as in turns from before this version.

## Notifications and tray

- **Close button** (Windows, Linux): hides Bunshn to the tray. The server and its agents keep
  running. On a Linux desktop without a tray (plain GNOME), and on Wayland, it minimises the window.
  Turn off Settings > Appearance > "Keep running in the tray when the window closes" to make it quit instead.
- **Tray menu** (Windows, Linux with X11): Open Bunshn, Quit Bunshn (Quit also stops the server the desktop started).
- **Notifications:** Settings > Notifications has a switch for each kind: an agent needs you, a turn is
  finished (off at first), a turn failed, a goal is met or stops, a limit stops a thread or it goes on again. Sub-threads tell
  you when they need you, and when one fails or stops at a limit that the thread above does not hear of. Click a notification to open its thread; for a request of a
  sub-thread, the main thread with the Sub-threads tool at the request.
- **While Bunshn is in front** it tells you only about threads other than the open one, or nothing.
- **Sound** (Windows) and **Mark the taskbar button** (Windows, and Linux with X11) are on the same page.
  On Linux the desktop decides about the sound.

## Settings

Ctrl+, opens settings. Esc closes them.

The list has four groups.

| Group | Page | Contains |
|---|---|---|
| This app | Appearance | theme (Light, Dark, System; Ctrl+Shift+L toggles), palette (Ai, Sumi, Catppuccin), reduce motion; zoom, UI, chat, reply, code and diagram fonts, line height, code colours; sidebar, details panel, another editor, keep running in the tray, where tools open, tool panel tabs |
| | Chats | how much of the agent's work the chat shows (Show all, Summarised, Minimal), chat width, timestamps, what Enter does while an agent works; group threads, density, archive settled threads, global orchestrator; whether removing a worktree deletes its branch |
| | Notifications | [what Bunshn tells you, and how](#notifications-and-tray) |
| | Voice | [reading aloud](#reading-replies-aloud): the English voice, its speed, every reply; dictation: its shortcut, Tidy dictation and custom instruction, the model that rewrites, the speech model |
| | Shortcuts | every command with its keys: click a key and press another, add one with +, find a command by name or by pressing its keys |
| Projects and agents | Projects | each project's place in the list, name, folders, "One main thread" and "New thread opens"; add and remove projects, [actions](#project-actions) |
| | Agents | each harness: your default model and effort, on or off, and on which computers it was not found |
| | Memory | [the notes](#memory) of each project and those about you, and the switches |
| | Skills | the skills the agents have for a project, to read |
| | Tools | [shared tools](#shared-tools) (MCP servers) for every agent |
| | Allowed | [what runs without asking](#approvals-and-questions), to take back |
| Computers | one per computer | see below; your own is **This computer** |
| | Add computer | [adds another one](#computers) |
| Bunshn | About and updates | [updates](#updates), [what's new](#whats-new), versions, data folder, ssh, reset desktop settings |

With more than one computer, Memory, Skills and Tools have one computer picker beside the title.

A computer's page holds what belongs to that computer:

| Section | Contains |
|---|---|
| Top | state, server version and its update; for another computer also its name and address |
| Share it (This computer only) | "Allow other devices", server address, pairing a phone or computer, paired devices |
| Agents | go on after a usage limit, where new goals stop, each harness's version or "Not found", suggested next prompt (Claude Code), effort of sub-threads that agents start |
| Git | one **Sign in** per git host your projects use (Bunshn opens the host in your browser; where it cannot, it walks you through making an access token there; Bitbucket Cloud also asks for the account email; tokens stay on that computer, encrypted where it has a keychain), the folder new worktrees go in, the start of their branch names, your git author |
| Idle agents | when idle agents end, how many are kept ready, processor priority |
| Below | certificate; for another computer, **Remove computer** |

While a computer is off, its settings show greyed.

**Reset desktop settings** (About and updates) keeps your computers, projects and their links,
shortcuts and "Allow other devices".

Desktop settings are saved in `desktop.json` in the data folder.

### Updates

This works from the first build with a signing key on; Settings > About and updates says if yours has none.

Bunshn looks for a new version of its own line: a release finds releases, a test build (`-dev.N`)
finds test builds. It downloads it in the background and checks its signature. The next start
installs it, or **Restart to update** (Settings > About and updates, or the arrow at the bottom of the
sidebar), which asks first if agents are working. If the new version does not work on your computer,
the old one comes back with your data as it was. The Linux `.deb` only tells you. On macOS Bunshn has to
be in Applications; if macOS does not let it replace itself, Settings has a line for Terminal to copy.

Turn it off with **Update automatically**: then only **Look now** checks.
A check asks GitHub for the list of releases, and says nothing about you or your projects.

### What's new

After an update that brought something new, a notice says which version you have now; an update with
only fixes inside says nothing. **What's new** there, in Settings > About and updates and in the command
palette opens the page. It begins with **New for
you**, a few plain sentences about what changed since the version you had. **All changes** lists the
releases, newest first, and **Show older versions** goes further back. While an update is offered,
the page also shows what it brings. New for you is part of the program; the release list is read from
GitHub and kept, so it opens without a connection. On the phone, **What's new** is in Settings.

### Reading replies aloud

On Windows and Linux (there with `pw-play`, `paplay` or `aplay`). The speaker button under a reply, or Ctrl+Shift+R for the last one, reads it in
English. The first time Bunshn asks before it downloads the voice (318 MB); Settings > Voice removes it again. The computer
you sit at speaks, also for threads on other machines. The paragraph you hear is marked, and the
bar above the message box goes back, pauses, goes on and changes the speed. **After every reply**
reads each new reply of the open thread by itself.

## The phone app

An [Android app](../mobile/README.md) is a companion. Thread list, chat and one tool stand side by
side: swipe between them, or tap the button at the top right of a chat for all tools. The big mic in
the list starts a new thread with what you say; the mic in a tool speaks about what is on the screen,
such as a line in Changes. Pair it in Settings > This computer.

## Keyboard shortcuts

These are the defaults; change them in Settings > Shortcuts. On macOS they have Cmd in place of
Ctrl, except Ctrl+` for the terminal.

| Shortcut | Action |
|---|---|
| Ctrl+N | New thread |
| Ctrl+K, Ctrl+P | Command palette |
| Ctrl+F | Find in thread |
| Ctrl+, | Settings |
| Ctrl+Shift+L | Toggle light/dark theme |
| Ctrl+B | Toggle sidebar |
| Ctrl+Shift+D | Show or hide the tools; in a narrow window, chat or tools |
| Ctrl+Shift+S | Show or hide the chat's panel |
| Ctrl+Shift+G | Show or hide Changes |
| Ctrl+Shift+P | Move the tool in front to its own window, or back |
| Ctrl+J, Ctrl+` | Show or hide the Terminal |
| Ctrl+Shift+Space | Dictate (Windows and Linux) |
| Ctrl+Shift+R | Read the last reply aloud, or stop (Windows and Linux) |
| Ctrl+=, Ctrl++ | Zoom in |
| Ctrl+- | Zoom out |
| Ctrl+0 | Reset zoom |
| Ctrl+Shift+O | Observability |
| Ctrl+Shift+A | Automations |
| Ctrl+. | Stop the running turn |
| Ctrl+Shift+M | Harness and model picker |
| Ctrl+Shift+N | The next request below the open thread, then the next thread that needs you: approvals and questions first, then finished ones you have not seen since the app started |
| Ctrl+Shift+B | Side chat about this thread |
| Ctrl+Shift+E | Open the shown file, or the thread's folder, in the editor used last |
| Ctrl+S | Save the file you are editing |
| F6 / Shift+F6 | Next / previous part of the window: chat, each group of tools (in Sub-threads each panel), thread list. A ring shows where you are; in the thread list the arrows and Enter open a thread |
| Shift+Escape | Enlarge the thread panel with the keyboard, or back |
| Ctrl+W | Close the thread panel or the tool with the keyboard |

Ctrl+N, Ctrl+P, Ctrl+B, Ctrl+K and Ctrl+F go to the shell while the terminal has focus.

In context:

| Where | Key | Action |
|---|---|---|
| Composer | Enter / Shift+Enter | send (or queue) / new line |
| Composer, turn running | Ctrl+Enter | steer the turn (or queue, if Enter steers) |
| Composer, empty | Up / Down | earlier / later prompts of this thread |
| Composer, approval pending | Enter (empty) | allow once, or submit a question's answers |
| Composer, approval pending | type, then Enter | deny with feedback |
| Chat or composer, approval pending | Esc | deny |
| Completions, picker | Up, Down, Enter (Tab in completions), Esc | move, pick, close |
| Anywhere | Esc | close diagram viewer, find, rename, search, settings or Observability |
| Header | double-click title | rename |
| Terminal | Ctrl+Shift+C or Ctrl+C with a selection / Ctrl+Shift+V | copy / paste |
| Observability timeline, diagram viewer | Ctrl+wheel | zoom |
| Tools | middle-click a tab | close it |
| Thread panels | middle-click a tab | close it |

## Platform support

Windows is the primary platform. Linux is built and tested too, and macOS has [test builds](#macos),
but these features differ off Windows:

| Feature | Off Windows |
|---|---|
| Dictation (microphone capture) | Linux: works, with `pw-record`, `parec` or `arecord`; macOS: not available |
| HTML snapshots and the Preview tab | snapshots: Linux with Chrome, Chromium, Edge or Brave; the Preview tab is Windows only, and opens the address of your app in the browser elsewhere |
| Tray icon, hide to tray | Linux: with X11 only, on Wayland closing minimises; macOS: the Dock |
| The sound of notifications | the desktop decides |
