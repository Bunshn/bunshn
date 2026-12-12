# Harness interface review (2026-12-03)

Which programmatic interface each harness should use for Bunshn (long-lived session per thread, streaming, approvals, interrupt, resume, model/effort/agent selection, MCP injection, low RAM, no extra runtimes).

| Harness | Today | Best interface | Change? |
|---|---|---|---|
| Claude Code | CLI `stream-json` + control protocol | same (the Agent SDK and the ACP adapter both wrap it and add Node) | stay, use more of it |
| Codex | `codex app-server` | same (OpenAI's interface for rich clients; `exec --json` has no approvals, codex-acp wraps app-server in Node) | stay, use more of it |
| OpenCode | `opencode acp` | OpenCode HTTP API (`/api/...` + `/api/event` SSE) on a Bunshn-owned server | **switch** |
| Grok Build | `grok agent --no-leader stdio` (ACP) | same (xAI's integration path; headless `-p` has no approvals) | stay, use more of it |

## OpenCode: why ACP is not enough

- `opencode acp` "starts a private OpenCode server for its own use" ([ACP doc](https://opencode.ai/v2/docs/cli/acp/)) and lists only visible primary agents as the `mode` option. On 2.0.6 it shows only `build`/`plan` here: plugin agents (`oh-my-opencode-slim`: orchestrator, oracle, explorer, …) and agents injected through `OPENCODE_CONFIG_CONTENT` do not appear (tested).
- ACP prompts carry text only; there is no way to target a subagent (`@oracle` is an `agent` prompt part in the TUI, not available over ACP).
- The HTTP API has it all ([API doc](https://opencode.ai/docs/api)): `GET /api/agent` (primary and subagents, per `location[directory]`), `POST /api/session`, `POST /api/session/{id}/prompt` (agent attachments, model ref with variant), `POST /api/session/{id}/agent|model`, `GET /api/event` (`session.text.delta`, `session.reasoning.delta`, `session.tool.*`, `permission.asked`, `session.idle`), `…/permission/{requestID}/reply` (`once`/`always`/`reject`), `…/interrupt`, `GET /api/model`.
- Done: `opencode_http.rs`, verified protocol in `opencode-http.md`. ACP stays as a fallback (`BUNSHN_OPENCODE_TRANSPORT=acp`).

## Claude Code: unused control requests

From the Agent SDK's `sdk.d.ts` (0.3.335) and `claude-agent-sdk-python` `query.py`; every SDK method is a `control_request` Bunshn can send itself.

- `initialize` after spawn: returns `commands` (slash commands, skills), `agents` (`.claude/agents`), `models` (with `supportedEffortLevels`), account. Fills `ListModels` and `ListAgents` for Claude.
- Mid-session changes without a restart: `set_model`, `set_permission_mode`, `apply_flag_settings {effortLevel}` (not verified live), `set_max_thinking_tokens`.
- Agents: `--agent NAME` runs the thread as a `.claude/agents` agent (process start only); `--agents JSON` adds agents.
- Thinking deltas (`thinking_delta`) stream as `ReasoningDelta`; `get_context_usage`, `mcp_status`, `--strict-mcp-config` are available.

## Codex: unused app-server methods

From `codex-rs/app-server-protocol` (main).

- `model/list` returns `supportedReasoningEfforts` and `defaultReasoningEffort` per model.
- `collaborationMode/list` + `turn/start.collaborationMode` (experimental; needs `capabilities.experimentalApi`): real Plan mode and presets, fits the Agent select. `multiAgentMode` for subagents (experimental).
- Reasoning deltas `item/reasoning/summaryTextDelta`; `skills/list`; `turn/steer`; `thread/fork`; `thread/revert`; `review/start`; `thread/settings/update`; `config/read`; `mcpServerStatus/list`.

## Grok Build: unused ACP features

From the docs bundled with grok 1.0.98 (`~/.grok/docs/user-guide/14–19`).

- `session/resume` (advertised) instead of `session/load` (no history replay).
- Agent profiles: `_meta.agentProfile` on `session/new`; list from `grok inspect --json` `.agents` (`general-purpose`, `explore`, `plan`, user and project agents). Today Grok threads show no agents.
- `available_commands_update` (likely sent; unverified), `_meta.yoloMode`, `x.ai/session/fork`, `x.ai/rewind/*`.
- Effort levels are `minimal, low, medium, high, xhigh`.
