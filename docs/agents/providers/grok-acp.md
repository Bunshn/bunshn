# Grok Build provider via ACP (verified)

Verified against `grok` 1.0.97 on Windows, model `grok-4.7-build-fast`, real smoke `real_grok_smoke` passing (text, approval, resume after restart). Transcripts in `crates/bunshn-server/tests/fixtures/grok/` (session ids and paths anonymised, long tool output cut, vendor `_x.ai/*` notifications and `_meta` dropped). Grok Build is open source (xai-org/grok-build); behaviour below was confirmed against its source where noted. Code: `crates/bunshn-server/src/grok.rs` (an `AcpSpec`) on the generic ACP adapter (`acp_adapter.rs`), same as OpenCode (docs/agents/providers/opencode-acp.md).

## Process

```
grok agent --no-leader stdio
```

- One process per thread (as OpenCode). `--no-leader` keeps it a local agent even if the user's config enables the shared leader process.
- `BUNSHN_GROK_BIN` overrides the executable; otherwise `grok(.exe|.cmd|.bat)` on `PATH`. Auth is the cached token in `~/.grok/auth.json` (`authMethods`: `cached_token`, `grok.com`). `grok models` printed "not authenticated" while the agent worked.

## Handshake, model, mode

- `initialize` advertises `loadSession`, `sessionCapabilities {list, resume, close}` and many `_meta` extensions.
- `session/new {cwd, mcpServers}` → `sessionId`, `models` (unstable ACP model API) and `configOptions`: `model` (`grok-4.7`, `grok-4.7-build-fast`, `grok-4.6`, `grok-4.5`) and `reasoning_effort` (`xhigh|high|medium|low`). **No `mode` config option.** `mcpServers` holds Bunshn's MCP server (stdio, `BUNSHN_MCP_TOKEN` in `env`) unless the thread's agent access is Off.
- Model: `session/set_config_option {configId:"model"}` works; `ListModels` reads the `model` option. Mode: `session/set_config_option "mode"` fails, so the adapter falls back to `session/set_mode {modeId}`: `plan` enters plan mode, any other id (Bunshn sends `default`) leaves it.
- Effort: `session/set_config_option {configId:"reasoning_effort"}` with Bunshn's level, or the next lower one offered, else the lowest (`acp_adapter::pick_effort`: `Max` → `xhigh`), set after the model. `HarnessModels` opens a session in `<data>/polish` without a prompt and says the levels of the current model only: nothing recorded shows that they change with the model (not tried, Grok is not installed here).
- Agents: `ListAgents` shows the session's ACP modes (`modes.availableModes`), if Grok sends any; the recorded handshake has none. Grok's agent profiles (`_meta.agentProfile`, `grok inspect --json` `.agents`) are not used.
- `session/load {sessionId, cwd, mcpServers}` replays history as `session/update` (`user_message_chunk`, `agent_message_chunk`, `tool_call` with final status) before answering; ignored while loading. Verified across processes (the model named the file it created).
- **Resume fallback:** if `session/load` fails with an agent error, Bunshn opens a new session (the prompt then has the conversation from Bunshn's log in front, `handoff.rs`); if the process dies during the load, the turn fails. **Another folder** (from Grok's source, never run): `session/load` finds a session only in the folder it was made in, so Bunshn asks for a copy with `_x.ai/session/fork {sourceSessionId, sourceCwd, newCwd}` and loads the `newSessionId` it answers. When either fails: new session, with the conversation.
- **Restart triggers:** a change of model, permission mode, effort, picked agent or the project's other folders (`grok --add-dir DIR … agent …`: accepted, not tried in a turn) kills the process at the next turn; the new one loads the session.

## Permissions

Grok seeds its permission mode from config, **including a Claude-compatible `defaultMode`** in `~/.claude/settings.json`. Here that was `auto`, so an LLM classifier approved every tool and no `session/request_permission` reached the client. `_meta {yoloMode, autoMode}` on `session/new` does not override the seed (source: `permission/manager`). What does: the client notification

```json
{"method":"_x.ai/yolo_mode_changed","params":{"yolo_mode":false,"auto_mode":false,"permission_mode":"ask"}}
```

sent after the session opens (applies to every session in the process). Bunshn sends `ask` for Default, Accept edits and Plan, `auto_mode:true, permission_mode:"auto"` for Auto (not tried live), and `yolo_mode:true, permission_mode:"always-approve"` for Bypass. A change of the mode is sent to a live session too, except into and out of Plan. Grok has no accept-edits mode over ACP, so **Accept edits asks for everything**. Built-in read-only commands (`echo`, `git status`, file reads) still run without asking.

`session/request_permission` options: `allow-once` (`allow_once`), `always-allow` (`allow_always`), `reject-once` (`reject_once`), `reject-always` (`reject_always`). As with OpenCode, **rejecting ends the turn** with `stopReason:"cancelled"`; Bunshn reports it as completed (ok), not interrupted. ACP's permission outcome has no message field, so **a typed deny reply goes out as the thread's next message**. A tool of a tool server goes on Bunshn's list of what is allowed and gets `allow-once` each time. A command does not: Grok's shell keeps variables, functions, aliases and the folder from one command to the next (`LocalTerminalBackend::new_local_with_persistent_shell` in its source), and the request names none of them. For the rest, "Always allow" is remembered by Grok for the session (the process) and can cover far more than the call it was asked for ("Yes, allow edits in … for this session"), so the card shows the name of that option (`always_allow` in `input_json`). Grok asks for every MCP call; Bunshn answers its own read-only tools `allow_once` without showing an approval.

