# OpenCode over its HTTP API

Verified against opencode 2.0.6 on Windows (2026-12-03). Code: `crates/bunshn-server/src/opencode_http.rs`, client `http.rs`; test double `tests/support/fake_opencode.rs`. This is the default OpenCode transport; `BUNSHN_OPENCODE_TRANSPORT=acp` switches back to `opencode acp` (`docs/agents/providers/opencode-acp.md`).

Why not ACP: `opencode acp` lists only `build`/`plan` (no plugin agents, no subagents) and its prompts cannot target a subagent. See `interface-review.md`.

## Process

One private server per active thread:

```
opencode serve --hostname 127.0.0.1 --port 0
  env OPENCODE_SERVER_PASSWORD=<random>      # Basic auth, user "opencode"; 401 without it
  env OPENCODE_CONFIG_CONTENT=<json>         # merged over the user's config
  cwd = the thread's workspace
```

- It picks a free port itself and is ready when stdout prints `… listening on http://127.0.0.1:<port>`, where Bunshn reads it (checked on 2.6.7). The whole start, session included, may take 120 s (`provider::start`).
- `OPENCODE_CONFIG_CONTENT`: `{"permission": {"edit", "bash", "bunshn_*", "external_directory", "bunshn_asks"}, "plugins": [...], "mcp": {"bunshn": {"type": "local", "command": [...], "environment": {"BUNSHN_MCP_TOKEN": ...}}}}`. Permissions follow the thread's mode (table below); `mcp` is left out when the thread's agent access is Off.
- Plugins load after the server listens. `/api/agent` first returns the built-ins (`build, general, explore, plan`), and ~0.7 s later the plugin agents, which may replace `build`. Bunshn polls `GET /api/plugin` until it is non-empty and no plugin's `state.status` is loading, then lists agents.
- **Project settings** (2.6.7, tried): `OPENCODE_CONFIG_PROJECT_DISABLE=1` leaves out `opencode.json(c)`, `.opencode`, project skills and `AGENTS.md`, of the folder and all above it; `OPENCODE_DISABLE_PROJECT_CONFIG=1` is the older name and counts only if the first is not set, so Bunshn sets both. Neither is in the docs. `AGENTS.md` (or `CLAUDE.md` where there is none) then goes along as a file in `instructions`, which adds to the user's own.
- Outside Bypass OpenCode also gets `OPENCODE_FILEWATCHER_DISABLE=1` and `OPENCODE_DISABLE_FILEWATCHER=1` (older name): settings and plugins that change during a turn then count from the next start, where Bunshn looks at a project's settings again (`project_trust.rs`).
- **Restart triggers:** a change of model, permission mode (also a server started for Bypass whose thread has left it), effort, picked agent or the project's other folders (`permission.external_directory`: `{"C:/dir/*": "allow"}`) kills the server at the next turn; the new one resumes the session.
- If the event stream ends, Bunshn kills the server (no turn could finish without events).
- A thread with limits (`Thread.tools`) runs the agent `bunshn-limited`, defined in that config: its rules come last, so they win over the user's (checked on 2.6.5).
- Spec: `GET /openapi.json`.

| Bunshn mode | edit | bash | bunshn_* | web, outside the project, images and videos |
|---|---|---|---|---|
| Default, Plan | ask | ask | ask | ask |
| Accept edits | allow | ask | ask | ask |
| Auto | allow | ask; Bunshn answers for commands that only read (`limits.rs` `only_reads`) | ask | ask |
| Bypass | allow | allow | allow | allow |

`edit`, `bash` and `bunshn_*` are in the inline config, which an agent's own settings come after. The rest are **rules of the session** (`opencode.rs` `session_rules`, checked with 2.6.7): OpenCode applies them after the agent's, so the user's and the project's settings do not lift them.

