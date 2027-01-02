# Observability

A part of the app of its own, at the top of the navigation, that shows what agents did, when, how long it took and what it cost. It replaced the Overview and the thread's Activity tab, keeping all that both showed.

**Why apart from the thread's tools:** it is about looking back, across all threads as much as one.

## Levels

```mermaid
flowchart LR
  A[All threads] --> T[One thread: Events or Figures] --> U[A turn] --> E[An event]
  C[A turn's button in the chat] --> U
  E -- In the chat --> H[The chat]
```

For a sub-thread's thought or approval, "In the chat" opens the thread, not the exact place.

## All threads

Timeline (a lane per thread, waits on you, spawn and report links), Breakdown (cost, tokens or time by project and thread), Workload (agents working or waiting) and Limits. Picking a turn shows its summary, with the way into the thread and to its changes.

![All threads](img/observability-all.svg)

## One thread: events

Thoughts, replies, tool calls, questions and approvals in order, with bars on a timeline. Filters: All, Tools, Model, Thinking, Questions, Sub-threads, Errors. "Longest first" sorts by duration. "With sub-threads" adds theirs. An event shows input, output, start, duration and result.

![Events of one thread](img/observability-events.svg)

No events: "No events".

## One thread: figures

![Figures of one thread](img/observability-figures.svg)

| Block | Shows |
|---|---|
| Totals | time worked, waited for you, tool calls, failed, cost, tokens, context |
| Where the time went | tools, model, waiting for you, thinking |
| Tools and latency | per tool: calls, failed, usual (median), slowest, total |
| Turns and cost | per turn: time, calls, cost, tokens, context, begins after, thinking |
| What it touched | files changed, commands, approvals, sub-threads started, web and MCP calls |
| Sub-threads | calls, time, cost of each |
| Goal rounds | the goal's rounds; the goal strip leads here |

Picking a turn narrows the figures to it.

**Differs from the design:** the blocks are not widgets, so they cannot be folded, moved or added to. There is no `table` part yet (see [widgets.md](widgets.md)).

## What is measured, and by whom

| Figure | From |
|---|---|
| Time until the model begins its answer | the server's own clock, from handing over the message |
| Thinking time and text (up to 4 KB) | the server's clock, first to last piece of thinking; only where the agent passes it on |
| Tool start and duration, waits for you | Bunshn |
| Cost, tokens, context | what the harness reports |

**Why the server measures:** the numbers do not then depend on what an agent reports, and also exist for turns no app watched.

- Claude Code passes thinking on. Codex, OpenCode and Grok are handled in the code; live thinking from them was not confirmed.
- Missing values read **"not reported"** (the agent gave none) or **"not recorded"** (Bunshn did not measure, as in older turns). Never 0. Old turns cannot be filled in.

## Long threads

- The server works out totals and figures for the whole thread, so they are complete however little the app has loaded. **Why:** before, the app computed them from the loaded part only.
- Events come in pages of 100, newest first, shown oldest at top with "Earlier events" above.
- An event's input and output are sent only when it is opened (up to 64 KB).

Measured with 5,000 tool calls in 50 turns (release build): figures 54 to 64 ms and 4.9 KB; a page of events 59 to 85 ms and 10.5 KB; one event 0.3 ms.

## Agents and phone

- Agents have `read_figures` and `read_events`, limited by their thread's access, sub-threads included. What they read of others is marked as another's words.
- The phone shows a thread's totals and events, to read only. **Not built** there: figures blocks and the all-threads views (not checked beyond the build notes).
- The all-threads views have no agent tool, and no configuration or widgets of their own as designed (**not built**).

**Not checked:** thoughts from real agents, and the phone's screens on a device.
