# OpenCode provider via ACP (verified)

Verified against `opencode` 2.4.3 (`opencode acp`, default model overridden to `opencode-go/glm-5.3-flash`). Transcripts are in `crates/tern-server/tests/fixtures/opencode/` (paths and session ids anonymised, `available_commands_update` and the model list trimmed). The adapter is generic ACP (`acp.rs` JSON-RPC client, `acp_adapter.rs` provider, `opencode.rs` the OpenCode spec), so another ACP agent needs only an `AcpSpec` (binary, args, env, mode mapping).

## Process

```
opencode acp          # JSON-RPC 2.0, one JSON object per line, stdin/stdout
```

- One process per thread, kept alive across turns (same model as Claude Code). Chosen over one shared process because the permission policy can only be set per process (below), and one thread's kill/restart must not affect others.
- `TERN_OPENCODE_BIN` overrides the executable; otherwise `opencode(.exe|.cmd|.bat)` on `PATH`.
- Unlike Claude, nothing blocks on start-up: Tern runs `initialize`, then `session/new` or `session/load`, then the config, then the prompt, inside the turn.

## Handshake

`initialize` params: `{"protocolVersion":1,"clientCapabilities":{},"clientInfo":{...}}`. Tern advertises no `fs` or `terminal` capabilities, so OpenCode uses its own tools and never calls `fs/*` or `terminal/*`. Unknown agent requests are answered with `-32601`.

Result `agentCapabilities`: `loadSession: true`, `promptCapabilities {embeddedContext, image}`, `mcpCapabilities {http: true, sse: false}`, `sessionCapabilities {close, delete, fork, list, resume, additionalDirectories}`. `authMethods` lists `opencode-login`; not logged in surfaces as an error on `session/new`.

`session/new` params `{"cwd": <project path>, "mcpServers": []}` (Tern passes none). Result: `sessionId` (`ses_...`) and `configOptions`:

| id | category | values (here) |
|---|---|---|
| `model` | model | ~69 `provider/model` ids (`opencode-go/glm-5.3-flash`, `opencode/claude-haiku-5-5`, ...); current = config default |
| `effort` | thought_level | `none`, `high`, `default` |
| `mode` | mode | `orchestrator` (user plugin default), `build`, `plan` |

## Model and mode selection