- Bunshn sets them with `PATCH /api/session/{id} {"permissions": [{action, resource, effect}]}` before the first prompt of each server, on the session and on those of its subagents (`GET /api/session?parentID=`), which keep the rules they were made with. If that fails, the turn fails.
- The rules follow the settings of the thread's main agent: what it denies for everything stays denied, for its subagents too, and what it allows by exception asks. A subagent whose own settings deny more than the main agent's asks instead of refusing. A thread with no web (`Thread.tools`) gets `deny`.
- After a thread in Bypass changes to Plan by itself, the running turn keeps the rules of Bypass.
- Outside the project, these need no ask: the project's other folders, the thread's attachments, `~/.opencode/plan`, and OpenCode's own temporary folder and saved tool output.
- **OpenCode's own tools** for sessions, worktrees and automations are not loaded (`plugins: ["-opencode.tools", "-opencode.tool.automation", …]` in the inline config; the session also denies `opencode_session_*`, `opencode_worktree_*` and `automation_*`). Bunshn has its own for all three, and theirs would not show in the timeline. In every mode `opencode_api` is denied, in the config and in the session: scripts may not call OpenCode's own server API, as Bunshn manages sessions and worktrees itself. With them go `opencode.session.rename`/`move` and the model list tool. Outside Bypass `opencode_artifact_*` is denied too.
- **Code mode** (the script tool `execute`): a call in a script meets the same rules and cards. The timeline shows the script, not each call.
- Tools that plugins and the user's own MCP servers add ask first, except in Bypass (next section).

## Tools of plugins and tool servers

Code: `opencode_asks.rs`; the plugin Bunshn brings along is in `opencode_asks/`.

