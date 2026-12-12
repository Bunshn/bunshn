# Grok Build provider via ACP (verified)

Verified against `grok` 1.0.97 on Windows, model `grok-4.7-build-fast`, real smoke `real_grok_smoke` passing (text, approval, resume after restart). Transcripts in `crates/bunshn-server/tests/fixtures/grok/` (session ids and paths anonymised, long tool output cut, vendor `_x.ai/*` notifications and `_meta` dropped). Grok Build is open source (xai-org/grok-build); behaviour below was confirmed against its source where noted. Code: `crates/bunshn-server/src/grok.rs` (an `AcpSpec`) on the generic ACP adapter (`acp_adapter.rs`), same as OpenCode (docs/providers/opencode-acp.md).

## Process

```
grok agent --no-leader stdio
```

- One process per thread (as OpenCode). `--no-leader` keeps it a local agent even if the user's config enables the shared leader process.
- `BUNSHN_GROK_BIN` overrides the executable; otherwise `grok(.exe|.cmd|.bat)` on `PATH`. Auth is the cached token in `~/.grok/auth.json` (`authMethods`: `cached_token`, `grok.com`). `grok models` printed "not authenticated" while the agent worked.

## Handshake, model, mode

- `initialize` advertises `loadSession`, `sessionCapabilities {list, resume, close}` and many `_meta` extensions.
- `session/new {cwd, mcpServers:[]}` → `sessionId`, `models` (unstable ACP model API) and `configOptions`: `model` (`grok-4.7`, `grok-4.7-build-fast`, `grok-4.6`, `grok-4.5`) and `reasoning_effort` (`xhigh|high|medium|low`). **No `mode` config option.**
- Model: `session/set_config_option {configId:"model"}` works. Mode: `session/set_config_option "mode"` fails, so the adapter falls back to `session/set_mode {modeId}`: `plan` enters plan mode, any other id (Bunshn sends `default`) leaves it.
- `session/load {sessionId, cwd, mcpServers}` replays history as `session/update` (`user_message_chunk`, `agent_message_chunk`, `tool_call` with final status) before answering; ignored while loading. Verified across processes (the model named the file it created).

## Permissions

Grok seeds its permission mode from config, **including a Claude-compatible `defaultMode`** in `~/.claude/settings.json`. Here that was `auto`, so an LLM classifier approved every tool and no `session/request_permission` reached the client. `_meta {yoloMode, autoMode}` on `session/new` does not override the seed (source: `permission/manager`). What does: the client notification

```json
{"method":"_x.ai/yolo_mode_changed","params":{"yolo_mode":false,"auto_mode":false,"permission_mode":"ask"}}
```

sent after the session opens (applies to every session in the process). Bunshn sends `ask` for Default, Accept edits and Plan, and `yolo_mode:true, permission_mode:"always-approve"` for Bypass. Grok has no accept-edits mode over ACP, so **Accept edits asks for everything**. Built-in read-only commands (`echo`, `git status`, file reads) still run without asking.

`session/request_permission` options: `allow-once` (`allow_once`), `always-allow` (`allow_always`), `reject-once` (`reject_once`), `reject-always` (`reject_always`). As with OpenCode, **rejecting ends the turn** with `stopReason:"cancelled"`; Bunshn reports it as completed.

## Plan mode

In plan mode only the plan file (`<session dir>/plan.md`) may be edited; other edits fail ("file edits are not allowed in plan mode"). When done, the agent sends the request

```json
{"method":"_x.ai/exit_plan_mode","id":0,"params":{"sessionId","toolCallId","planContent":"# ..."}}
```

and waits. Answer `{"outcome":"approved"}`, or `{"outcome":"cancelled","feedback":"..."}` (also `"abandoned"`; wire types in `xai-grok-tools/.../exit_plan_mode/types.rs`). An error answer leaves plan mode on and fails the tool ("client disconnected"). Bunshn shows it as an `ExitPlanMode` approval (input `{plan}`); Allow → approved, Deny → cancelled with the deny message as feedback. After approval Grok sends `current_mode_update` and carries on with the work in the same turn (asking for permissions as usual).

## Updates

Same ACP updates as OpenCode, with these differences:

| | Grok |
|---|---|
| `agent_message_chunk` | **no `messageId`**: Bunshn makes one id per message, ending it at a tool call, plan or turn end |
| `tool_call` | `title` is the tool (`run_terminal_command`, `search_replace`, `write`, `read_file`, ...), `kind` only in `_meta["x.ai/tool"].kind` (`execute`, `edit`, `write`, `read`); later updates carry top-level `kind`. Bunshn names the tool by kind |
| `rawInput` | full on the first `tool_call` (`command`, `file_path`/`old_string`/`new_string`, `content`) |
| cancel | `session/cancel` → `stopReason:"cancelled"`; the running tool stays `in_progress` (Bunshn closes it as failed) |
| usage | not in `result.usage` but `result._meta.usage {inputTokens (includes cache reads), outputTokens, cachedReadTokens, cacheCreationTokens, costUsdTicks}`; 1 USD = 1e10 ticks |
| `agent_thought_chunk` | `ReasoningDelta` |
| extra | `current_mode_update`, `config_option_update`, `session_info_update`, and vendor notifications `_x.ai/session_notification` (`pending_interaction`, `turn_completed`, ...), `_x.ai/mcp/*`, `_x.ai/session/setup` — all ignored |

## Not exposed

`reasoning_effort`, `session/list|resume|close`, images, MCP servers, sandbox profiles, `--agent-profile`.
