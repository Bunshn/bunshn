# Scripts and rights

Bunshn runs small scripts for two things: keeping a widget up to date without an agent, and letting an agent make many calls in one go (code mode). Neither may give anyone a right they did not have. Tool details are in [agent-tools.md](../agent-tools.md).

## What only the user may set

Permission mode, access, model, shell, allow list, trust and a widget's rights. Every API refuses these. **Why:** the permission mode counts as configuration, and agents may change configuration without asking, so an agent could otherwise raise its own rights.

There are no "programs" to connect or manage: what runs is a command, or a script behind a widget.

## The allow list

"Always allow" offers **this thread**, **this project** or **everywhere**. It holds until the user takes it back in Settings > Allowed (computer and phone), also after a restart.

![Settings > Allowed](img/allow-list-settings.svg)

**Why:** "this thread until restart" brings the same questions back in every thread; it was turned down.

| May be kept | Rule |
|---|---|
| A command | Word for word, in one folder (links followed), with the same shell, environment and other fields. Anything different asks again, also a worktree. Up to 4,000 characters, no hidden characters |
| A named tool | Of a tool server |
| A widget script's right | One fetch host, command or key, for that widget |

| Never kept | Why |
|---|---|
| A yes to a whole kind of tool, such as every later edit | It covers more than was read. It lasts only for the thread, until the mode changes or the server restarts |
| "Everywhere" for a command that a project's files can change (`git`, also `git status`; builds) | A repository could name the program. Only commands that surely just read are offered everywhere, and still for that one folder |
| "Everywhere" for a harness's own tool server, or one with a copy per thread | The same name can be another server |

- Bunshn keeps the list and answers the harness "once" each time. **Why:** some harnesses keep their own "always", which an x could not take back.
- The card says what else a yes covers, for example whatever the project's files make `cargo test` do by then.
- A project's line counts for sub-threads; a thread's does not. "No project" offers no project scope.
- Removing a project, thread or tool server removes its lines. At most 1,000 lines.
- Plan mode ignores the list. With two devices the first answer counts.
- An older app's "Always allow" makes a thread line.

| Harness | Commands kept | Tool server tools kept |
|---|---|---|
| Claude Code | yes | yes |
| Codex | yes (the yes also covers leaving its sandbox) | no, as before |
| OpenCode | yes | yes over HTTP |
| Grok Build | no: its shell keeps folder and variables and does not say | yes |
| Antigravity | no: it does not name the folder | no |
| Bunshn's `run_command` and shared tools | yes | yes |

## Luau

**Why Luau, through `mlua`:** scripts must be small, fast, memory-limited, stoppable and sandboxed, and the server runs them so that they go on with the app closed. Agents can write it: in a small test of six tasks without running them, two Claude models got 6 of 6 in Luau and in JavaScript (Luau 28% longer). Other agents were not tested. No other harness we looked at uses Lua; the usual reason for JavaScript or TypeScript is that models have seen much of it.

| Same widget script, Windows release build | Luau | QuickJS | Rhai |
|---|---|---|---|
| Adds to the program | 1.5 MB | 1.1 MB | 3.3 MB |
| Memory, 1,000 rows | 1.2 MB | 0.8 MB | 0.8 MB |
| The update | 0.09 ms | 0.2 ms | 0.8 ms |
| A million steps | 10 ms | 33 ms | 105 ms |
| Endless script stopped | by time | by time | by steps |

Built server (Windows): 2.3 MB larger, idle memory and start time practically unchanged. Luau is C++: Linux needs `libstdc++6` (the .deb brings it in; `install.sh` does not check for it). **Not checked:** running scripts on Linux and macOS.

A script has the language and the functions its host gives it: no files, network, programs, `require` or debug functions. Each run has its own engine; nothing runs between events.

## A widget's script

