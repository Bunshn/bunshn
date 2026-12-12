# OpenCode over its HTTP API

Verified against opencode 2.0.6 on Windows (2026-12-03). Code: `crates/bunshn-server/src/opencode_http.rs`, client `http.rs`; test double `tests/support/fake_opencode.rs`. `BUNSHN_OPENCODE_TRANSPORT=acp` switches back to `opencode acp` (`docs/providers/opencode-acp.md`).

Why not ACP: `opencode acp` lists only `build`/`plan` (no plugin agents, no subagents) and its prompts cannot target a subagent. See `interface-review.md`.

## Process

One private server per active thread, like the ACP path:

```
opencode serve --hostname 127.0.0.1 --port <free port>
  env OPENCODE_SERVER_PASSWORD=<random>      # Basic auth, user "opencode"; 401 without it
  env OPENCODE_CONFIG_CONTENT=<json>         # merged over the user's config
  cwd = the thread's workspace
```

- Ready when stdout prints `… listening on http://127.0.0.1:<port>`.
- `OPENCODE_CONFIG_CONTENT`: `{"permission": {"edit", "bash", "bunshn_*"}, "mcp": {"bunshn": {"type": "local", "command": [...], "environment": {"BUNSHN_MCP_TOKEN": ...}}}}`. Permission values follow the thread's mode (as in the ACP spec).
- Plugins load after the server listens. `/api/agent` first returns the built-ins (`build, general, explore, plan`), and ~0.7 s later the plugin agents, which may replace `build`. Bunshn polls `GET /api/plugin` until it is non-empty and no plugin's `state.status` is loading, then lists agents.
- A change of model, mode, effort or agent restarts the process on the next turn; the session is resumed.
- Spec: `GET /openapi.json`.

## Requests (all with header `x-opencode-directory: <workspace, forward slashes>`)

| Use | Request |
|---|---|
| Agents | `GET /api/agent` → `data[{id, name, description?, mode: primary\|subagent\|all, hidden}]` |
| Models | `GET /api/model` → `data[{id, providerID, name, enabled, limit.context, variants[{id}]}]` (Bunshn id `providerID/id`) |
| Plugins | `GET /api/plugin` → `data[{id, state.status}]` |
| New session | `POST /api/session {title, agent?, model?{providerID, id, variant?}, location{directory}}` → `data{id: ses_…, agent, model}` |
| Resume | `GET /api/session/{id}` (404 → create) |
| Switch | `POST /api/session/{id}/agent {agent}`, `POST /api/session/{id}/model {model}` |
| Prompt | `POST /api/session/{id}/prompt {text, agents?[{name, mention{start, end, text}}]}`. It returns once queued. |
| Interrupt | `POST /api/session/{id}/interrupt` → `{interrupted: true}` |
| Permission | `POST /api/session/{sid}/permission/{per_id}/reply {decision: once\|always\|reject, message?}` |

- The location must be in the create body; the header alone gave the wrong directory, and an empty location aborts the run with "shutdown".
- Effort is a model variant (`low … max`); Bunshn picks the nearest one the model offers.
- A subagent pick keeps the primary agent and sends each prompt as `@name text` with an agent attachment for the mention. In tests the subagent answered directly; with a plugin orchestrator, it may call the `subagent` tool instead.

## Events: `GET /api/event` (SSE, chunked)

Each event is a line `data: {id, type, data, location?, durable?}`, with `: heartbeat` lines between events. Events can arrive twice, so they are de-duplicated by `id`. A subagent runs in a child session (`session.created` with `parentID`); its tools and permission requests are shown, but its text is not.

| Event | Bunshn |
|---|---|
| `session.text.delta {assistantMessageID, ordinal, delta}` | `TextDelta` (message id `amid:ordinal`) |
| `session.text.ended {text}` | `MessageAppended` |
| `session.tool.input.started {id, name}` / `session.tool.called {id, input}` | `ToolCallStarted` (on `called`) |
| `session.tool.success {id, content[{text}]}` / `session.tool.failed {id, error}` | `ToolCallFinished` |
| `permission.asked {id: per_…, sessionID, action, resources, metadata.files[{file, patch}], source.id}` | `ApprovalRequested` (tool = action; `diff` = patch); Bunshn's read-only MCP tools are answered `once` at once |
| `session.step.started {agent, model}` | current model |
| `session.step.ended {cost, tokens{input, output, cache{read, write}}}` | summed into `Usage`; context = the last step's input + output |
| `session.step.failed {error{type, message}}` | turn error unless `aborted` |
| `session.execution.succeeded` / `interrupted {reason}` / `failed` | `TurnCompleted` (a rejected permission ends `interrupted` and counts as ok) |
| `session.reasoning.delta {assistantMessageID, delta}` | `ReasoningDelta` (fields assumed like `session.text.delta`, not verified live) |
| other `session.reasoning.*`, `session.usage.updated`, `session.inbox.*` | ignored |
| todos | none: opencode 2.0.6 has no todo tool or todo event (checked against a real `opencode serve`), so there is no plan |
