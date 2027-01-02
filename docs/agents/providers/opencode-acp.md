# OpenCode provider via ACP (verified)

**Fallback transport.** OpenCode runs over its HTTP API by default (`opencode-http.md`). This ACP path is used only with `BUNSHN_OPENCODE_TRANSPORT=acp` (or `Config.opencode_acp`) and by the `fake-acp` tests.

Verified against `opencode` 2.4.3 (`opencode acp`, default model overridden to `opencode-go/glm-5.3-flash`). Transcripts are in `crates/bunshn-server/tests/fixtures/opencode/` (paths and session ids anonymised, `available_commands_update` and the model list trimmed). The adapter is generic ACP (`acp.rs` JSON-RPC client, `acp_adapter.rs` provider, `opencode.rs` the OpenCode spec), so another ACP agent needs only an `AcpSpec` (binary, args, env, mode mapping).

## Process

```
opencode acp          # JSON-RPC 2.0, one JSON object per line, stdin/stdout
```

- One process per thread, kept alive across turns and stopped after 30 unused minutes (same model as Claude Code). Chosen over one shared process because the permission policy can only be set per process (below), and one thread's kill/restart must not affect others.
- `BUNSHN_OPENCODE_BIN` overrides the executable; otherwise `opencode(.exe|.cmd|.bat)` on `PATH`.
- Unlike Claude, nothing blocks on start-up: Bunshn runs `initialize`, then `session/new` or `session/load`, then the config, then the prompt, inside the turn.

## Handshake

`initialize` params: `{"protocolVersion":1,"clientCapabilities":{},"clientInfo":{...}}`. Bunshn advertises no `fs` or `terminal` capabilities, so OpenCode uses its own tools and never calls `fs/*` or `terminal/*`. Unknown agent requests are answered with `-32601`.

Result `agentCapabilities`: `loadSession: true`, `promptCapabilities {embeddedContext, image}`, `mcpCapabilities {http: true, sse: false}`, `sessionCapabilities {close, delete, fork, list, resume, additionalDirectories}`. `authMethods` lists `opencode-login`; not logged in surfaces as an error on `session/new`.

`session/new` params `{"cwd": <workspace>, "mcpServers": [bunshn]}`: Bunshn's MCP server (stdio, `BUNSHN_MCP_TOKEN` in `env`), or `[]` when the thread's agent access is Off. Result: `sessionId` (`ses_...`) and `configOptions`:

| id | category | values (here) |
|---|---|---|
| `model` | model | ~69 `provider/model` ids (`opencode-go/glm-5.3-flash`, `opencode/claude-haiku-5-5`, ...); current = config default |
| `effort` | thought_level | `none`, `high`, `default` |
| `mode` | mode | `orchestrator` (user plugin default), `build`, `plan` |

## Model and mode selection