- `session/set_config_option {sessionId, configId:"model"|"mode", value}` works and returns the full `configOptions`. `session/set_model` does not exist (`-32601`). `session/set_mode {sessionId, modeId}` also works (`{}`).
- Tern maps `Thread.model` to the `model` option (a `provider/model` id; `None` keeps OpenCode's default) and `PermissionMode::Plan` to mode `plan`, every other mode to `build`. An unknown model fails the turn with the agent's message.
- The model list is not yet fetched from `configOptions`; the desktop offers a short static list.

## Permissions

By default OpenCode allows edits and shell commands, so no `session/request_permission` ever arrives. Tern therefore sets `OPENCODE_CONFIG_CONTENT` (inline config merged over the user's) when it spawns the process:

| Tern mode | edit | bash |
|---|---|---|
| Default, Plan | ask | ask |
| Accept edits | allow | ask |
| Bypass | allow | allow |

Changing the permission mode or model restarts the process on the next turn (then `session/load`).

`session/request_permission` (agent request, numeric `id` starting at 0):

```json
{"id":0,"method":"session/request_permission","params":{"sessionId":"ses_..","toolCall":{
  "toolCallId":"chatcmpl-tool-..","name":"shell","title":"echo tern","kind":"execute",
  "status":"pending","rawInput":{"command":"echo tern","cwd":".."},
  "content":[{"type":"diff","path":"..","oldText":null,"newText":"x"}]},   // edits only
 "options":[{"optionId":"once","kind":"allow_once","name":"Allow once"},
            {"optionId":"always","kind":"allow_always","name":"Always allow"},
            {"optionId":"reject","kind":"reject_once","name":"Reject"}]}}
```

Reply `{"outcome":{"outcome":"selected","optionId":"once"}}` (Tern picks by `kind`, not id). `always` is remembered by OpenCode for the session. Several requests can be pending at once.

- **Rejecting ends the turn:** the tool update is `failed` ("The user declined...") and the prompt returns `stopReason: "cancelled"`. Tern reports that turn as completed (`ok`), like Claude's deny.
- Requests arrive after `tool_call` and an `in_progress` `tool_call_update` for the same `toolCallId`.

## session/prompt and updates

`session/prompt {sessionId, prompt:[{"type":"text","text":..}]}` returns when the turn ends:
`{"stopReason":"end_turn"|"cancelled"|..., "usage":{inputTokens, outputTokens, totalTokens, thoughtTokens?, cachedReadTokens?}}`. `usage_update` notifications carry `used`, `size` and cumulative `cost {amount, currency}` (0 here).

`session/update` notifications (`params.update.sessionUpdate`):

| kind | Notes | Tern |
|---|---|---|
| `agent_message_chunk` | `messageId` (`msg_..`), `content {type:"text", text}`; one id per assistant message | ephemeral `TextDelta`; a `MessageAppended` when the id changes, a tool/plan starts, or the turn ends |
| `agent_thought_chunk` | `messageId` `msg_..:reasoning:0` | ignored |
| `tool_call` | `toolCallId`, `name` (OpenCode tool: `shell`, `write`, `read`, `execute`, ...), `title`, `kind` (`execute`/`edit`/`read`/`other`), `status:"pending"`, **empty `rawInput`** | tracked, not yet announced |
| `tool_call_update` | `status` `in_progress` (full `rawInput`, real `title`, repeated) then `completed`/`failed`; `content` has the output as `[{type:"content",content:{type:"text",text}}]` or `diff` blocks | first `in_progress` (or permission request) emits `ToolCallStarted`; `completed`/`failed` emits `ToolCallFinished` |
| `plan` | ACP spec: `entries:[{content,priority,status}]` | `PlanUpdated` (not observed; OpenCode here had no todo tool) |
| `session_info_update` | `title` | ignored |
| `available_commands_update` | large list of slash commands | ignored |
| `usage_update` | see above | cost for `Usage` |
| `user_message_chunk` | only during `session/load` | ignored |

`input_summary` is `rawInput.command|filePath|path|pattern|url|query`, else `title`.

## Cancel

`session/cancel {sessionId}` (notification) makes the pending prompt return `stopReason:"cancelled"`; the running tool update becomes `failed`. If a permission request is open, OpenCode first sends `$/cancel_request {requestId}`; Tern resolves that approval as denied. The process stays usable: the next prompt works (verified). Tern reports an interrupted turn as `ok:false, error:"interrupted"`.

## Resume

`session/load {sessionId, cwd, mcpServers}` works. The agent first **replays the whole history as `session/update` notifications** (`user_message_chunk`, `agent_message_chunk`, `tool_call`, ...), then answers with `configOptions` whose current values (model, mode) are those of the stored session. Tern ignores all updates while a load is in flight. Tern stores the session id on the thread (`threads.session_id`) and loads it after a server restart or process restart; if the load fails (agent forgot the session) it starts a new session. Verified end to end against the real agent (it remembered a word across processes).

Switching a thread's harness clears the stored session id and records a "Switched to X" system message; context does not carry over.

## Not used

`opencode serve` (HTTP + SSE) was not needed: ACP covers streaming, tools, approvals, cancel and resume. Not exposed yet: `effort` option, `session/list|fork|close`, images and embedded context in prompts, MCP servers.

## Known environment issue

On the a test machine host (OpenCode v2.0.6 with the `oh-my-opencode-slim` plugin), ACP still advertises modes `build`/`plan` with `build` current, but the plugin removes the `build` agent: every `session/prompt` fails with `-32603 Internal service failure` (opencode.log: `AgentNotFoundError: Agent not found: "build"`). `opencode run` is unaffected (it uses the plugin's default agent). Tern cannot pick a valid agent because none is offered. Workaround for tests: start the server with `XDG_CONFIG_HOME` pointing at an empty directory (auth lives in the data dir, so it still works); then `real_opencode_smoke` passes. Upgrading OpenCode (the other host ran 2.4.3, which listed the plugin's `orchestrator` mode) is the likely real fix.
