# Claude Code provider (verified)

Verified against `claude` 2.1.333 (`--model haiku`). Transcripts are in `crates/bunshn-server/tests/fixtures/claude/` (trimmed: hooks, rate-limit lines, the tool/skill lists and thinking signatures are removed). The fixtures cover a text turn, a tool turn, an approval allow, an approval deny, an interrupt, a resumed turn, a timer and a background agent.

## Process

```
claude -p --input-format stream-json --output-format stream-json --verbose \
  --include-partial-messages --thinking-display summarized --permission-prompt-tool stdio \
  --permission-mode <default|acceptEdits|plan|auto|bypassPermissions> [--model <alias>] \
  [--effort <level>] [--agent <name>] \
  [--mcp-config <data>/mcp/<thread>.json --allowedTools mcp__bunshn__<read-only tools>] \
  (--session-id <uuid> | --resume <session_id>)
```

Code: `crates/bunshn-server/src/claude.rs`. The process runs in the thread's workspace.

- One process per thread, kept alive across turns. It exits when stdin closes. A process unused for 30 minutes is stopped (`end_unused`), unless something it started still runs, such as a development server or an agent (see Background work), or a timer it set itself has yet to go off (see Timers); the next turn resumes.
- `--session-id` sets the id of a new session. `--resume <id>` continues one; the `session_id` stays the same. Bunshn stores the `session_id` from the `system`/`init` line and uses `--resume` from then on, including after a server restart.
- **Resume fallback:** if a resumed process ends before `system`/`init` with "No conversation found" on stderr, or returns an error `result` saying so, Bunshn clears the stored session id, starts a new session and sends the same prompt again, with the conversation from its own log in front (`handoff.rs`). A thread that has left its worktree resumes in the main checkout: `--resume` finds the session from any folder, also when the old one is gone (tried on 2.1.358).
- `--thinking-display summarized` makes thinking deltas carry a prose summary (see the stdout table).
- `--effort` gets `low`, `medium`, `high`, `xhigh` or `max`. Once the model's levels are known (see Models and agents) a level it lacks becomes the next lower one, else its lowest, and a model without levels (Haiku 4.5) gets no `--effort`.
- `--settings` always says `"ultracode": true` or `false`, the thread's extra switch, so that a project's settings file cannot turn the mode on (`false` also for a model that is known to lack it, and in every one-shot call).
- `--mcp-config` names a per-thread file with Bunshn's MCP server (`mcpServers.bunshn`, stdio, with the thread's `BUNSHN_MCP_TOKEN`). It is left out when the thread's agent access is Off. `--settings {"deniedMcpServers": [{"serverName": …}]}` keeps Claude from starting its own copy of a shared tool (2.1.355). `--allowedTools` lists Bunshn's read-only tools, so only those run without asking.
- Nothing is printed until the first user message arrives. `system`/`init` is printed again at the start of every turn.
- `--permission-prompt-tool stdio` is what turns permission prompts into `control_request` messages. Without a prompt-worthy tool call nothing is asked: read-only/benign commands such as `echo hi` run without a request, `touch x` asks.
- **Permission mode:** Claude reports it in `permissionMode` of `system`/`init` and `system`/`status`, also when it changes it itself (`EnterPlanMode`); Bunshn stores it. A mode the user picks goes to a live process as the control request `set_permission_mode`, except Bypass, which Claude refuses unless it was started for it (checked on 2.1.355).
- **Restart triggers:** model, permission mode, effort and agent are fixed at spawn, and so are the project's other folders (`--add-dir` each). If any of these differs from the live process when the next turn starts (after `SetThreadOptions`, `SetThreadEffort` or `SetThreadAgent`), Bunshn kills the process and starts a new one with `--resume`. So does a change of the extra switch (`SetThreadExtra`). A new process also starts at the next turn after the worktree is removed, the thread is archived or deleted (`end_session`), a resume fails (see Resume fallback) or the process exits. A change of agent access takes effect only at the next spawn.
- `--agent <name>` runs the whole session as that agent (`claude --help`: "Agent for the current session").

## Models and agents

