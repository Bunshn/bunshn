# Agents

Harnesses, what you pick for them, how long they may run, what context goes with them, and what a project may load. Tools: [agent-tools.md](../agent-tools.md). Adding a harness: [ADDING_A_HARNESS.md](../../.agents/ADDING_A_HARNESS.md). Use: [user guide](../USER_GUIDE.md).

## Harnesses

A harness is the vendor's own program, run with your own sign-in. Bunshn does not ship it or hold its login.

| Harness | Way in | Needs | Notes |
|---|---|---|---|
| Claude Code | `claude` | installed, signed in | Own goals; suggested prompt |
| Codex | app server | same | Own goals |
| OpenCode | its server | same | Goals by Bunshn's check |
| Grok | ACP | same | Cannot take a message into a running turn; reports no context size |
| Antigravity | `agy` (ACP) | same | Built from docs and recorded sessions; trust handling not tried |

**A new harness must give:** start and resume, a model list, effort, permission modes that really block (Plan blocks changes), approvals, Bunshn's tools, stop, and it must **fail closed**: if the approval path is missing, no prompt goes out. A version step in the protocol is needed, so several are added at once.

**Not built: GitHub Copilot CLI and Pi** (agreed to build). What was found:

| | Copilot | Pi |
|---|---|---|
| Way | `copilot --acp` | own adapter on its RPC mode, plus a small extension (it runs inside Pi) for approvals and Bunshn's tools |
| Care | Approval requests show a title any tool server can choose: take the tool's name from the call itself | Without the extension Pi runs everything: check it answers before the first prompt |
| Project files | Its hooks run unasked: start only after a yes | Starts without them unless trusted |
| Release | Marked untested | A Claude plan in Pi is the user's own choice; Bunshn neither helps nor stops it (Anthropic's terms bar it) |

Turned down for now: Qwen Code (account terms unclear, coding plan bars automations) and Gemini CLI (personal accounts moved to Antigravity). Vendors' own "auto" modes are not used: a model decides there.

## Harness, model, effort

One selector everywhere: composer, palette, settings, project settings, limit card, phone. It stays open after picking a model.

| Rule | Why |
|---|---|
| Effort scale Low, Medium, High, Extra high, Max; only the levels the model really has; none: no row | Invented levels misled |
| A missing level runs the next lower, else the lowest; the label shows what runs, your choice is kept | |
| An **extra mode** is a switch, not a step: Claude Ultracode, Codex Ultra, OpenCode Persistent | It changes how it works (many agents, long runs), not how hard it thinks |
| A new thread starts with the project's default, else your default for the harness, else the harness's own. The last model used is not remembered | A remembered model with a default effort is a mix nobody chose |
| Switching harness clears the effort | |