- **The record:** before every start outside Bypass, Bunshn writes the plugin to `<data>/opencode-asks/` and starts an `opencode serve` of its own with OpenCode's built-in plugins and this one only (empty config and working folders under `<data>/opencode-asks-record/`, no project settings; 15 s at most). The plugin writes down what OpenCode's own tools look like, and the process is ended. No record counts as no check. Checked with 2.7.0.
- **The check:** the real start names the plugin last in `plugins`, with that record. A tool is taken as OpenCode's own if it matches the record. Every other tool, and OpenCode's own that are not on the plugin's quiet list, asks before it runs and also from inside itself. Bunshn's own and shared tools go their usual way. The ask has the action `bunshn_asks` and names the tool.
- **A rule besides:** outside Bypass `bunshn_asks` is `ask` in the inline config and in the rules of the session.
- **Confirmed before the session is opened:** `GET /api/plugin` must list `bunshn.asks`, active, from that folder, with only built-in plugins after it (waits up to 15 s).
- **Fallback:** if it is not in force, OpenCode is used only when there is no plugin but the built-in ones and `GET /api/mcp` lists no server but `bunshn`. An error or an empty answer does not count. Otherwise the start fails with "Bunshn's check for tools of plugins and tool servers did not load in OpenCode, …".
- **While it runs:** on `plugin.updated` Bunshn looks again. A check that failed or is no longer last counts at once, one that the list does not show gets 5 s. If it is lost, the server is ended and a running turn fails with the same sentence.
- **The card:** "Use {tool} from {OpenCode / the tool server NAME / the plugin NAME / a plugin (A, B) / a plugin}?", with the tool's input (a very long one is cut). A yes is sent as `once`. A no ends the run. A card whose question OpenCode has settled itself (`permission.replied`, or a reply that it does not find) closes.
- **Outside a turn:** a subagent can ask after the turn has ended. Its open cards stay when the turn ends, also when a no to the session ends it, and the thread shows that it needs you; what the session itself asks closes with the turn. Every permission question of a known subagent gets a card then (the check's, shell, edit, web), with the same automatic answers as during a turn. Once the last card is gone the thread is idle again, and what was queued is sent, also when the server ended by itself. A question of the check from a session that Bunshn does not know is answered no.
- **Stop:** every open question of the thread is answered no, also without a running turn and for those that come in while it stops; nothing that was queued starts because of it. The cost cap of a goal counts as Stop.
- **Always:** a tool of a tool server goes on Bunshn's list of what is allowed. Of a plugin's, Bunshn remembers the permission mode, origin and tool for the thread, subagents included, until the mode changes or Bunshn's server restarts.
- **What stays open:** what a plugin does outside its tools (hooks, commands, background work) runs with OpenCode's own rights and is not asked about. A plugin that answers OpenCode's permission questions itself is not stopped from doing so.

## Requests (all with header `x-opencode-directory: <workspace, forward slashes>`)

| Use | Request |
|---|---|
| Agents | `GET /api/agent` → `data[{id, name, description?, mode: primary\|subagent\|all, hidden}]` |
| Models | `GET /api/model` → `data[{id, providerID, name, enabled, limit.context, variants[{id}]}]` (Bunshn id `providerID/id`) |
| Plugins | `GET /api/plugin` → `data[{id, source{type, path?, target?}, state.status}]`, in load order; event `plugin.updated` |
| Tool servers | `GET /api/mcp` → `data[{name, status{status, error?}}]` |
| New session | `POST /api/session {title, agent?, model?{providerID, id, variant?}, location{directory}}` → `data{id: ses_…, agent, model}` |
| Resume | `GET /api/session/{id}` |
| Rules | `PATCH /api/session/{id} {permissions}`; subagents' sessions: `GET /api/session?parentID={id}` |
| Switch | `POST /api/session/{id}/agent {agent}`, `POST /api/session/{id}/model {model}` |
| Prompt | `POST /api/session/{id}/prompt {text, agents?[{name, mention{start, end, text}}], skills?[{id, mention}]}`. It returns once queued. |
| Steer | the prompt body with an own `id` (`msg_…`) and `delivery: "steer"`: read before the next step of the running execution (checked with 2.6.7). `DELETE /api/session/{id}/inbox/{msg}` takes it back before an interrupt (from the API description, not tried live) |
| Command | `POST /api/session/{id}/command {name, text}` when the prompt starts with `/name` and `name` is in `GET /api/command` |
| Interrupt | `POST /api/session/{id}/interrupt` → `{interrupted: true}` |
| Permission | `POST /api/session/{sid}/permission/{per_id}/reply {decision: once\|always\|reject, message?}` |

- The location must be in the create body; the header alone gave the wrong directory, and an empty location aborts the run with "shutdown".
- **Resume and fallback:** a stored id starting `ses` is looked up; if the lookup fails, Bunshn creates a new session (the prompt then has the conversation from Bunshn's log in front, `handoff.rs`). On a resumed session Bunshn switches the agent and model when they differ from what is wanted. **Another folder:** a session goes on working in the folder it was made in, whatever folder the server or the request names. When `data.location.directory` is not the thread's folder, Bunshn sends `POST /api/session/{id}/move {"directory"}` (204, also when the old folder is gone; tried on 2.6.7) and reads the session again. One that still names another folder is not used: new session, with the conversation.
- Model: `Thread.model` as a model reference; none keeps OpenCode's default. `ListModels` lists enabled models from `/api/model`.
- Effort is a model variant. The scale is `low`/`minimal`/`none`, `medium`/`default`, `high`, `xhigh`, `max` (the first word the model offers); a level it lacks becomes the next lower one, else its lowest. The variant `persistent` is not a level but the extra mode: it is sent while the thread's switch is on. A `#variant` in a model's name is cut off.
- `HarnessModels`: `/api/model?location[directory]=…` (and `/api/model/default`) of a private server in `<data>/polish`, kept 10 min; a model's `variants` are its levels. With no model picked, the variant is applied to the session's default model after creation.
- Agents: `ListAgents` lists visible agents, primaries first, subagents marked. The current agent is the picked one, else the session's, else the first primary (OpenCode's own rule). Plan mode with no pick selects `plan` if offered.
- A subagent pick keeps the primary agent and sends each prompt as `@name text` with an agent attachment for the mention. In tests the subagent answered directly; with a plugin orchestrator, it may call the `subagent` tool instead.

## Events: `GET /api/event` (SSE, chunked)

Each event is a line `data: {id, type, data, location?, durable?}`, with `: heartbeat` lines between events. Events can arrive twice, so they are de-duplicated by `id` (last 512 kept). A subagent runs in a child session (`session.created` with `parentID`); its tools and permission requests are shown, but its text is not. Events outside a running turn are ignored, but for permission questions of subagents and of the check of plugins' tools.

| Event | Bunshn |
|---|---|
| `session.text.delta {assistantMessageID, ordinal, delta}` | `TextDelta` (message id `amid:ordinal`) |
| `session.text.ended {text}` | `MessageAppended` |
| `session.tool.input.started {id, name}` / `session.tool.called {id, input}` | `ToolCallStarted` (on `called`) |
| `session.tool.success {id, content[{text}]}` / `session.tool.failed {id, error}` | `ToolCallFinished` |
| `permission.asked {id: per_…, sessionID, action, resources, save, metadata.files[{file, patch}], source.id}` | `ApprovalRequested` (tool = action; `diff` = patch, or `files` when there are several; `resources` when the call does not name them); Bunshn's read-only MCP tools are answered `once` at once |
| `session.step.started {agent, model}` | current model |
| `session.step.ended {cost, tokens{input, output, cache{read, write}}}` | summed into `Usage` (input includes cache read and write); context = the last step's input + output, window = the model's `limit.context` |
| `session.step.failed {error{type, message}}` | turn error unless `aborted` |
| `session.execution.succeeded` / `interrupted {reason}` / `failed` | `TurnCompleted` (a rejected permission ends `interrupted` and counts as ok) |
| `session.execution.failed` with an error `provider.*-limit` (not the rate or context ones) | the thread is stopped by a usage limit (from the program's text, not from a real limit) |
| `session.retry.scheduled` for such an error | OpenCode waits by itself: the same card, until the next `session.step.started` |
| `session.reasoning.delta {assistantMessageID, delta}` | `ReasoningDelta` (fields assumed like `session.text.delta`, not verified live) |
| `session.inbox.delivered` | the steered message was read; until then `succeeded` does not end the turn |
| other `session.reasoning.*`, `session.usage.updated`, `session.inbox.*` | ignored |
| todos | none: opencode 2.0.6 has no todo tool or todo event (checked against a real `opencode serve`), so there is no plan |

## Approvals

Allow once → `once`, Always → `always` (a command: `once` each time, from Bunshn's list of what is allowed, `docs/PROTOCOL.md` "What is always allowed"; `workdir` is relative to the session's folder, and no `cd` or variable lasts, seen on 2.7.0), Deny → `reject` (for tools of plugins and tool servers see "Tools of plugins and tool servers"). A web card names the address or the search. **`always` lasts:** OpenCode stores a rule for the whole project, for good, made of the patterns in `save` (for `git status --short` it may be `git status *`), so the card shows them (`always_allow` in `input_json`). **A typed deny reply goes in `message`.** A rejected permission ends the run with `session.execution.interrupted`; Bunshn reports the turn as completed (ok), not interrupted. If the reply POST fails, the approval stays pending so the user can answer again.

Questions: none (OpenCode has no question request here).

## Interrupt

`POST /api/session/{id}/interrupt` (given up after 5 s). A kill timer starts first: if the turn has not ended 5 s after the interrupt (`CANCEL_GRACE`), Bunshn kills the server and the turn ends as interrupted. An interrupt while the server is still starting ends the turn before the prompt is sent.

## One-shot calls

- Defaults (`defaults.rs`): a short-lived `opencode serve` answers `/api/model/default` once providers load. No effort.
- Completions (`commands.rs`): a short-lived `opencode serve` in the project folder: `/api/command` as `/name`, `/api/skill` as `$id`, subagents from `/api/agent` as `@name`.
- Dictation rewrite (`polish.rs`): `opencode run --standalone [-m provider/model[#variant]]` with `OPENCODE_CONFIG_CONTENT={"permission":{"*":"deny"}}`, prompt on stdin, run in `<data>/polish`. A variant needs a model; its word is the model's, else `low`, `medium` or `high`. Never `persistent`: a `#variant` in the model's name is cut off.

## Plan limits

`GET /api/experimental/usage/limits` (2.6.7, tried live): `data: null` when OpenCode is not signed in to its Console, else `budgets: [{limit, spent, coverage: "all" | "models", models, resetsAt}]` in dollars and, with the Go plan, `go: {rolling, weekly, monthly}` with `{percent, limited, resetsAt}` (from the schema, not seen). They count for models of `opencode/` and `opencode-go/` only. A thread's server is asked, else a short-lived one (about 2 s). Recorded in `tests/fixtures/opencode/usage_limits.json`.

## Goals

None in the API description (2.6.7), so Bunshn loops itself (`goalcheck.rs`). Each round is a prompt in the thread's session; at `session.execution.succeeded` the agent's last message is judged by `opencode run --standalone --format json -m <the thread's model>`, in `<data>/polish`, with every permission denied and the question on stdin (about 8 s and 4,500 tokens, most of them OpenCode's own prompt). Its lines: `{"type": "text", "part": {"text"}}` and `{"type": "step_finish", "part": {"cost", "tokens"}}`. The steps of subagents count towards the cap, and at the cap the run is interrupted after the step. On the account tried here every cost was 0, so the tokens counted. A rejected permission ends the run, so it pauses the goal.

## Known open issues

- Whether the model sees a reject `message` before the run ends was not checked.
- Reasoning deltas are not verified live; there are no plans.