![A widget's script asks once, by what it can reach](img/script-widget-ask.svg)

| Function | Reaches | Rules |
|---|---|---|
| `fetch` | An `https` address | Right per exact host. Bunshn looks the name up and refuses private, local and own addresses; each redirect is checked and needs its own right. No proxy |
| `run` | A command in the thread's folder | Right per exact line, no line breaks, 30 s |
| `threads` | Its own thread or project | No side chats |

Keys are typed by the user on the card, bound to one host, used without the script or agent seeing them, cut out of answers and errors, and removed with the last script that uses them.

- It starts by events (turns, thread, queue, goal, plan, files, git, pull request, check failed, a button) or by the clock.
- **Asking:** once, by what it can reach; until then it can only compute. It does not ask per run, as it runs with no agent there.
- **Asks again** when it wants more, showing what is new. With a key, also each time its code changes, as new code could use the key another way.
- A right holds for one widget and the thread that made it.
- **Taking back:** the x in Settings > Allowed stops it. **Differs from the design:** no switch per right in the widget's own configuration.
- Plan mode lets an agent add only a computing script.
- A button's `run` asks at every press, in Bunshn's words. A script's button passes the entered values to the function.
- A script that reads web content marks its widget, and the mark travels with its words to an agent.

| Limit of a run | |
|---|---|
| Memory | 16 MB |
| Computing / in all | 1 s / 60 s |
| Calls | 50 |
| Result / kept state | 64 KB / 16 KB |
| By the clock | at most once a minute |
| Events | at least 3 s apart, told together |
| All scripts | 4 at once |

**Failing:** the widget keeps its last content and says why. After three failures in a row it stops until "Try again". A project widget also stops when its agent's access drops below the project.

**Not built:** events for a thread or tool opened and an option changed (the server does not hear of them).

Known limits: a host could echo a key back in a form of its own; a running command ends by itself after its right is taken back; a program running as the user can edit Bunshn's files, and can read the app's local key in `pairing.json` and do all the app can.

## Code mode

The agent writes one script instead of many calls; only the answer enters its context.

```mermaid
flowchart LR
  A[Agent] -- one script --> S[Luau in Bunshn]
  S -- many calls --> G{Same check as a direct call}
  G --> T[Bunshn's tools and tool servers]
  G --> C[Commands]
  T & C -- big results stay here --> S
  S -- short answer --> A
```

| Tool | Does |
|---|---|
| `tool_search` | Finds tools and how to call them |
| `run_script` | Runs a script with `call`, `run`, `kept`, `json` |

![One line in the chat, which unfolds to every call](img/script-line.svg)

Rules:

- Each call is checked like a direct one, by the permission mode. If it asks, the script waits. Deny refuses that call only and the script is told. Asking once for the whole script was turned down: the user would have to read code, and it may build commands that cannot be seen in it.
- It starts with Bunshn's tools, tool servers and commands. Writing files stays a direct call. **Why:** in auto mode the harness's reviewer judges direct calls, which a script would go around.
- Commands run outside the engine; only the permission mode holds them.
- One line in the chat; each call is an event in [observability](observability.md).
- A script ends with its turn; Stop ends it and its open question. A long one goes on while the agent looks again (`wait_seconds`, default 50, at most 600), so a wait for approval does not end it.
- A question shows all it asks; over 1 MB is refused.

| Limit | |
|---|---|
| Memory / computing | 64 MB / 10 s (waiting not counted) |
| Calls; script and command size | 500; 32 KB |
| At once | 4 a thread, 32 a server |
| Per turn | 25 `spawn_thread`, 10 `layout_change`, 4 MB of calls in the chat |
| Answer | cut at 10,000 characters; the last 10 whole ones kept for `kept(n)` |

**Who gets it:** Claude only, on by default, with a switch per computer. **Why:** OpenCode and Codex have code modes of their own, kept unless ours measures better. **Differs from the design:** Grok and Antigravity get none, as they could not be checked.

**Stays off** where Claude Code's own protection would not see the calls: a `PreToolUse` or `PermissionRequest` hook that could match, company rules that Bunshn does not read, or settings it cannot read. The user sees "No effect now." with the reason. Claude's deny and ask rules count inside scripts. **Not covered:** hooks of skills below the project folder or in a plugin's own folders, Windows company rules with the server in WSL, server-side company rules not yet fetched; the Mac check is untried.

### Measured

Small model, real Claude Code, few runs.

| Task | Without | With |
|---|---|---|
| Look up 24 items: context at the end | 61,300 tokens | **45,100** |
| Same: time | 13 to 15 s | **8 to 9 s** |
| 3,000 lines of output | no gain shown: the agent filtered in its shell instead | |
| One small call | 43,700 | 44,500 (**worse**) |

The two tools cost each Claude thread about 850 tokens. An earlier small test had OpenCode use 45% fewer tokens with its own code mode, in the same time. **Unknown:** gain on long output and larger models, how well other agents write Luau. None of the harness documentation read gave a measured saving.

### How others do it

Their documentation and source, as of January 2027; "-" means not found.

| | Language | A call inside a script | User sees | Long scripts |
|---|---|---|---|---|
| Claude Code (experimental, terminal only) | JavaScript | Asks as direct; auto mode judges the whole script | Calls; script on a key | Stops after 10 min, 2 h in background |
| OpenCode | JavaScript | Own permission | - | - |
| Codex | JavaScript | - | - | Goes on; `wait` |
| OpenClaw | JavaScript | Same approval as direct | Calls listed | Pauses; `wait` |
| Pydantic AI | Python subset | Approval tools stay outside by default | - | 30 s without tool time |