A probe (`claude -p --input-format stream-json --output-format stream-json --verbose` in the project folder, no session) answers the `initialize` control request (`{"type":"control_request","request_id":"init","request":{"subtype":"initialize"}}`) with `commands`, `agents` (`{name, description, model?}`) and `models` (`{value, resolvedModel, displayName, description, supportedEffortLevels, ...}`; `value` is what `--model` takes, `"default"` is the harness default). Server `commands.rs` caches one probe per project folder (5 min, then refreshed in the background) and answers `ListCommands`, `ListModels` (every model but `default`) and `ListAgents` (every agent, none current) from it.

`HarnessModels` (`models.rs`) asks `initialize` and `get_settings` in `<data>/polish` with `--setting-sources user --strict-mcp-config`, and keeps the answer 10 min. A model has the levels in `supportedEffortLevels` if `supportsEffort`, else none (if no model says either, it is not known). The default level is not said: Bunshn takes it from Claude's documentation (5.5 and newer Medium, Opus 4.7 Extra high, else High). Ultracode is offered for models with `xhigh` when `get_settings` answers `applied.ultracodeAvailable` true (2.1.358).

## stdout (NDJSON, one object per line)

| `type` | Notes |
|---|---|
| `system` | `subtype`: `init` (has `session_id`, `model`, `permissionMode`, `tools`), `background_tasks_changed` and `task_notification` (see Background work), `status`, `hook_started`/`hook_response`, `thinking_tokens`. The last four are ignored. |
| `command_lifecycle` | What became of a prompt, see Background work. |
| `stream_event` | Raw API stream under `event`. Text arrives as `event.type == "content_block_delta"`, `event.delta.type == "text_delta"`, `event.delta.text`. The line also has `api_message_id` (same id as the final `assistant` message) and `parent_tool_use_id`. Tool input streams as `input_json_delta` (ignored). Thinking streams as `thinking_delta` with `delta.thinking`: empty under the default display (`thinking_display:"updates"`, as in these transcripts), a prose summary with `--thinking-display summarized` (checked by hand on 2.1.345, haiku), which Bunshn passes. Bunshn sends `ReasoningDelta`: an empty one on each `thinking` `content_block_start` (so the row shows even when no text comes), then the text. |
| `assistant` | One line per content block, not per message: `message.id`, `message.content[]` with `{type:"text",text}`, `{type:"tool_use",id,name,input}` or `{type:"thinking"}`. Text lines arrive after the deltas of that block. |
| `user` | `message.content[]` with `{type:"tool_result",tool_use_id,content,is_error}`; `content` is a string (or an array of text blocks). After an interrupt it carries `[Request interrupted by user]` text, which is ignored. |
| `control_request` | Permission prompt, see below. |
| `control_response` | Reply to a request Bunshn sent (interrupt). |
| `rate_limit_event {rate_limit_info: {status, resetsAt, rateLimitType}}` | `status: "rejected"` and a turn that ends in an error: the thread is stopped by that limit (`LimitStop`), and Claude's own words about it are not shown as a reply. Otherwise ignored. From the program's text and a fake, not from a real limit. |
| `system/api_retry` with an object that holds `resets_at` | Claude waits for the limit by itself: the same card, until the next `message_start`. The field's name is not documented, so it is recognised by its contents. |
| `result` | End of turn, see below. |

Lines with a non-null `parent_tool_use_id` belong to a provider-internal subagent, a helper: the id is that of the `Agent` (once `Task`) call that started it, also while it works in the background, and of a helper's own helper the call inside that one (`spawn_depth` 2). They are no part of the thread; `helpers.rs` keeps their steps and texts under that id. By default only `tool_use` and `tool_result` come. With `--forward-subagent-text`, or `CLAUDE_CODE_FORWARD_SUBAGENT_TEXT=1`, text and thinking come too; Bunshn sets the variable, which a Claude without it ignores. They never stream: no `stream_event` has a parent. Recorded with 2.1.358. A web tool in one marks the thread as having used the web. A helper's call that goes to the background answers with `tool_use_result.status` `async_launched`; its step ends with the `task_notification` for it. When a turn ends, Bunshn ends the rows of its helpers as interrupted, but for background agents.

