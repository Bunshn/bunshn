# Chat

The conversation, what stands around it, and what happens when something goes wrong. How to use it: [User guide](../USER_GUIDE.md#the-chat).

## Conversation

**The agent's own words lead.** Under each text, one quiet line says what was done for it (looked at, changed, ran, other); a click shows the steps. Only a worker or a question gets a frame.

- **Why:** the words are headings written for you, and nothing changes shape while you read. Turned down: one long list of steps; one box per turn that swallows the text.
- A finished turn is "Worked for 6m 12s" and the answer. A failed tool does not mark a turn that ended well; a failed or stopped turn says so.
- A step running now is named in the line above the message box, which also says what the chat waits for and how much works below it. It is always in the same place.

## Agent's work

A setting that says **what is open by itself**. Any turn or line can be opened in all three. The same words on computer and phone.

| Choice | While it works | Finished | Failed or stopped |
|---|---|---|---|
| Show all | Texts, lines and steps open | Stays open | Open |
| Summarised (computer default) | Texts and one line each | Folds | Open until the next turn |
| Minimal (phone default) | One folded "Working" | Folds | Folded, says so |

- **Always shows:** what needs you with the text before it, questions with your answers, workers, errors, links, changed files, the buttons for what the agent showed or wrote.
- It holds in [sub-thread panels](threads.md#tabs-and-side-by-side) too.
- Thoughts show where the harness shares them and are not kept after a reload.
- Under the last answer: Settle, and the files changed with View diff.
- Nothing opens by itself, except a plan being written (opens beside the chat once, read only until the turn ends). A picture opens large on a click.
- **Differs:** the design shows a file or change the agent points at as a small card with its lines; the chat has a button instead.

## Message box

![A message is more than text](img/chat-message-box.svg)

A message is made of:

| What | How |
|---|---|
| Text, voice | Type or speak; words go to the cursor |
| Pictures, files | Paste, drop, pick, photo; at most 10 of 10 MB |
| Comments | On lines in Changes or Files |
| Mentions | `@`, `$` from the harness |
| Commands | `/settle`, `/goal` and the harness's own |
| From a tool or widget | A Preview picture or error; a widget button's text, marked as the widget's |

- All of it stands above the text until sent, and can be taken out.
- A widget's button only fills the box; you send. **Why:** anyone can write a widget, so you see what is sent.
- **Model and permission are each shown by name.** Turned down: one button with the permission as an icon. The permission stays in reach.
- One picker for harness, model and effort everywhere (message box, settings, limit card). It shows only the levels the model has; a harness's own extra mode (many agents) is a separate switch, as it changes how the agent works. A new thread starts with the project's default, else yours, else the harness's.
- Switching harness takes the conversation along and clears the effort.

## Queue, waiting messages, drafts

| | Behaviour |
|---|---|
| **Queue** | While a turn runs, Enter queues and Ctrl+Enter steers (a setting swaps them). Chips above the box: edit, move, send now, remove. After a failed turn they wait until you write |
| **Waits for the connection** | Shows dimmed in the chat, "Goes when connected", with **Take back**. Goes by itself, in order, with its files, also after a restart |
| **Drafts** | Unsent text and files stay with their thread, and show on other devices of the same server. A new unsent thread has a row with a pencil |

- A message has a number of its own, made by the device and kept on its disk; the server remembers it 30 days, so it arrives **exactly once**. **Why:** a lost answer must not send it twice. Turned down: leaving it in the box for you to send later.
- If the thread was settled meanwhile it returns to the box; if deleted, to a new thread's box in the same project.
- Near the end of the 30 days the app asks you to look rather than send.
- Just before a lost connection is noticed, it says "Checks when connected" and cannot be taken back: it may have arrived.
- The phone sends only to the computer it shows.
- Limit of drafts: text over 256 KB is lost when the app closes.

Protocol: [PROTOCOL.md](../PROTOCOL.md).

## Read aloud

- A new reply never cuts off the one being read; it waits its turn.
- Sending a message does not stop it. Speaking pauses it.
- The player above the message box pauses, goes back and on, changes speed.
- The computer you sit at speaks, also for other computers' threads. English only.
- **Phone:** a speaker switch beside the mic for each chat (Settings holds the value for untouched chats); "1 more" skips ahead.
- **Differs (computer):** one switch, "After every reply", in the player and Settings, not per chat beside the mic; no "1 more"; Next steps by paragraph; after speaking you press play yourself; opening another thread stops it.
- Not checked: whether either app resumes from the start of the sentence, as designed.

## What the agent is told of how you read

**Why:** what matters must not hide in Minimal, and whatever needs you must bring its context.

| You have set | Bunshn tells the agent |
|---|---|
| Show all | Nothing more |
| Summarised, Minimal | Your steps are hidden. The last reply stands by itself: done, failed, decided |
| Read aloud | The reply is heard: short sentences, no tables or code |
| Any | A question says what it is about and what each answer leads to |

- The device sends the setting with each message, as computer and phone differ. Only Bunshn writes the text, and only when it changed, or after a new or compacted session.
- A permission request is the harness's, not the agent's words, so the app shows the agent's last sentence beside it.
- A sub-thread's question names its task.
- The context stands in the question itself. Turned down: unfolding the steps before a question.
- Grok does not report compaction, so it is not told again then ([agent tools](../agent-tools.md#how-the-user-reads)).

## Side panel

For what is about this chat but is no tool. A speech bubble (Ctrl+Shift+S) shows and hides it.

![The side panel in the empty margin or among the tools](img/chat-side-panel.svg)

*In the picture, a wide window: the chat stays centred.*

- Hidden at first; **never opens by itself**. A dot says that something in it wants a look (not for context or plan limits, which the message box shows).
- It stands beside the chat when the chat's set width and the panel both fit; the chat moves left only as far as the panel needs. Else it is a group among the tools, movable like any tab.
- Chat width: Fixed, Wider, Full (the whole width, never the panel beside it), Full + session (the chat takes what the panel leaves, down to its smallest width).
- Cards: Threads, Context, Plan, Automations (of this thread), Changes, Pull request, Stashed, Usage, Tools, Details, and agents' own. Titles fold; the fold is the same on all computers.
- Cards are widgets made with the same API as anyone's. **Why:** that proves the API is enough. The phone shows them under Session.
- A thread's automations show here; a project's only on the Automations page.
- An agent cannot open or hide the panel.

## When things go wrong

**Trouble shows where it belongs**, in one line or card with the button that helps, never in a window over the work.

![Trouble shows where it belongs, with the way out](img/chat-trouble.svg)

| Case | Where | Way out |
|---|---|---|
| Agent signed out | Line above the message box; message kept | Use another agent, Sign in |
| Agent's error | Card in plain words at the end of the turn; thread marked "failed", also after a restart | Details, Try again |
| Usage limit | Card with the reset time; the parent's report says why | Go on at that time, or switch harness or model |
| Failing widget | Only in the widget: last data and its age; stops after 3 failures in a row | Try again, Ask an agent (fills the box, sends nothing) |
| No connection | One line; what is open stays readable | Messages wait |
| Nothing to show | A tool says in one sentence what will be here; an empty widget is hidden | |
| Other failures | One line above the message box, until read in its own thread or closed; elsewhere it names the thread, with Open | |

- **Try again** sends once, as "continue where you left off"; a request no agent got is sent again.
- A second failure waits in line behind the first.
- **Differs:** some failures are still pop-ups: notices with buttons (merge conflicts), failures in Settings and dialogs, a few from images, previews and files.
- In a dialog, Enter presses what Tab moved the ring to, else the main button. A question that opens over another waits, and takes no press for a second.
