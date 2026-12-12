# Codex provider via `codex app-server` (verified)

Verified against `codex-cli` 0.172.0 on Windows with a ChatGPT (free) login, model `gpt-6-luna`. Transcripts are in `crates/bunshn-server/tests/fixtures/codex/` (ids and paths anonymised; MCP start-up, rate-limit and account notifications dropped). Schemas: `codex app-server generate-json-schema --out DIR` (v2 bundle). Code: `crates/bunshn-server/src/codex.rs`, JSON-RPC client shared with ACP (`acp.rs`).

**Status:** fake-tested; the real smoke (`real_codex_smoke`) is deferred because the ChatGPT subscription lapsed. Open issue from the last real run below.

## Process

```
codex app-server      # JSON-RPC 2.0 without the "jsonrpc" field, one JSON object per line
```

- **One process for every Codex thread** (unlike Claude/OpenCode/Grok). Model, approval policy and sandbox are per-turn parameters, so option changes need no restart, and one process keeps memory low. A Codex thread is opened in the process on its first turn (`thread/start` or `thread/resume`) and stays loaded until the process exits. If the process dies, its running turns fail ("codex exited: <stderr tail>") and the next turn starts a new one and resumes.
- `BUNSHN_CODEX_BIN` overrides the executable; otherwise `codex(.exe|.cmd|.bat)` on `PATH`.

## Handshake and threads

- `initialize {clientInfo:{name,title,version}}` → `{userAgent, codexHome, platformFamily, platformOs}`, then the `initialized` notification.
- `thread/start {cwd, model?, approvalPolicy, approvalsReviewer:"user", sandbox}` → `{thread:{id,...}, model, ...}`. The thread id is stored as the Bunshn session id.
- `thread/resume {threadId, excludeTurns:true, cwd, ...same options}` works across processes (verified: the model remembered the previous turn). Without `excludeTurns` the server warns that full-history hydration is deprecated. A failed resume starts a new thread.
- **`approvalsReviewer` must be `"user"`**: the default `auto_review` lets a Codex reviewer model approve requests itself (`item/autoApprovalReview/*`, `guardianWarning`) and no approval reaches Bunshn.
- The user's `~/.codex/config.toml` default model applies when `Thread.model` is `None`; here it was a model the account may not use, so the turn failed with `error {codexErrorInfo:"modelNotFound"}` then `turn/completed status:"failed"` (fixture `model_error`).

## Turns

`turn/start {threadId, input:[{type:"text",text,text_elements:[]}], cwd, model?, approvalPolicy, approvalsReviewer, sandboxPolicy:{type}}` → `{turn:{id,status:"inProgress"}}`; the turn ends with the `turn/completed {turn:{id,status,error}}` notification (`completed` | `interrupted` | `failed`).

| Bunshn mode | approvalPolicy | sandbox / sandboxPolicy.type |
|---|---|---|
| Default | `untrusted` | `read-only` / `readOnly` |
| Accept edits | `untrusted` | `workspace-write` / `workspaceWrite` |
| Plan | `never` | `read-only` / `readOnly` |
| Bypass | `never` | `danger-full-access` / `dangerFullAccess` |

Notifications (all carry `threadId`; the adapter routes by it):

| method | Bunshn |
|---|---|
| `item/agentMessage/delta {itemId, delta}` | ephemeral `TextDelta` (message id = item id) |
| `item/completed` `agentMessage {id, text}` | `MessageAppended` with the full text |
| `item/started` `commandExecution {id, command, commandActions, cwd}` | `ToolCallStarted` `shell`; summary = the single `commandActions[].command` (the raw `command` is wrapped in `pwsh.exe -Command '…'` on Windows) |
| `item/started` `fileChange {id, changes:[{path, kind, diff}]}` | `ToolCallStarted` `patch`; input `{path, diff, changes}` (unified diff) |
| `item/started` `mcpToolCall` / `dynamicToolCall` / `webSearch` / `imageView` | `ToolCallStarted` `server.tool` / tool / `websearch` / `view` |
| `item/completed` tool items | `ToolCallFinished`, ok = `status:"completed"`; output = `aggregatedOutput` or the diffs; `declined` → failed |
| `turn/plan/updated {plan:[{step,status}]}` | `PlanUpdated` (not observed yet) |
| `thread/tokenUsage/updated {tokenUsage:{last,total}}` | `last` is one model call; their sum is the turn's `Usage` (cost unknown, 0) |
| `error {error:{message}, willRetry}` | the turn's error text when not retried |
| `serverRequest/resolved {requestId}` | an approval still open for that request is resolved as denied |
| `item/reasoning/summaryTextDelta` / `item/reasoning/textDelta {itemId, delta}` | `ReasoningDelta` (not verified live) |
| `userMessage`/`reasoning` items, `thread/status/changed`, `turn/diff/updated`, `item/commandExecution/outputDelta`, other `item/reasoning/*` | ignored |