## stdin

User turn:

```json
{"type":"user","uuid":"<turn id>","message":{"role":"user","content":"prompt text"}}
```

`uuid` is the id of Bunshn's turn; `command_lifecycle` names the prompt by it. Several turns work on one process: send the next message after the `result` of the previous one. Bunshn sends none while Claude is at a reply (the prompt waits in the queue), but it does while only background agents work.

## Approvals

Request (stdout):

```json
{"type":"control_request","request_id":"<uuid>","request":{
  "subtype":"can_use_tool","tool_name":"Bash","display_name":"Bash",
  "input":{"command":"touch bunshn_probe.txt && echo hi","description":"..."},
  "description":"...","permission_suggestions":[...],"blocked_path":"...","tool_use_id":"toolu_..."}}
```

It comes after the `assistant` line holding the `tool_use` block. The turn stalls until the response arrives.

Response (stdin), allow:

```json
{"type":"control_response","response":{"subtype":"success","request_id":"<uuid>",
  "response":{"behavior":"allow","updatedInput":{ /* the input, possibly edited */ }}}}
```

Deny:

```json
{"type":"control_response","response":{"subtype":"success","request_id":"<uuid>",
  "response":{"behavior":"deny","message":"User denied"}}}
```

After a deny the tool result is `{"is_error":true,"content":"<message>"}` and the model continues; the turn still ends with `result` `subtype: "success"`. An unsupported `control_request` subtype is answered with `{"subtype":"error","request_id":...,"error":"..."}`. The SDK also defines `control_cancel_request {request_id}` to withdraw a pending prompt; Bunshn handles it as a deny, though it was not observed.

`AskUserQuestion` also arrives as `can_use_tool`, input `{"questions":[{"question","header","options":[{"label","description"}],"multiSelect"}]}` (1-4 questions, 2-4 options; the CLI adds its own "Other"). The answers go back in the allow: `updatedInput` is the input plus `"answers":{"<question text>":"<label or typed text>"}`, several picks joined by `", "` (the Agent SDK's documented path; the CLI's schema describes `answers` the same way). Bunshn sends `ApprovalRequested` then `QuestionAsked` and answers on `AnswerQuestion`; a deny declines. Not checked against a real `claude` run yet.

`permission_suggestions` (e.g. `addRules`, `setMode`) could back richer "always allow" choices later. A command and a tool of a tool server go on Bunshn's list of what is allowed (`docs/PROTOCOL.md` "What is always allowed").

**The folder of a command:** `can_use_tool` does not say it, and `cd` holds for the commands after it (variables do not). So Bunshn sends this first, in the same session:

```json
{"type":"control_request","request_id":"bunshn-hooks","request":{"subtype":"initialize","hooks":{"PreToolUse":[{"matcher":"Bash|PowerShell","hookCallbackIds":["bunshn-folder"]}]}}}
```

Before each command Claude then sends a `control_request` with subtype `hook_callback` and waits for a `success` with `{}`. Its `input` has `cwd`, `tool_input` and `tool_use_id`. Seen on 2.1.358: right after a `cd`, for several commands in one message and for a sub-agent. Without it, or if its command is another one, the command does not go on the list.

Everything else: `AllowAlways` is kept in server memory per thread, keyed by tool name (of a tool that runs commands, by the whole call except `description` and `timeout`), and answered without asking until the server restarts. A question is never auto-answered.

**Deny:** the user's typed reply goes in `message` (default `"User denied"`), so the model sees it as the tool's error result. The turn carries on.

**Plans:** a `TodoWrite` tool call also gives `PlanUpdated`. Plan mode is `--permission-mode plan`; Claude's `ExitPlanMode` tool arrives as an ordinary `can_use_tool` approval.