Questions: Grok has no question request over ACP; Bunshn shows none.

## Plan mode

In plan mode only the plan file (`<session dir>/plan.md`) may be edited; other edits fail ("file edits are not allowed in plan mode"). When done, the agent sends the request

```json
{"method":"_x.ai/exit_plan_mode","id":0,"params":{"sessionId","toolCallId","planContent":"# ..."}}
```

and waits. Answer `{"outcome":"approved"}`, or `{"outcome":"cancelled","feedback":"..."}` (also `"abandoned"`; wire types in `xai-grok-tools/.../exit_plan_mode/types.rs`). An error answer leaves plan mode on and fails the tool ("client disconnected"). Bunshn shows it as an `ExitPlanMode` approval (input `{plan}`); Allow → approved, Deny → cancelled with the deny message as feedback. After approval Grok sends `current_mode_update` and carries on with the work in the same turn (asking for permissions as usual). What Grok does after a cancelled plan was not checked; if the prompt then stops with `cancelled`, Bunshn reports the turn as completed, as for a rejected permission. Plan entries (ACP `plan` updates) give `PlanUpdated`.

## Updates

Same ACP updates as OpenCode, with these differences:

| | Grok |
|---|---|
| `agent_message_chunk` | **no `messageId`**: Bunshn makes one id per message, ending it at a tool call, plan or turn end |
| `tool_call` | `title` is the tool (`run_terminal_command`, `search_replace`, `write`, `read_file`, ...), `kind` only in `_meta["x.ai/tool"].kind` (`execute`, `edit`, `write`, `read`); later updates carry top-level `kind`. Bunshn names the tool by kind |
| `rawInput` | full on the first `tool_call` (`command`, `file_path`/`old_string`/`new_string`, `content`), plus Grok's own `variant`, which Bunshn drops |
| MCP tools | called through `use_tool`: `{tool_name: "server__tool", tool_input}` (Grok's user guide, "MCP servers"). Bunshn shows that tool and its input. With `tool_input_file` or `file` the arguments are in a file, so the card shows the call as it is |
| cancel | `session/cancel` → `stopReason:"cancelled"`; the running tool stays `in_progress` (Bunshn closes it as failed). A turn still running 5 s after the cancel (`CANCEL_GRACE`) is ended by killing the process |
| usage | not in `result.usage` but `result._meta.usage {inputTokens (includes cache reads), outputTokens, cachedReadTokens, cacheCreationTokens, costUsdTicks}`; 1 USD = 1e10 ticks. Bunshn's input = `inputTokens` + `cacheCreationTokens`. **No context figures:** the Grok branch of the usage code sets none, so Grok threads show no context bar |
| `agent_thought_chunk` | `ReasoningDelta` |
| `current_mode_update` | into or out of `plan`: the thread's permission mode |
| extra | `config_option_update`, `session_info_update`, and vendor notifications `_x.ai/session_notification` (`pending_interaction`, `turn_completed`, ...), `_x.ai/mcp/*`, `_x.ai/session/setup` — all ignored |

## Not exposed

`session/list|resume|close`, images, sandbox profiles, agent profiles (`--agent-profile`, `_meta.agentProfile`).

## One-shot calls

- Defaults (`defaults.rs`): `grok models` prints "Default model: <id>"; its name and `reasoning_effort` come from `~/.grok/models_cache.json`.
- Completions (`commands.rs`): `grok inspect --json` `skills`, offered as `/name`.
- Dictation rewrite (`polish.rs`): `grok --tools todo_write --disallowed-tools search_tool,use_tool --disable-web-search --no-subagents --no-memory --permission-mode dontAsk --prompt-file <file> --output-format plain [-m M] [--reasoning-effort E]` in `<data>/polish`. Its effort word is `low`, `medium` or `high` (`XHigh` and `Max` send `high`).

## Plan limits

ACP request `x.ai/billing` after `initialize`, no session needed. From Grok Build's source only, **not tried**: `config: {creditUsagePercent, currentPeriod: {type, end}, monthlyLimit, used}`, `subscription_tier`. Zeros can be left out, so an answer without a percentage is shown as unknown.

Grok's errors do not say that a limit was reached. After a failed turn Bunshn reads the account the same way, and shows the stop card only if it is full.

## Goals

Grok has a `/goal` with a token budget, no number of rounds, and nothing documented on how it reports to an ACP client. **Not tried**, so Bunshn's own loop is used (`goalcheck.rs`, as for OpenCode). The check is the tool-less call of "One-shot calls" with `--output-format json`: `{text, usage: {input_tokens, cache_creation_input_tokens, output_tokens}, total_cost_usd}` (from Grok's user guide, never run; a missing cost counts as none). The cost of a round is known at its end only.

## Known open issues

- A deny ends the turn; a typed reply starts the next one (ACP has no field for it).
- The agent list depends on Grok sending ACP modes, which the recorded handshake does not show.
