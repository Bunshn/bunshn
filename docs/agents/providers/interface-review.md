# Harness interface review (2026-12-03, status updated 2026-12-12)

Which programmatic interface each harness should use for Bunshn (long-lived session per thread, streaming, approvals, interrupt, resume, model/effort/agent selection, MCP injection, low RAM, no extra runtimes). The capability comparison and the deny rules are in `README.md`.

| Harness | Interface now | Why |
|---|---|---|
| Claude Code | CLI `stream-json` + control protocol | the Agent SDK and the ACP adapter both wrap it and add Node |
| Codex | `codex app-server` | OpenAI's interface for rich clients; `exec --json` has no approvals, codex-acp wraps app-server in Node |
| OpenCode | HTTP API (`/api/...` + `/api/event` SSE) on a Bunshn-owned `opencode serve` | switched from `opencode acp` (below); ACP stays as a fallback |
| Grok Build | `grok agent --no-leader stdio` (ACP) | xAI's integration path; headless `-p` has no approvals |
| Antigravity | `agy acp --stdio` (ACP) | Google's native ACP server with approvals, modes, effort, MCP injection, images and steering; headless `stream-json` has no interactive approvals |

## OpenCode: why ACP was not enough

- `opencode acp` "starts a private OpenCode server for its own use" ([ACP doc](https://opencode.ai/v2/docs/cli/acp/)) and lists only visible primary agents as the `mode` option. On 2.0.6 it shows only `build`/`plan` here: plugin agents (`oh-my-opencode-slim`: orchestrator, oracle, explorer, …) and agents injected through `OPENCODE_CONFIG_CONTENT` do not appear (tested).
- ACP prompts carry text only; there is no way to target a subagent (`@oracle` is an `agent` prompt part in the TUI, not available over ACP).
- The HTTP API has it all ([API doc](https://opencode.ai/docs/api)): `GET /api/agent` (primary and subagents, per `location[directory]`), `POST /api/session`, `POST /api/session/{id}/prompt` (agent attachments, model ref with variant), `POST /api/session/{id}/agent|model`, `GET /api/event` (`session.text.delta`, `session.reasoning.delta`, `session.tool.*`, `permission.asked`, `session.idle`), `…/permission/{requestID}/reply` (`once`/`always`/`reject`), `…/interrupt`, `GET /api/model`.
- Done: `opencode_http.rs`, verified protocol in `opencode-http.md`. ACP stays as a fallback (`BUNSHN_OPENCODE_TRANSPORT=acp`).

## Claude Code

Now used: `initialize` (in a short-lived probe per project folder, `commands.rs`) fills `ListCommands`, `ListModels` and `ListAgents`; `get_settings` gives the defaults (`defaults.rs`); `--agent`, `--effort`, `--mcp-config`; thinking deltas with `--thinking-display summarized`.

Still unused, from the Agent SDK's `sdk.d.ts` (0.3.335) and `claude-agent-sdk-python` `query.py` (every SDK method is a `control_request` Bunshn can send itself):

- Mid-session changes without a restart: `set_model`, `set_permission_mode`, `apply_flag_settings {effortLevel}` (not verified live), `set_max_thinking_tokens`. Today an option change restarts the process with `--resume`.
- `--agents JSON` to add agents; `get_context_usage`, `mcp_status`, `--strict-mcp-config` in sessions (only the one-shot polish call uses it).

## Codex

Now used: `model/list` (`ListModels`, defaults), `config/read` (defaults), `skills/list` (completions and `skill` inputs), `turn/start.effort`, `thread/start.config` (Bunshn's MCP server), reasoning deltas.

Still unused, from `codex-rs/app-server-protocol` (main):

- `collaborationMode/list` + `turn/start.collaborationMode` (experimental; needs `capabilities.experimentalApi`): real Plan mode and presets, would fit the Agent select. `multiAgentMode` for subagents (experimental).
- `turn/steer`, `thread/fork`, `thread/revert`, `review/start`, `thread/settings/update`, `mcpServerStatus/list`.

## Grok Build

Now used: `reasoning_effort` config option (effort), `mcpServers` (Bunshn's MCP server), `grok inspect --json` skills (completions), `grok models` (defaults). The agent list shows the session's ACP modes, if Grok reports any.

Still unused, from the docs bundled with grok 1.0.98 (`~/.grok/docs/user-guide/14–19`):

- `session/resume` (advertised) instead of `session/load` (no history replay).
- Agent profiles: `_meta.agentProfile` on `session/new`; list from `grok inspect --json` `.agents` (`general-purpose`, `explore`, `plan`, user and project agents).
- `available_commands_update` (likely sent; unverified), `_meta.yoloMode`, `x.ai/session/fork`, `x.ai/rewind/*`.
- Grok's docs list effort levels `minimal, low, medium, high, xhigh`; the recorded session offered `low, medium, high, xhigh`.

## Antigravity

Now used: `model`, `thought_level` and `mode` config options, `--dangerously-skip-permissions` for Bypass, `--add-dir` for extra folders, `mcpServers` for Bunshn tools (`mcp_bunshn_` prefix), `usage_update` for the context bar, concurrent `session/prompt` for mid-turn steering, `/compact`, `available_commands_update` (completions), `agy -p /model` (defaults), and headless `stream-json` with a deny-all `--settings` override (one-shot polish and commit messages).

Still unused (observed on `agy` 1.5.18):

- `session/resume` (avoids replaying history during load) and `session/fork`.
- Custom agents (`agy agents` and `agy acp --agent`).
- ACP elicitation forms for clarifying questions.