**A project's own settings** (tested with 2.1.358): `-p` never asks whether a folder is trusted. Hooks, `env`, `apiKeyHelper` and `.mcp.json` (also of the folders above) take effect at once, in every permission mode, and a settings file that is written while Claude runs does too. `--setting-sources user` leaves out all of them, and also the project's skills, commands, agents, `CLAUDE.md`, `CLAUDE.local.md`, `.claude/rules`, and servers added with `claude mcp add` for this project alone. `--add-dir <cwd>` with `CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD=1` brings back `CLAUDE.md` with its imports and the rules, and nothing that runs; it does so for the other `--add-dir` folders too. Bunshn gives the text of the folders above and of `CLAUDE.local.md` with `--append-system-prompt-file`, which Claude reads only as a conversation starts, or after it was compacted. The source `local` would bring back more, and `settings.local.json` with it. In a folder that the user trusts in Claude itself, more runs beside the settings files: a plugin in `.claude/skills/<name>` with a `.claude-plugin/plugin.json` (its hooks and servers, at the start), the `hooks` and `mcpServers` of a file in `.claude/agents` (at any depth, also of an `--add-dir` folder, once the agent works), and what `enabledPlugins` and `extraKnownMarketplaces` in the `settings.json` or `settings.local.json` of an `--add-dir` folder turn on. The `type` of a hook or server decides: with `http` a `command` beside the `url` is ignored. `headersHelper` is a command. A marketplace with a `path` runs as its files are now, without a copy; a relative path starts at the top of the repository, and in a worktree at the top of the main checkout.

**Skills** (tested with 2.1.358): a prompt whose very first character is `/` runs that skill or command, with its `allowed-tools`, hooks and `` !`command` `` lines, without a question in every permission mode, also in a folder nobody trusts. A project's one takes the place of `/compact` and `/goal`. Skills come from `.claude/skills` and `.claude/commands` of the folder, those above it, `--add-dir` folders and, for a worktree without any, the main checkout; those of a folder below once Claude has worked there. A running Claude can still have the text from before a change for seconds: the control request `reload_skills` has it read them again (0.2 s) and answers `{skills: [{name, aliases?, description, source}]}`. If the agent starts one itself, or a timer does, the `Skill` tool asks. A skill's folder with a `.claude-plugin` in it is a plugin, in a folder that the user trusts: what it brings is `/plugin:name`, the plugin's name being the one in `plugin.json`, else the folder's, and also `/name` for a `name` in the settings of its file (naming tested with `--plugin-dir`).

## Interrupt

stdin:

```json
{"type":"control_request","request_id":"<any>","request":{"subtype":"interrupt"}}
```

stdout: `{"type":"control_response","response":{"subtype":"success","request_id":"<same>","response":{"still_queued":[]}}}`, then the partial `assistant` message, a `user` line with `[Request interrupted by user]`, and finally a `result` with `subtype: "error_during_execution"`, `is_error: true`, `terminal_reason: "aborted_streaming"`. The process stays alive and accepts the next turn. Bunshn maps this to `TurnCompleted { ok: false, error: "interrupted" }`.

While only background agents work, an interrupt stops those: `task_notification` with `status: "stopped"`, an empty `background_tasks_changed`, the `control_response`, and **no `result`**.

**Steer** (checked with 2.1.358): another `user` line, with a `uuid`, written while a turn runs is read between two steps of that turn. If the turn ends before it was read, Claude answers it in one more `result`, so Bunshn keeps the turn open until it is. Before an interrupt, Bunshn takes unread ones back with `{"subtype":"cancel_async_message","message_uuid":…}`; else Claude would answer them after it.

If the turn has not ended 5 s after the interrupt (`CANCEL_GRACE`), Bunshn kills the process; the turn ends as interrupted and the next turn resumes the session in a new process.

## Result

`result` ends a reply. It has `subtype` (`success` | `error_during_execution` | ...), `is_error`, `result` (final text), `usage` (`input_tokens`, `cache_creation_input_tokens`, `cache_read_input_tokens`, `output_tokens`; per reply), and `total_cost_usd`, which is **cumulative for the process**, so Bunshn reports the difference from the previous result. A turn with several replies (see Background work) reports their sum. Bunshn's `Usage.input_tokens` includes the cache read and creation tokens.