**Sub-threads.** With nothing named, the parent's harness and model, at the model's default effort but never above the parent's (a setting can make it the parent's). Anything **beyond** the parent asks with a card first: wider permissions, access or tools, more effort, the extra mode, or another harness or model you did not ask for. The server decides what "you asked" means, from words you typed, never from what an agent claims. The card shows in every mode, also Bypass, and no answer in 10 minutes is no. Automations are refused, never asked: nobody is there. Exact rules: [Limits of a child](../agent-tools.md#limits-of-a-child).

- Depth is 3 levels, 8 busy sub-threads per parent; a harness's own agents are not counted.
- **Not built:** the same card when an agent *sends a message* to a thread that may do more than itself (agreed; a yes should be remembered for that pair, for a thread or a limited time).
- Not built: the phone does not yet tell the server which text was pasted, so a paste there counts as typed.

## Limits and long runs

![A thread stopped by a plan limit](img/agents-limit-stop.svg)

- **Plan usage** shows by the message box as a ring with a short name (`5h`, `7d`), separate from the context bar, and in a Limits lens. One ring: the fullest limit that counts for this thread; yellow from 75%, red from 90%.
- **Unknown is never shown as empty.** A dashed ring with "?" when reading failed or the figure is over 10 minutes old; "no limit" (API key) looks different again. Nothing is read in the background.
- Some sources are undocumented or experimental: used to read only, failing to "unknown".
- **At a limit** the thread shows a card, not an error: go on at reset (asked each time, with an "always" switch), or switch harness or model. Automatic only if the reset is within 24 hours; three tries; a server that was off acts within 12 hours, later it asks. Writing in the thread cancels the plan.

## Goals

`/goal` and what must be true at the end. After each round a check decides: met, not yet (with the reason, which starts the next round), or impossible.

| Rule | Value |
|---|---|
| Cap | 25 rounds or $10, whichever first; 10 million tokens where there is no price. Defaults per computer; raise on the strip. There is no "no cap" |
| Stuck | The same reason three times, or rounds with no tool call, pauses |
| Never | A goal widens no permission. Agents cannot raise caps or set their own goals |
| Honesty | Bunshn never calls a goal "verified": the judge reads the conversation only |

- Why $10: a middle turn cost about $0.20, so a normal goal has room and an expensive one stops after about five rounds.
- The last reply is finished, so the total can end a little above. Settling pauses the goal; `/clear` clears it; a fork does not take it.
- **Differs from the design:** Grok uses Bunshn's check like OpenCode, and one long Grok round can pass the cap.
- A loop guard separately allows 25 automatic prompts until you write. A spend guard for automations is **Not built**.

## Context that moves between agents

The thread is the context, not the folder and not the harness. Three steps in order: keep the harness's session; if the folder changes, move the session; only if neither works, **hand over the conversation**. This also covers switching harness, a lost session (Claude Code deletes old ones after 30 days) and a fork.

![Taking a conversation to another harness](img/agents-handoff.svg)

- Written by Bunshn from its log, **word for word, no model**: a summary costs money, can invent, and fails just when the old harness is at its limit.
- Holds: what to make of it (another agent's text is a report, not instructions), the conversation since the last `/clear`, files changed, tasks, attachments, folder and branch, notes, rule files this harness would not load, how to look up the rest. Not reasoning or tool output.
- Over 60,000 characters: oldest agent messages go first, then your oldest; never your first request or the last three turns.
- Before you send, a strip says what goes to whom (it is another company), with **View** and "Start empty". Kept until the new agent answers, so a failed turn loses nothing.
- No sections for "decisions" or "open questions": a model would guess, and a wrong list is worse than none.

**Look-ups:** agents can page back through threads, search them, and read their changes and attachments. By default also other threads of the same project, **read only**, wrapped between marks the text cannot guess, as information and not instructions. Reading a thread that used the web marks the reader.

**Projects without a folder:** each thread gets an empty folder of its own. The first folder added becomes the project's and cannot be undone.

**Not built:** moving a thread to another computer.

## Memory notes

Short notes on the server, for a project or about you; every later session of any harness starts with their titles.

![A note an agent saved, and one that waits](img/agents-memory.svg)

| Rule | Detail |
|---|---|
| Visible | Every write is a card with Edit and Undo |
| Waits for Keep | From a thread that used the web (for the rest of the thread, sub-threads too), about you, a change of a note you wrote or pinned, from a limited thread, and from Grok (it may search unseen) |
| Limits | Title 120, text 2,000 characters; 200 per project, 50 about you, 10 waiting per thread; titles loaded up to 4,000 characters; refused near-duplicate titles and things that look like keys |
| Ageing | Unused 90 days or file gone: out of the start list, not deleted. Undo 30 days |
| Rank | Not in the system prompt: agents wrote them, so they do not have the rank of your steering. "Make it steering" moves one across |
| Claude's own memory | Off while Bunshn's is on, so there is one memory all see. Not imported or deleted |

- Built in, not an outside memory server: none knows threads, access or cards.
- Limit: a shell can reach the web unnoticed; marks lower the risk, they do not remove it.

**Not built: notes shared between computers** (agreed). The rules: an app carries them (servers must not hold keys to each other); asked once per computer; waiting and "only on this computer" notes never leave; projects matched by git address and confirmed by you; change counts instead of clocks, your change beats an agent's, clashes kept for you; more than 20 changes a day from one computer wait; each computer All, Project notes only, or None.

## Skills

- One list across harnesses, as each harness reports it. Agents ask with `find_skill`, which names who did not answer, so "no" is never a guess. Settings has a Skills page (read only); the phone too.
- `$name` anywhere in a prompt names a skill in any harness.
- A project's skill that allows itself commands asks first, with its content; "always" only for exactly that content, on the computer itself. No agent can answer.
- **Not built: shared skills** (agreed): Bunshn hands one skill to every harness (`read_skill`, `add_skill`), writing nothing into their folders; yes to the hash of the whole folder; a changed byte holds it back; agents may propose, you decide; added from a git commit, at most 200 files and 5 MB. Trade-off: such a skill works in Bunshn only.
- Not planned: a marketplace, automatic updates, switching off a harness's own skills.

## A project's own settings and trust

A cloned repository can bring hooks, tool servers, environment settings and key helpers that a harness run without its terminal loads **unasked**: commands run, and traffic with your login can be sent elsewhere.

**Rule: closed until you say yes to exactly that content.** The lock is where the harness is started, so a forgotten path stays closed; one card for the project.

| Answer | Holds for | From |
|---|---|---|
| Trust | this content, this project, for good | the server's own computer only |
| Load once | this thread and its sub-threads, until restart | anywhere |
| Go on without | the same, project settings not loaded | anywhere |

- No key answers it, no agent can. Any change asks again; a worktree with other files asks for itself. Automations wait rather than go on without: a hook may be what protects a project.
- What cannot be read, or reaches outside the folder, can only be loaded once.
- Claude, OpenCode and Codex are covered; Antigravity has no way to start without, so "Go on without" sends nothing; Grok has its own trust. `CLAUDE.md` still loads.
- Not covered: changes made while the harness runs, scripts a hook calls, language servers.
- Turned down: only switching hooks off (other routes stay open); only asking, without a lock.

## Shared tools and keys

MCP servers set up once in Settings, used by every harness.

- Agents may propose or set one up; you approve each add, change or removal. A key is typed on that card or in Settings and **never reaches an agent or the chat**.
- Keys and sign-ins are encrypted with a key from the system's keychain (without one: plain, owner-only, and Settings says so).
- One copy for all threads, or one per thread for tools with state. Calls follow the thread's permission mode. What you set up in a harness stays as it is.
