# Antigravity provider via ACP (verified)

Verified against `agy` 1.5.18 on Windows with `gemini-4-hydrogen`. Anonymised transcripts live in `crates/bunshn-server/tests/fixtures/antigravity/`.

Code: `crates/bunshn-server/src/antigravity.rs` defines an `AcpSpec` on top of the shared ACP adapter (`acp_adapter.rs`), the same adapter that OpenCode (ACP) and Grok Build use.

## Process

```
agy [--add-dir DIR ...] acp --stdio [--dangerously-skip-permissions]
```

- Bunshn runs one process per active thread and stops idle processes after 30 minutes.
- Set `BUNSHN_ANTIGRAVITY_BIN` to point to a specific binary; otherwise Bunshn looks up `agy` (`.exe`, `.cmd`, `.bat` on Windows) on `PATH`.
- Sign in once with `agy` or `agy acp --login`. `agy acp` reuses those cached credentials (or `GEMINI_API_KEY` from the environment).
- Project settings (from the docs, not tried): hooks, plugins and tool servers in `.agents` (also `.agent`, `_agents`, `_agent`) of the workspace folder, those above it and those of `--add-dir`. No option leaves them out, and no trust step is described for `agy acp`. `.gemini/config.json` can name a folder with more (`personal_customization_dir`, `{user}` is the user's name), and `plugins.json`, `agents.json` and `workflows.json` in `.agents` can name others; these are followed. So is what an agent's `.md` names under `plugins`, `hooks`, `agents`, `rules` and `skills`: counted from its own folder, with `//` from the top of the repository. Workflows can be JSON and Python, and all are covered. So Bunshn starts it only after a yes (`project_trust/others.rs`), and lists no commands before.
- Passing `--add-dir DIR` before `acp` registers extra project folders and the thread's attachments folder as workspace roots.

## Handshake, model, effort and mode

- `initialize` advertises `loadSession: true`, `promptCapabilities { image: true, audio: false, embeddedContext: true }`, and `sessionCapabilities { resume, close, load, list, additionalDirectories }`.
- `session/new { cwd, mcpServers }` returns `sessionId`, `modes`, `models` and three `configOptions`:
  - `model` (`category: "model"`): base model IDs without effort suffixes (`gemini-4-neon`, `gemini-4-carbon`, `gemini-helium`, `gemini-4-hydrogen`, `gemini-pro-orchestrator-neon`, `gemini-pro-orchestrator`, plus partner models available to the account).
  - `thought_level` (`category: "thought_level"`): `low`, `medium`, `high`, `xhigh` (`Extra`).
  - `mode` (`category: "mode"`): `default`, `accept-edits`, `auto`, `plan`.
- `ListModels` reads the `model` config option. `ListAgents` stays empty because Antigravity's `mode` option selects execution and permission modes rather than custom agents.
- Effort is applied through `session/set_config_option { configId: "thought_level" }` after the model is set.
- `HarnessModels` opens a session in `<data>/polish` without a prompt and says the levels of the current model only: nothing recorded shows that they change with the model (not tried, Antigravity is not installed here).
- Right after `session/new`, `agy acp` emits `available_commands_update` with its slash commands and discovered workspace and global skills, plus an initial `usage_update { used: 0, size }`.
- **Restart triggers:** changing the model, effort, permission mode, or extra project folders restarts the process on the next turn and resumes with `session/load`.

## Permissions and modes

Antigravity maps each Bunshn permission mode cleanly:

| Bunshn mode | How Bunshn sets it | Verified behaviour |
|---|---|---|
| Default | `mode = "default"` | Workspace file edits run automatically (`agy acp` does not accept `--settings` and auto-allows workspace writes in `default` mode); shell commands, MCP calls, web requests and outside-workspace edits ask |
| Accept edits | `mode = "accept-edits"` | Workspace file edits run automatically; shell commands and MCP calls ask |
| Auto | `mode = "auto"` | Skipped automatically if the account or host does not offer `auto`; otherwise runs sandboxed and safe commands automatically |
| Plan | `mode = "plan"` | Agent writes an implementation plan artifact and asks before running commands |
| Bypass | `--dangerously-skip-permissions` | Approves every tool without prompting |

- Because `agy acp` auto-allows workspace writes in `default` mode and does not accept `--settings`, both mode pickers (desktop and phone) call it "Default (edits files)", and the Details card and the `spawn_thread` tool description say so too. Google's ACP page says that `default` asks before edits "per your permission settings"; 1.5.18 did not. Use **Plan** mode when edits must not happen without review.
- `session/request_permission` offers `allow` (`allow_once`) and `deny` (`reject_once`).
- Denying a tool fails that tool call (`status: "failed"`, error message in `rawOutput`) and ends the turn cleanly with `stopReason: "end_turn"`. Because ACP permission replies have no feedback field, any reply that you type with a deny is queued as the thread's next message.
- Bunshn's MCP tools arrive as `mcp_bunshn_<tool>` (single underscores), and those of a shared server as `mcp_bunshn_<server>__<tool>`. The adapter answers the free ones (`list_threads`, `read_thread`, and similar) with `allow_once`. As `mcp_bunshn_x_a__b` can also be the tool `a__b` of another server named `bunshn_x`, one with `__` counts as Bunshn's only if the server it names is shared through Bunshn (`mcp::own_call`). What the name cannot tell: a server named `bunshn_list` with a tool `threads`.
- In Auto, Bunshn itself allows a `run_command` whose `CommandLine` only reads. No other tool and no other field counts. A folder that the call names beside `CommandLine` is not looked at, so the command may read there.
- A child thread in Default counts as Accept edits (`limits.rs`): a parent that asks about edits cannot start one, and the request to start one says that it edits files. For the same reason such an agent cannot switch a main thread in Default to Antigravity (`add_project`, `update_project`).
- If Default, Accept edits or Plan cannot be set on the session, or is not offered, the turn fails before the prompt is sent: the session could be in `auto`. A missing `auto` is skipped.
- A change of the mode applies from the next turn; the running one keeps its own.
- Requests show `CommandLine` first, as that is what runs; any other field is shown beside it.
- `agy acp` does not enforce `--settings` tool denylists per session, so Antigravity cannot be restricted to a per-thread tool allowlist (`limits.rs`). Side chats run in Plan mode, which their card states.

## Turns, steering, cancel and compact

- **Tool calls:** `agy acp` sends `tool_call` already in `status: "in_progress"` with full `rawInput` (using PascalCase keys such as `CommandLine`, `Path`, `Target`, `Replacement`, `Content`). Bunshn emits `ToolCallStarted` right away instead of waiting for a later `tool_call_update`.
- **Tool output:** when `content` is empty on a finished tool call, Bunshn reads `rawOutput` (a plain string on errors, or `rawOutput.output` on completed commands).
- **Messages and usage:** `agent_message_chunk` has no `messageId`, so Bunshn synthesises one per message stretch. `usage_update { used, size }` drives the context bar, and `result.usage` supplies token counts (`inputTokens + cachedReadTokens + cachedWriteTokens` for input, `outputTokens` for output; no cost figure).
- **Steering:** sending a second `session/prompt` while a turn is running steers that turn. `agy acp` resolves the first `session/prompt` right away with `{"stopReason":"end_turn"}` and keeps running until the steered `session/prompt` finishes with the turn's final usage. `AcpAdapter::steer` chains those response waiters so the turn completes once, at the real end.
- **Cancel:** `session/cancel` marks running tools as `failed` and ends the prompt with `stopReason: "cancelled"`. If a turn does not finish within `CANCEL_GRACE` (5 s), Bunshn kills the process.
- **Compact:** sending `/compact` as a prompt compacts the session in place (`stopReason: "end_turn"`) while keeping conversation memory intact.

## Resume and folder moves

- `session/load { sessionId, cwd, mcpServers }` replays history as `user_message_chunk`, `tool_call`, and `agent_message_chunk` notifications (ignored while loading) and restores the conversation across process and server restarts.
- Although `session/load` accepts a new `cwd` without error on `agy` 1.5.18, shell commands still run in the original directory. Bunshn therefore keeps `fork: None`: when a thread moves out of a removed worktree into the main checkout, Bunshn starts a fresh session there and hands over the conversation.
- If `session/load` fails (for example, after a wiped store), Bunshn starts a new session with the conversation handoff.

## One-shot calls, defaults and completions

- **Defaults (`defaults.rs`):** `agy -p /model` prints `<slug>\t<Display Name>` (for example, `gemini-4-neon-high\tGemini Neon (High)`). Bunshn strips the trailing effort suffix so the base model ID and effort level match ACP's `model` and `thought_level` options.
- **Completions (`commands.rs`):** a short-lived `agy acp --stdio` session runs `initialize` and `session/new` in the project folder and reads `available_commands_update`, offering every slash command and skill as `/name`. This starts `agy` in the project folder outside any turn; whether hooks of the repository (`.agents/hooks.json`) run then is untested.
- **Dictation rewrite and commit messages (`polish.rs`):** runs `agy --input-format stream-json --output-format stream-json --disable-slash-commands --settings <deny-all>` in `<data>/polish/antigravity` with the prompt sent on `stdin` as a single `{"event":"user","message":{"content":...}}` line, never on the command line. `--effort` clamps `Max` to `xhigh` (matching the models' supported effort range). Alongside `--settings` (`toolPermission: "strict"` and `permissions.deny` for file, command, URL, and MCP actions), Bunshn writes `<data>/polish/antigravity/.agents/hooks.json` with a `PreToolUse` hook matching `"*"` that denies every tool — including `search_web` and subagent tools that `permissions.deny` does not cover. `agy` ignores a hook whose output it cannot read and lets the call through, so a test runs the hook's command and reads its JSON, and Bunshn refuses a reply whose stream has a tool step without an `error` or a subagent. How a denied call looks in the stream is not documented: if it has no `error`, such a reply is refused too. The final reply is read from the `result` event.

## Plan limits

- **Query (`plan.rs`):** `agy -p /usage --output-format json` returns the account's quota groups (`command.data.groups`) directly without running a model (`num_turns: 0`).
- Each bucket reports `remaining_fraction`, `window` (`"5h"` or `"weekly"`), and `reset_time`. Bunshn converts remaining fraction into used percentage, ignores Unix-epoch-zero reset times (`1970-01-01T00:00:00Z`) that mean a window has not started, and scopes multi-group accounts (such as Gemini vs. Claude and GPT) to the models named in each group.
- What `agy` says of a failure is never shown: clients get Bunshn's own fixed words.
- Antigravity ACP errors do not carry structured limit-stop events. After a failed turn while the session is still running, Bunshn checks `/usage` and shows the limit-stop card if a matching window is full.

## Not used

`session/list`, `session/resume`, `session/fork`, `session/close`, custom agents (`--agent`), and ACP elicitation forms (questions).