Context: `context_used` is the last entry of `usage.iterations` (input + cache read + cache creation + output tokens), `context_window` the largest `modelUsage.*.contextWindow`.

## Background work

Claude's agents and commands can work on after its reply, and Claude replies by itself when one of them ends or a timer goes off (checked by hand on 2.1.355). Every reply lies between a `system`/`init` and a `result`, also one no prompt asked for.

| Line | Meaning |
|---|---|
| `system`/`background_tasks_changed` `{tasks: [{task_id, task_type, description, start_time, ambient?}], waiting_task_ids?}` | All that works in the background, sent at each change. `task_type` is `local_agent`, `local_workflow`, `local_bash`, …; `ambient` ones are Claude's own housekeeping. An agent that waits for a command of its own is only in `waiting_task_ids` |
| `system`/`task_notification` `{tool_use_id, status, summary, summary_is_report?, owned_by_subagent?}` | One of them `completed`, `failed` or was `stopped`. `summary` is the agent's report, or a line about the command |
| `user` with `tool_use_result.status: "async_launched"`, or with `tool_use_result.resumedAgentId` | The call started an agent, or woke one (`SendMessage`) |
| `command_lifecycle` `{command_uuid, state, wakeup_source?}` | A prompt is `queued`, `started` or `completed`. `wakeup_source` says that a timer gave it |

What Bunshn makes of it:

- The turn stays open, and the thread `Working`, until Claude's agents are done and it has replied to them. The call that started an agent stays open too; the report becomes its output. A command does not keep the turn open: a development server may never end.
- A prompt sent meanwhile ends that turn and goes at once. The agents work on, now as part of the new turn.
- A reply that no prompt asked for is a turn of its own. Its user message is `[Bunshn] ` and the reason, such as "A timer went off.".
- A prompt can meet a reply Claude has just begun by itself. It is `queued` then, and the next `result` is not its own.
- Should Claude stay silent after its last agent, the turn ends 5 s later (`CANCEL_GRACE`).

An event of the `Monitor` tool also starts a reply, but no line says why.

## Timers

Claude can set itself timers with its own tools (checked by hand on 2.1.355). They go off only while the process runs, and a missed one is not made up for. The `user` line with the tool's result says when, in `tool_use_result`:

| Tool | `tool_use_result` |
|---|---|
| `CronCreate` | `{"id", "recurring", "durable", "nextFireAt": <Unix ms>}`; a recurring one also has `"maxAgeMs"` (30 days) |
| `CronDelete` | `{"id"}` |
| `ScheduleWakeup` | `{"scheduledFor": <Unix ms>, …}`, an hour ahead at most; `0` after `stop: true` |

Bunshn keeps the last time each one goes off in `threads.timers`, and leaves the process running until then. Timers of `CronCreate` come back with `--resume`, without a line that says so; the one of `ScheduleWakeup` does not.

While it has a timer, Claude holds `.claude/scheduled_tasks.lock` in the project. Snapshots leave that file out (`checkpoint.rs` `EXCLUDE`), so it is no change of the turn and a rewind does not delete it.

## Goals

`/goal <text>` as a user message (2.1.358, tried live; `goal_met.ndjson`, `goal_status.jsonl`). A small model judges after each round, from the conversation only.

- All rounds are one turn. After a round that is not enough comes a `user` line with `goal_not_met: true` and the reason; the next round follows by itself.
- The result does not say whether the goal was met. The session's file does (`~/.claude/projects/*/<session>.jsonl`, `attachment.type == "goal_status"` with `met` or `failed`). Bunshn reads its end; without it the goal is just "over".
- `--max-budget-usd` ends the turn with `error_max_budget_usd`, after the reply that went over. The process then refuses every other prompt, so it is given only to a process started for the goal, with what is left, and the process ends with the goal.
- `CLAUDE_CODE_STOP_HOOK_BLOCK_CAP` limits the rounds: Claude stops after that many and one more.
- `get_usage` answers while a goal works, with what the session has cost so far.
- The goal stays in the session when its turn is interrupted or the process ends, and goes on with the next prompt. So Bunshn sends `/goal clear` first (free, answered at once).
- The model has a tool to set a goal itself: `--disallowedTools SetGoal`, always.