On Windows the model mostly writes files with shell commands (`Set-Content`), not `apply_patch`; ask it explicitly for the patch tool to see `fileChange`.

## Approvals

Server requests (numeric `id` from 0):

- `item/commandExecution/requestApproval {itemId, command, commandActions, cwd, reason?, availableDecisions}` → `{"decision": "accept" | "acceptForSession" | "decline" | "cancel"}`. `availableDecisions` listed only `accept`, `acceptWithExecpolicyAmendment` and `cancel`, but `decline` and `acceptForSession` are accepted.
- `item/fileChange/requestApproval {itemId, reason?, grantRoot?}` → same decisions minus the amendment. The paths and diff come from the `fileChange` item already started.

Bunshn: Allow once → `accept`, Always → `acceptForSession`, Deny → `decline`. **Declining does not end the turn**: the item completes `declined` and the model carries on (fixtures `approval_deny`, `edit_deny`). `item/tool/requestUserInput` (params `{threadId, turnId, itemId, isBlocking, questions: [{id, header, question, isOther, isSecret, options: [{label, description}] | null}]}`, from `codex app-server generate-json-schema`) becomes `ApprovalRequested` (tool `request_user_input`) plus `QuestionAsked` (no multi-select; free text when `isOther` or there are no options); `AnswerQuestion` replies `{answers: {<question id>: {answers: [...]}}}`, a deny replies `{answers: {}}` (fixture `question`). **A real Codex (0.177.1, checked with gpt-6-luna) never sends it**, not even in Plan mode with `capabilities.experimentalApi` (the request is in the stable schema, so the flag does not gate it; the `default_mode_request_user_input` feature did not change anything either). It asks asynchronously instead: a final `agentMessage` with `delivery: "async"` and `questions: [{title, options: [string] | null}]` (`AsyncUserInputQuestion`), then the turn completes. Bunshn opens a question approval after `TurnCompleted` (thread Needs you; free text always allowed); `AnswerQuestion` sends "question: answer" lines as the next prompt, `Deny` or a typed prompt closes it (fixture `async_question`). Other server requests (`mcpServer/elicitation/request`, `item/permissions/requestApproval`, auth refresh) are answered `-32601`.

## Interrupt

`turn/interrupt {threadId, turnId}` → `{}`, then `turn/completed status:"interrupted"`. A command running at the time never gets `item/completed`; Bunshn closes open tools as failed. An interrupt that arrives before `turn/start` has answered is sent once the turn id is known.

## Open issue (real run, before deferral)

In `real_codex_smoke` (Default mode) the first `Set-Content` failed with "Access … denied" (read-only sandbox); the model retried "with elevated write access", Bunshn approved, the item completed ok with empty output, but `bunshn.txt` did not exist afterwards. The earlier hand probe (same mode, but no per-turn `sandboxPolicy`) did create the file. Suspect: the per-turn `sandboxPolicy {type:"readOnly"}` keeps the escalated command sandboxed on Windows. To check when Codex is available again: drop `sandboxPolicy` from `turn/start` unless the mode changed, or pass the escalation through.

## Not used

`turn/steer`, `thread/fork`, `review/start`, `model/list` (the desktop uses a static list: `gpt-6-luna`, `gpt-5.6-terra`, `gpt-5.6-luna`), reasoning effort, images, MCP configuration.
