# Automations

Prompts that Bunshn sends by itself, on a schedule or on an event. The server runs them. Details of triggers, targets and guards are in [agent-tools.md](../agent-tools.md#automations-automationrs).

## The page

**Automations** is a row at the top of the navigation (Ctrl+Shift+A): all projects in one list, those of threads apart, with the result of the last run. Picking one shows every run, each with a link to its thread. **Why:** before, one project was shown at a time, and only times.

![All automations, with their runs](img/automations-list.svg)

The former Automations tab and window are gone. A thread's own automations are also a card in the chat's panel.

## Project or thread

| | Belongs to a thread | Belongs to the project |
|---|---|---|
| What it does | Writes in that thread, or starts a sub-thread below it | Starts a new thread each run |
| Seen in | That thread's panel, and the full list with the thread's name | The full list |
| When the user settles the thread | **Deleted**, with a line and **Undo** | Goes on |

- Reopening the thread later does not bring a deleted one back. **Why:** its work is over.
- Only the user's Settle deletes. Settling by an agent or by a run deletes nothing.

## Form and sentence

Both ways are in one place: a sentence, typed or dictated, lets an agent fill in the form below; or fill it in directly, without an agent. **Nothing is made before Create.**

![A sentence fills in the form](img/automations-new.svg)

| When | |
|---|---|
| Every N minutes | at least 5 |
| Daily at a time, on chosen weekdays | local time |
| A turn ends (in a thread or below it; any, succeeded or failed) | |
| A thread starts waiting for approval | |

**Differs from the design:** automations can listen to only these events, not to the other events of Bunshn (such as a failed check). Widget scripts can: see [scripts-and-rights.md](scripts-and-rights.md).

Sentence box on the phone: **not built**; the phone has its form, the list, the runs, on/off, the settle switch and the Undo line.

## Runs and settling

- A run keeps its thread, its result (working, well, asks, failed) and the first line of the reply. The last 50 are kept.
- A question in the last four lines of the reply counts as asking.
- A restart marks open runs failed.
- **Settle by itself** (a switch, off by default, only for automations that start threads): a run that ended well, asks nothing and has nothing working below it settles its thread. **Why:** otherwise every run stays in Finished.

## Rights

- An agent may create one only if it does no more than the agent itself may (mode, access, tools, effort, model). This is checked again at each run. Automations that the user makes are not checked.
- After 25 automatic prompts without the user writing, further ones are refused.

## Undo, older apps, known limits

- Undo brings back the thread and its automations. It reopens the whole thread tree, also sub-threads settled earlier.
- An app from before this change also deletes on settling, with no line and no Undo.
- A run that asked stays "asks" after the answer.
- A run queued behind the user's own prompts shows the result of the first turn after it.
- A failed run shows its reason on the automation.
- Without a connection: the server keeps running them; the app shows them again on reconnect (not checked).

**Not checked:** dictation into the sentence box, a real agent filling in the form, the phone on a device.