- `session/set_config_option {sessionId, configId:"model"|"mode", value}` works and returns the full `configOptions`. `session/set_model` does not exist (`-32601`). `session/set_mode {sessionId, modeId}` also works (`{}`).
- Bunshn maps `Thread.model` to the `model` option (a `provider/model` id; `None` keeps OpenCode's default). An unknown model fails the turn with the agent's message.
- **Modes are OpenCode agents** (upstream `acp/catalog.ts`: primary, non-hidden agents; `session/set_config_option mode` switches the session's agent). Agents are user-configurable and plugins change them, so Bunshn never assumes one exists: it reads the `mode` option from `session/new`/`session/load` (`Request::ListAgents`, which starts a session without a prompt if there is none), the user picks one in the composer (`Request::SetThreadAgent`, stored as `Thread.agent`, cleared on a harness switch), and the pick is set on the next session start. Without a pick, Plan mode selects `plan` if offered, and leaving Plan returns to the first other agent; otherwise the session keeps its default agent.
- `ListModels` reads the session's `model` option (values and current value).
- Effort: the `effort` option (category `thought_level`) is set to the word of Bunshn's level, or of the next lower one offered, else the lowest, after the model (`acp_adapter::pick_effort`; with `none`/`high`/`default` offered, Low → `none`, Medium → `default`, High and up → `high`). `persistent`, the extra mode, is set only while the thread's switch is on. A `#variant` in the model's name is cut off.

## Permissions

By default OpenCode allows edits and shell commands, so no `session/request_permission` ever arrives. Bunshn therefore sets `OPENCODE_CONFIG_CONTENT` (inline config merged over the user's) when it spawns the process:

| Bunshn mode | edit | bash |
|---|---|---|
| Default, Plan | ask | ask |
| Accept edits | allow | ask |
| Bypass | allow | allow |

Bunshn's MCP tools (`bunshn_*`) are `ask` too, `allow` in Bypass; the adapter answers its read-only ones `allow_once` itself. The config also sets `agent.build.disable = false` (see the end of this page).

Over ACP, Bunshn cannot confirm its check for tools of plugins and tool servers (`opencode-http.md`). So outside Bypass the user's plugins are not loaded (`plugins: ["-*", "opencode.*", …]`), and a tool that is not OpenCode's own asks (`permission` begins with `"*": "ask"`; the last rule that fits wins). OpenCode also gets `OPENCODE_FILEWATCHER_DISABLE=1` and `OPENCODE_DISABLE_FILEWATCHER=1`.

The web, what is outside the project, images, videos and OpenCode's own session, worktree and automation tools are handled as over HTTP (`opencode-http.md`), but by the config only, for the `build` and `plan` agents: a rule of one of these actions with `"*"` alone is written as one word, or OpenCode drops the agent's block. Bunshn cannot read the user's settings first here, so what they deny asks instead.

**Restart triggers:** a change of model, permission mode, effort or picked agent kills the process at the next turn; the new one runs `session/load`.

`session/request_permission` (agent request, numeric `id` starting at 0):

```json
{"id":0,"method":"session/request_permission","params":{"sessionId":"ses_..","toolCall":{
  "toolCallId":"chatcmpl-tool-..","name":"shell","title":"echo bunshn","kind":"execute",
  "status":"pending","rawInput":{"command":"echo bunshn","cwd":".."},
  "content":[{"type":"diff","path":"..","oldText":null,"newText":"x"}]},   // edits only
 "options":[{"optionId":"once","kind":"allow_once","name":"Allow once"},
            {"optionId":"always","kind":"allow_always","name":"Always allow"},
            {"optionId":"reject","kind":"reject_once","name":"Reject"}]}}
```

Reply `{"outcome":{"outcome":"selected","optionId":"once"}}` (Bunshn picks by `kind`, not id). `always` is a rule OpenCode keeps for the whole project, for good; over ACP it does not say what the rule covers. A command goes on Bunshn's list instead and gets `once` each time (`docs/PROTOCOL.md` "What is always allowed"). Several requests can be pending at once.

- **Rejecting ends the turn:** the tool update is `failed` ("The user declined...") and the prompt returns `stopReason: "cancelled"`. Bunshn reports that turn as completed (`ok`), not interrupted. The ACP outcome has no message field, so **a typed deny reply goes out as the thread's next message**.
- Questions: none over ACP.
- Requests arrive after `tool_call` and an `in_progress` `tool_call_update` for the same `toolCallId`.

## session/prompt and updates

`session/prompt {sessionId, prompt:[{"type":"text","text":..}]}` returns when the turn ends:
`{"stopReason":"end_turn"|"cancelled"|..., "usage":{inputTokens, outputTokens, totalTokens, thoughtTokens?, cachedReadTokens?}}`. `usage_update` notifications carry `used`, `size` and cumulative `cost {amount, currency}` (0 here).

`session/update` notifications (`params.update.sessionUpdate`):

| kind | Notes | Bunshn |
|---|---|---|
| `agent_message_chunk` | `messageId` (`msg_..`), `content {type:"text", text}`; one id per assistant message | ephemeral `TextDelta`; a `MessageAppended` when the id changes, a tool/plan starts, or the turn ends |
| `agent_thought_chunk` | `messageId` `msg_..:reasoning:0` | `ReasoningDelta` |
| `tool_call` | `toolCallId`, `name` (OpenCode tool: `shell`, `write`, `read`, `execute`, ...), `title`, `kind` (`execute`/`edit`/`read`/`other`), `status:"pending"`, **empty `rawInput`** | tracked, not yet announced |
| `tool_call_update` | `status` `in_progress` (full `rawInput`, real `title`, repeated) then `completed`/`failed`; `content` has the output as `[{type:"content",content:{type:"text",text}}]` or `diff` blocks | first `in_progress` (or permission request) emits `ToolCallStarted`; `completed`/`failed` emits `ToolCallFinished` |
| `plan` | ACP spec: `entries:[{content,priority,status}]` | `PlanUpdated` (not observed; OpenCode here had no todo tool) |
| `session_info_update` | `title` | ignored |
| `available_commands_update` | large list of slash commands | ignored |
| `usage_update` | see above | cost for `Usage` (this turn's share of the cumulative cost); the last `used`/`size` are the context figures |
| `user_message_chunk` | only during `session/load` | ignored |

`input_summary` is `rawInput.command|filePath|path|pattern|url|query`, else `title`.

## Cancel

`session/cancel {sessionId}` (notification) makes the pending prompt return `stopReason:"cancelled"`; the running tool update becomes `failed`. If a permission request is open, OpenCode first sends `$/cancel_request {requestId}`; Bunshn resolves that approval as denied. The process stays usable: the next prompt works (verified). Bunshn reports an interrupted turn as `ok:false, error:"interrupted"`. If the prompt has not returned 5 s after the cancel (`CANCEL_GRACE`), Bunshn kills the process and ends the turn as interrupted. A cancel that arrives while the session is still starting ends the turn before the prompt is sent.

## Resume

`session/load {sessionId, cwd, mcpServers}` works. The agent first **replays the whole history as `session/update` notifications** (`user_message_chunk`, `agent_message_chunk`, `tool_call`, ...), then answers with `configOptions` whose current values (model, mode) are those of the stored session. Bunshn ignores all updates while a load is in flight. Bunshn stores the session id on the thread (`threads.session_id`) and loads it after a server restart or process restart; if the load fails with an agent error (agent forgot the session), or the agent does not advertise `loadSession`, it starts a new session, and the prompt has the conversation from Bunshn's log in front (`handoff.rs`). Verified end to end against the real agent (it remembered a word across processes).

Switching a thread's harness starts a new session, whose first prompt has the conversation from Bunshn's log in front (`handoff.rs`). So does a move to another folder: over ACP nothing can move a session.

## Known open issues

- A deny ends the turn; a typed reply starts the next one (see Permissions).
- ACP `plan` updates were never observed from OpenCode, so `PlanUpdated` is untested against the real agent.
- Plugin agents and subagents are not listed over ACP, so they cannot be picked (see Custom agent setups).

## Not used

`session/list|fork|close`, images and embedded context in prompts, `available_commands_update`. ACP cannot list plugin agents or subagents, nor target a subagent; that is why the HTTP API became the default (`interface-review.md`).

## Custom agent setups

Example: OpenCode v2.0.6 with the `oh-my-opencode-slim` plugin, whose config disables the built-in `build` agent. This OpenCode's ACP still offers modes `build` (current) and `plan`, so prompts on the default fail with `-32603 Internal service failure` (opencode.log: `AgentNotFoundError: Agent not found: "build"`) and OpenCode never answers `session/cancel` while stuck. With the agent picker the user selects `plan` and turns work. The plugin's own agents (`orchestrator`, from `opencode debug agents`) are not offered over ACP by this version, so they cannot be picked. `set_config_option mode=orchestrator` answers "mode not found". Stop now works regardless: an agent that has not ended a cancelled turn after 5 s is killed and the turn ends as interrupted.

## Disabled `build` agent (OpenCode 2.0.6)

`opencode acp` starts sessions on `build` and does not load plugin agents (`session/set_mode` to a plugin agent fails with "mode not found"). With `agent.build.disable: true` in the user's config (e.g. oh-my-opencode-slim setups), the session has no agent: OpenCode logs `AgentNotFoundError: Agent not found: "build"` and `session/prompt` never answers. Bunshn's `OPENCODE_CONFIG_CONTENT` therefore sets `agent.build.disable = false` for its own sessions.

In Bypass, other MCP tools from `mcpServers` run without a permission request; in the other modes they ask (Permissions).
