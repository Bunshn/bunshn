# Threads

Which threads the navigation lists, how they are put away, and how sub-threads reach the user. How to use it: [User guide](../USER_GUIDE.md#projects-and-threads).

## Navigation

The navigation lists **main threads** only. Every thread has exactly one place in that list.

| A main thread is | Also listed |
|---|---|
| A thread with nothing above it | In a project with one main thread, and for the orchestrator: the threads that it starts |
| A fork of a main thread | Side chats are never listed |

- **Why:** everything else belongs to one main thread and is read there. The exception: in those two cases all work is in threads below, which would otherwise be hidden. What those start is in the Sub-threads tool. The tool's "+" also lists the threads that the chat started, though they have rows; they do not open a tab by themselves.
- Turned down: showing sub-threads as rows under their parent; one rule without the exception.
- A main thread stands under the **most urgent state of all that is below it**, with the number that need you.
- Search and Ctrl+K find every thread.
- Groupings: Inbox (by state, the default), Projects, Computer, None. With groups, the states are inside each group.
- Filter chips: All, Working, Needs you, Idle, Settled.
- **Each row begins with what the thread is:** the orchestrator and every project's main thread have the same icon, any other thread has a chat's. A pinned thread has a pin instead. With the pointer on the row the chat becomes a pin too, and a click on it pins or unpins. Main threads and the orchestrator, which have their place on top, show no pin. Its computer's icon, in that computer's colour, comes next, then the title. Pointing at either says what it is: "Main thread of shop", "Lappy (offline)". A second line begins under the title. The buttons shown on hover cover at most the last half of the title's place, so that a click on the title opens the thread; those without room are in the row's menu. **Why on every row:** a name on some rows only left the others to be guessed.
- **A computer's icon and colour** come from its certificate until the user picks others in Settings; its own server keeps the choice, so every client gets it. Defaults are the same in clients that have the same computers; another computer can move one. Two computers never have the same icon (until there are more than 12), so colour is never all that tells them apart.
- The open thread's header names its computer, with a dot for the connection. With no thread open, the status bar says what is wrong.
- Row marks: failed turn, limit, merge conflict, goal, pull request; a pencil for an unsent message. Project headers keep their menu and +.

## Thread states and order

**Rule: a thread that is not settled is always in the list.** However old, however many.

![Every thread that is not settled is in the list](img/threads-list.svg)

```mermaid
stateDiagram-v2
  [*] --> Working
  Working --> NeedsYou: asks
  NeedsYou --> Working: you answer
  Working --> Finished: turn ends, also if it failed
  Finished --> Working: new message
  Finished --> Settled: you settle it
  Settled --> Working: new message
```

Order in Inbox:

1. Projects' main threads and the orchestrator, fixed on top (they can never be settled).
2. Pinned threads, oldest pin first. Activity does not move them, also when they need you; they show the mark.
3. **Needs you, Finished, Working.** The first two want something from you.
4. One line, **Settled**, that unfolds.

- The section gives the state; a row's mark adds only what it does not say (failed, unread, waiting for a limit).
- **Why:** threads used to vanish: only the 15 latest finished ones were listed, finished sub-threads hid while others worked, and agents could settle threads.
- **Differs (phone):** one list (orchestrator, pinned, unsent, then by last change), not sections by state.

## Settling

"Done with this". Three ways: the check mark on a row, **Settle** under the last answer, `/settle`. **Why under the answer:** you are there when you finish reading. Turned down: a button at the top of the chat. **Differs (phone):** no button under the answer and no `/settle`.

| Rule | Why |
|---|---|
| Only the user settles or archives a main thread; an agent may suggest it in its reply | Threads must not disappear behind your back |
| An agent settles and archives only threads below its own | The same |
| Settling takes the sub-threads along, but not a fork that is a main thread | The fork has its own row |
| If one still works or a sub-thread waits for you, Bunshn says how many and asks: **Stop and settle** or Cancel | A working one would reopen the thread |
| What you had queued in a stopped thread is held until you write there; what agents queued is dropped | Nothing restarts on its own |
| Automations that work in the thread are deleted; a line says so, with **Undo**. Reopening later does not bring them back | They have no thread to work in |
| A new message or turn reopens the thread | |

An automation that makes a thread of its own for each run has a switch: "Settle a run that ended well and asks nothing". **Why:** runs would fill Finished.

## Archive and delete

- Archive hides a thread and its sub-threads (not forks of a main thread); the archive toggle shows them. Not on busy, main or orchestrator threads.
- Auto-archive takes settled, idle threads after 1, 7 (default) or 30 days, or never.
- Delete removes sub-threads, **forks**, history and Bunshn worktrees, and asks first, naming the forks. It cannot be undone. It never touches the project folder or your branches.
- **Differs:** the design reaches the archive from the Settled line; it is a toggle by the filters.

## Projects' main threads and the orchestrator

- Each project has one main thread, pinned on top. A setting chooses whether New thread opens it or a fresh one. With "one main thread", you talk only to it and it starts a thread for each piece of work.
- The **orchestrator** (off by default) has no project, sees all threads and projects, and starts sub-threads in any project.
- Neither can be settled, archived or deleted.

## Forks

A fork stays at the level of its original: a fork of a main thread is a main thread; a fork of a sub-thread is a sub-thread of the same parent. A side chat (`/btw`) only reads, and lives in the Sub-threads tool.

## Sub-threads

Read and answered in the **Sub-threads** tool. The chat's [side panel](chat.md#side-panel) lists them too (name and state); a click opens one.

### Tabs and side by side

- Several open sub-threads are **tabs by default**; the panel's menu has **As tabs** and **Side by side**. The pick holds for every chat not arranged by hand. **Why tabs:** the one you read gets the whole room, as with the other tools.
- Tabs look and behave like those of the tools. A new one joins behind the one in front and takes neither keyboard nor view.
- Each tab shows its state; a dot means unseen, a pencil an unsent message.
- Tabs that do not fit are behind **"3 more"**: all of them, with full names, marks and times. Arrows, Enter, Esc; the keyboard returns to where you typed.
- "+" lists those without a tab: needing you, then working, then the last 5 finished; the rest under "Finished".
- Side by side, no panel gets smaller than 360 by 280; where there is no room it becomes a tab.
- A panel shows its chat by the same settings as the main one, "Agent's work" included, and has the full message box (the goal, and where to run, stay with the open chat).
- **Helpers** (a harness's own sub-agents) appear here too, read only. **Why a word of their own:** you cannot message them.

### Requests show in the main chat

![A sub-thread asks: its main thread says so](img/threads-question.svg)

```mermaid
flowchart LR
  Q[A sub-thread asks] --> L[Main thread: Needs you, with a count]
  Q --> N[Notification]
  Q --> K{What?}
  K -->|Permission| B[Main chat: command, Allow once, Always allow, Deny, Open]
  K -->|Question| O[Main chat: one line, Open]
  B -->|Open| T[Sub-threads tool, at the request]
  O --> T
  B --> G[Answered: gone everywhere]
  T --> G
```

- From any depth the request reaches the main thread. It is shown, never copied: one answer settles it everywhere.
- **Why buttons for permission only:** one click and you stay. A question needs what led to it, so it opens in the sub-thread.
- Several questions make one line with a count. Nothing opens by itself. The oldest comes first; there is no "allow all".
- Buttons are off for one second when a request comes up or moves, and from behind a page or dialog. **Why:** a press must not approve something unread.
- Enter and Esc in the main message box answer only the open thread's own request.
- A request open in a panel in sight shows only there, until it scrolls away. The result's line keeps "You answered: …".
- Ctrl+Shift+N goes through all that waits.
- An agent cannot answer a request. While a question is open, messages from agents and automations wait.
- Notifications name the asking thread and its path.
- Turned down: a strip in the main chat that answers everything in place (replaced by the tool), and a per-project switch to turn this off.

### Reports

A report is what a sub-thread sends to its parent when its turn ends.

- In the chat, **one line** stands where sub-threads were started: how many work, failed or need you. Click it to open the tool.
- When all are done it unfolds to **one line each: the result in a sentence, and its document**. Turned down: one line for all, which leaves results to the agent's words. The sentence comes from the reply by a fixed rule; no model writes it.
- The main agent adds one short sentence and repeats nothing, but says what failed, what you must decide, and where it disagrees. **Why:** retelling reports was most of what main agents wrote.
- A sub-thread asks with `ask_user` and ends its turn. Its questions wait, also over a restart; the parent gets no report until they are answered or declined. The main agent may pass on an answer you typed in the main chat, marked as not confirmed by you; never a permission. **An answer is never a go-ahead** ([agent tools](../agent-tools.md#questions)).
- A long reply is cut in the parent's report (1,500 characters); the sub-thread has all of it.
- **Differs (phone):** a card per report, which opens in place and holds its questions.
- The phone holds back "turn ended" while sub-threads work; a question alerts at once.

### State and failure marks

| Where | Shows |
|---|---|
| Sub-thread tab | Needs you (yellow dot), working, finished, failed |
| Main thread's row | Most urgent mark of itself and all below |
| Chat line | "1 failed", also while others work |

A failed sub-thread also raises a notification where no report tells it. **Differs:** none comes if you wrote to a sub-thread that an agent started and that turn fails; only the mark shows it.

### Limits on sub-threads

- Nesting three levels; 8 sub-threads of one thread at work at once.
- A child gets what its parent has or less. More (wider mode or access, higher effort, extra mode, another model you did not ask for) raises a card in every mode, and no answer in 10 minutes is a no ([agent tools](../agent-tools.md#limits-of-a-child)). **Why:** an agent must not raise its own reach through a child.
- **Not built:** the same card when an agent messages a thread that may do more than its own, with a yes remembered for a thread or a time.
