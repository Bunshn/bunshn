# Harness providers

How Bunshn drives each coding agent. Each page below is checked against its adapter in `crates/bunshn-server/src`.

| Page | Harness | Adapter |
|---|---|---|
| [claude-code.md](claude-code.md) | Claude Code | `claude.rs` |
| [codex.md](codex.md) | Codex | `codex.rs` |
| [opencode-http.md](opencode-http.md) | OpenCode (default transport) | `opencode_http.rs`, `http.rs` |
| [opencode-acp.md](opencode-acp.md) | OpenCode over ACP (fallback, tests) | `acp_adapter.rs`, `opencode.rs` |
| [grok-acp.md](grok-acp.md) | Grok Build | `acp_adapter.rs`, `grok.rs` |
| [antigravity-acp.md](antigravity-acp.md) | Antigravity | `acp_adapter.rs`, `antigravity.rs` |
| [interface-review.md](interface-review.md) | why each interface, what is still unused | |

Shared code: `provider.rs` (the adapter trait), `acp.rs` (JSON-RPC over stdio, also used by Codex), `commands.rs` (completions, Claude models and agents), `defaults.rs` (harness defaults), `polish.rs` (one-shot dictation rewrite).

## Comparison

OpenCode is shown over HTTP. Over ACP (`opencode acp`) it shares Grok's cells for process, start/resume, model, interrupt and deny, but differs:

- Permission policy comes from `OPENCODE_CONFIG_CONTENT`; there is no `_x.ai/yolo_mode_changed`.
- No `_x.ai/exit_plan_mode` plan review.
- Usage, cost and context figures come from `usage_update`, not `_meta.usage`.
- Effort is the `effort` option (category `thought_level`); agents are the `mode` option.

| | Claude Code | Codex | OpenCode (HTTP) | Grok Build (ACP) | Antigravity (ACP) |
|---|---|---|---|---|---|
| Process | `claude -p` stream-json, one per thread | `codex app-server`, **one for all threads** | `opencode serve` on a private port, one per thread | `grok agent --no-leader stdio`, one per thread | `agy acp --stdio`, one per thread |
| Start / resume | `--session-id` / `--resume` | `thread/start` / `thread/resume` | `POST /api/session` / `GET /api/session/{id}` | `session/new` / `session/load` | `session/new` / `session/load` |
| Resume fallback (all with the conversation from Bunshn's log, `handoff.rs`) | new session, same prompt resent | `thread/start` | new session | `session/new` | `session/new` |
| Restart on option change | model, permission, effort, agent | never (all per turn) | model, permission, effort, agent | model, permission, effort, agent | model, permission, effort |
| Model | `--model` | `turn/start.model` | session model ref | `model` config option | `model` config option |
| Effort | `--effort` (all 5 levels) | `turn/start.effort` (max `xhigh`) | nearest model variant | nearest `reasoning_effort` value | nearest `thought_level` value |
| Agent | `--agent` (from `initialize`) | none | primary agent, or `@subagent` mention | session ACP modes, if any | none |
| Permission mode | `--permission-mode` | approval policy + sandbox | config `permission` | `_x.ai/yolo_mode_changed` (+ `plan` mode) | `mode` config option (`default`, `accept-edits`, `auto`, `plan`) + `--dangerously-skip-permissions` |
| Bunshn MCP tools | `--mcp-config` file | `thread/start.config` | config `mcp` | `mcpServers` | `mcpServers` |
| Deny message reaches agent | yes | as the next message | sent (`message`); unverified whether the model sees it | as the next message (plan review: at once) | as the next message |
| Turn after deny | continues | continues | ends (shown as completed) | ends (shown as completed) | continues or ends cleanly (`end_turn`) |
| Questions (all: Bunshn's `ask_user` in sub-threads) | `AskUserQuestion` | `requestUserInput`; async questions after the turn | none | none | none |
| Plans | `TodoWrite`; plan approval via `ExitPlanMode` | `turn/plan/updated` | none | ACP `plan`; `_x.ai/exit_plan_mode` approval | plan artifact in `plan` mode |
| Reasoning | thinking summaries | reasoning deltas (unverified live) | reasoning deltas (unverified live) | `agent_thought_chunk` | `agent_thought_chunk` (if emitted) |
| Usage and cost | per turn; cost from cumulative total | tokens only, cost 0 | tokens and cost per step | `_meta.usage`, cost in ticks | tokens only (`usage`), cost 0 |
| Context bar | yes | yes | yes | no | yes (`usage_update`) |
| Plan limits (`plan.rs`) | control `get_usage` | `account/rateLimits/read` | `GET /api/experimental/usage/limits` | `x.ai/billing` (untried) | `agy -p /usage --output-format json` |
| Message into a running turn | `user` line | `turn/steer` | `POST …/prompt` with `delivery: "steer"` | none: Bunshn interrupts, then sends (OpenCode over ACP: first in the queue) | concurrent `session/prompt` |
| Interrupt | control `interrupt` | `turn/interrupt` | `POST …/interrupt` | `session/cancel` | `session/cancel` |
| Still running 5 s later | process killed | turn abandoned, process kept | server killed | process killed | process killed |

The 5 s grace is `CANCEL_GRACE` in `acp_adapter.rs`, shared by every adapter. In every case the turn then ends as `interrupted`.

## Deny semantics

What happens today when the user denies an approval:

```mermaid
flowchart LR
    D[User denies, optional reply] --> C[Claude: deny + message]
    D --> X[Codex: decline]
    D --> O[OpenCode HTTP: reject + message]
    D --> G[ACP: reject_once]
    C --> K[turn continues]
    X --> K
    O --> E[turn ends, shown as completed]
    G --> E
```

### What Bunshn promises

1. **The deny always reaches the harness.** The tool does not run. Bunshn records `ApprovalResolved` once the harness has the answer; if sending it fails (OpenCode HTTP), the approval stays open to answer again.
2. **The reply goes with it where the harness has a field for it.** Claude (`message`, default `"User denied"`), OpenCode HTTP (`message`; whether the model sees it before the run ends is unverified), Grok's plan review (`feedback`). Codex and ACP permission replies have no such field, so Bunshn queues the reply as the thread's next message.
3. **Whether the turn continues is up to the harness.** Bunshn neither ends nor extends the turn because of a deny. A turn the harness ends after a deny is reported as completed (`ok: true`), never as interrupted or failed.
4. **Closing a turn denies what is still open.** When a turn ends, is interrupted or its process exits, every approval still pending is resolved as denied.
5. **A question deny is a decline.** It sends no answers (Claude: deny; Codex: `{answers: {}}`; an async Codex question just closes).
6. **A key answers only a card that was seen.** Enter and Esc work once the card has been in view for 0.7 s (`ask.rs`). Before that Enter sends what is typed as a message; while the card is out of view it scrolls to it.

### How the UI should word it

| Moment | Wording |
|---|---|
| Hint under the card | "Type a reply and press Enter to deny with feedback" |
| Resolved approval | "Denied" (questions: "Declined"), as today |
| Turn ended by the harness after a deny | the normal end of turn, no error; optionally "{Harness} stopped after the deny" |