## Suggested prompts

With `--prompt-suggestions` Claude sends `{"type":"prompt_suggestion","suggestion":"..."}` about a second after a `result` (2.1.358, tried live). It is one more request to the thread's model, mostly from the cache, and is in the next `total_cost_usd`. None came after the first two replies of a session. There is no switch for a running process: Bunshn starts it anew for the next prompt, unless something runs in its background.

## Mapping to Bunshn events

| Claude | Bunshn |
|---|---|
| prompt sent | `MessageAppended(User)`, `TurnStarted`, thread `Working` |
| `text_delta` | `EphemeralEvent::TextDelta` (not logged) |
| `assistant` text block | `MessageAppended(Assistant)` with `message_id` = `message.id` |
| `assistant` `tool_use` block | `ToolCallStarted`; a `TodoWrite` block (`input.todos[{content, status: pending, in_progress or completed, activeForm}]`) also gives `PlanUpdated` |
| `user` `tool_result` | `ToolCallFinished` (output cut to 4 KB) |
| `control_request` `can_use_tool` | `ApprovalRequested`, thread `NeedsYou` |
| `AnswerApproval` | `control_response`, `ApprovalResolved`, thread `Working` |
| `can_use_tool` `AskUserQuestion` | `ApprovalRequested` + `QuestionAsked`; `AnswerQuestion` allows with `answers` |
| `result` | `TurnCompleted`, thread `Idle`; neither while background agents work |
| `task_notification` of an agent | `ToolCallFinished` of the call that started it |
| a reply no prompt asked for | `MessageAppended(User)` `[Bunshn] <reason>`, `TurnStarted`, thread `Working` |
| process exit mid-turn | `TurnCompleted { ok: false, error: "claude exited: <stderr tail>" }` |

## Windows

`claude` may be `claude.exe` (this machine) or `claude.cmd`. The server uses `Config::claude_bin`, else `BUNSHN_CLAUDE_BIN`, else the first of `claude.exe`/`claude.cmd`/`claude.bat` found on `PATH`. Children are spawned with `CREATE_NO_WINDOW`.

## One-shot calls

- Defaults (`defaults.rs`): a separate probe of the same kind (`claude -p` stream-json, no session) sends `initialize` then `get_settings`; the `applied` model and effort are the harness defaults (cached 10 min).
- Dictation rewrite (`polish.rs`): `claude -p --tools "" --strict-mcp-config --no-session-persistence --output-format text [--model M] [--effort E]`, prompt on stdin, run in `<data>/polish`.

## Plan limits

`{"type":"control_request","request_id":ID,"request":{"subtype":"get_usage"}}` (2.1.358, tried live; not documented). It runs no model, and a working Claude answers it too. The answer has `subscription_type` and `rate_limits.limits: [{kind, group, percent, percent_precise, resets_at, scope: {model: {display_name}}}]`. `kind` was `weekly_all` or `weekly_scoped` (one model); the 5-hour one was missing on the account that was tried, so its `kind` is not known and `rate_limits.five_hour` stands in for it. Recorded in `tests/fixtures/claude/usage.json`.

- An API key and nobody signed in both answer `rate_limits_available: false`. `initialize` tells them apart: `account.apiKeySource`, or `account.tokenSource: "none"`.
- Only `initialize` names the account (`account.email`, `account.organization`), so the first look starts a Claude; Bunshn keeps a hash of the two.
- After that a thread's running Claude is asked first. Else one is started for the question: 0.8 to 3 s, up to 200 MB while it lasts, 1.2 to 1.6 CPU seconds. `--settings {"disableAllHooks":true}` keeps the user's own `SessionStart` hooks from running, `--strict-mcp-config` their MCP servers.

## Known open issues

- `AskUserQuestion` answers and `control_cancel_request` follow the SDK's documented shape but were not seen in a real run.
- Agents from `initialize` are listed with none marked current; a picked agent applies from the next process start.
