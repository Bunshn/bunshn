# Codex provider via `codex app-server` (verified)

Verified against `codex-cli` 0.172.0 on Windows with a ChatGPT (free) login, model `gpt-6-luna`. Transcripts are in `crates/bunshn-server/tests/fixtures/codex/` (ids and paths anonymised; MCP start-up, rate-limit and account notifications dropped). Schemas: `codex app-server generate-json-schema --out DIR` (v2 bundle). Code: `crates/bunshn-server/src/codex.rs`, JSON-RPC client shared with ACP (`acp.rs`).

**Status:** fake-tested; the real smoke (`real_codex_smoke`) is deferred because the ChatGPT subscription lapsed. Open issue from the last real run below.

## Process

```
codex app-server      # JSON-RPC 2.0 without the "jsonrpc" field, one JSON object per line
```

- **One process for every Codex thread** (unlike Claude/OpenCode/Grok). Model, approval policy and sandbox are per-turn parameters, so option changes need no restart, and one process keeps memory low. A Codex thread is opened in the process on its first turn (`thread/start` or `thread/resume`). A thread unused for 30 minutes is closed (`thread/unsubscribe`, after which Codex unloads it), unless a command of its is still running; the process ends with its last thread. If the process dies, its running turns fail ("codex exited: <stderr tail>") and the next turn starts a new one and resumes.
- `BUNSHN_CODEX_BIN` overrides the executable; otherwise `codex(.exe|.cmd|.bat)` on `PATH`.

## Handshake and threads

- `initialize {clientInfo:{name,title,version}}` → `{userAgent, codexHome, platformFamily, platformOs}`, then the `initialized` notification.
- `thread/start {cwd, model?, approvalPolicy, approvalsReviewer:"user", sandbox, config?}` → `{thread:{id,...}, model, ...}`. The thread id is stored as the Bunshn session id. `config` carries Bunshn's MCP server (`mcp_servers.bunshn`: command, args, `BUNSHN_MCP_TOKEN`, `tool_timeout_sec` 660); it is left out when the thread's agent access is Off.
- `thread/resume {threadId, excludeTurns:true, cwd, ...same options}` works across processes (verified: the model remembered the previous turn). Without `excludeTurns` the server warns that full-history hydration is deprecated.
- **Trust** (0.180.0, tried): `config.projects.{folder}.trust_level` says "trusted" or "untrusted" for the thread's folder, every folder above it and a worktree's main checkout (`project_trust/others.rs`). Without it, bypass has Codex write "trusted" into the user's `config.toml`. On Windows the keys must be in small letters, or an older yes there wins. "untrusted" also leaves out `AGENTS.md`, which Bunshn then adds with `thread/inject_items` as a message of the user's side, once for each Codex thread, also over a restart of Bunshn (tried: it stays over a resume), and again only after a compaction. Skills in `.agents/skills` are still listed, and one named with `$` is read (tried). So without a yes, where the project has skills, `config.skills.include_instructions=false` goes with the thread (tried, `real_codex_is_told_of_no_skill`): no skill of any kind is listed, also not to sub-agents; a `skill` input still arrives; the user's `config.toml` is unchanged; a resumed thread hears that skills are no longer listed, but keeps an older list in its history. In a worktree the skills of the main checkout are not listed (tried). A worktree takes `.codex/hooks.json` of the main checkout. After `thread/unsubscribe` a thread stays loaded for long (over 25 s, tried), and its tool servers run on. `thread/archive` ends both at once, also without a turn, and after `thread/unarchive` it resumes with the new word. So Bunshn does that, and ends the agents below it, when a yes is taken back or changes. If Codex does not end it, the turn fails, or the process is ended. A thread that is stopped before `thread/start` has answered is ended once it does. A thread with limits never gets the project's settings: Codex does not name tool servers of a folder that it does not trust, so they could not be switched off.
- **Resume fallback:** a resume that Codex rejects starts a new thread with `thread/start` (the earlier context is lost). A resume cut off by the process exiting fails the turn instead.
- **No restarts:** model, effort, approval policy and sandbox go with every `turn/start`, so option changes apply on the next turn. The MCP `config` is read only when the thread is opened in a process. Removing a thread's worktree, archiving or deleting the thread, or giving it another harness (`end_session`) closes the loaded thread, so the next turn resumes it (after a worktree removal, with the new `cwd`). The project's other folders go along as `sandboxPolicy.writableRoots` (`workspaceWrite` only). Before a worktree is deleted, the thread is already resumed in the main checkout (`move_session`).
- **Auto** sends `on-request`, `workspaceWrite` and `approvalsReviewer: "auto_review"`. `thread/settings/updated` tells the policy in force; Bunshn stores the mode it stands for.
- **In the other modes `approvalsReviewer` must be `"user"`**: the default `auto_review` lets a Codex reviewer model approve requests itself (`item/autoApprovalReview/*`, `guardianWarning`) and no approval reaches Bunshn.
- The user's `~/.codex/config.toml` default model applies when `Thread.model` is `None`; here it was a model the account may not use, so the turn failed with `error {codexErrorInfo:"modelNotFound"}` then `turn/completed status:"failed"` (fixture `model_error`).

## Turns

`turn/start {threadId, input:[{type:"text",text,text_elements:[]}, {type:"skill",name,path}*], cwd, model?, effort?, approvalPolicy, approvalsReviewer, sandboxPolicy:{type}}` → `{turn:{id,status:"inProgress"}}`; the turn ends with the `turn/completed {turn:{id,status,error}}` notification (`completed` | `interrupted` | `failed`).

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
| `thread/tokenUsage/updated {tokenUsage:{last,total,modelContextWindow}}` | `last` is one model call; their sum is the turn's `Usage` (input = `inputTokens` + `cacheWriteInputTokens`; cost unknown, 0). Context: the latest `last.totalTokens` of `modelContextWindow` |
| `error {error:{message}, willRetry}` | the turn's error text when not retried |
| `error.codexErrorInfo: "usageLimitExceeded"` | the thread is stopped by a usage limit; which one and its reset come from `account/rateLimits/read` (from the schema, not from a real limit) |
| `serverRequest/resolved {requestId}` | an approval still open for that request is resolved as denied |
| `item/reasoning/summaryTextDelta` / `item/reasoning/textDelta {itemId, delta}` | `ReasoningDelta` (not verified live) |
| `userMessage`/`reasoning` items, `thread/status/changed`, `turn/diff/updated`, `item/commandExecution/outputDelta`, other `item/reasoning/*` | ignored |

On Windows the model mostly writes files with shell commands (`Set-Content`), not `apply_patch`; ask it explicitly for the patch tool to see `fileChange`.

## Models, effort, agents, plans

- Models: `ListModels` and `HarnessModels` ask `model/list` (hidden models left out; names from `displayName`). `HarnessModels` also reads `supportedReasoningEfforts[{reasoningEffort}]` and `defaultReasoningEffort`; `ultra` in that list is not a level but the extra mode (Ultra). `Thread.model` goes in `turn/start.model`.
- Defaults: `config/read` `model` and `model_reasoning_effort`, else the `model/list` entry with `isDefault` and its `defaultReasoningEffort` (`defaults::parse_codex`).
- Effort: `turn/start.effort` gets the model's word for the level, or for the next lower one it has (so `max` where offered). While the model's levels are not known, `Max` sends `xhigh`. With the extra switch on and `ultra` offered it gets `ultra`. Codex keeps the effort of the turn before, so the first turn after that says the thread's effort again, or the model's default.
- Agents: none. `ListAgents` answers an empty list.
- Plan mode is only the permission mapping above (no approvals, read-only sandbox); `collaborationMode` is not used. `turn/plan/updated` gives `PlanUpdated`.
- Skills: `ListCommands` uses `skills/list {cwds}`; a `$name` mention of a known skill adds a `skill` input to the turn. Codex also looks for `$name` in the text by itself, in code and quotes too, so Bunshn puts a zero-width space after the `$` where the name of a listed skill does not count (`skills::for_codex`); every other `$`, as in scripts and paths, stays. Skills with the scope `repo`, and those in the project's `.agents/skills` and `.codex/skills` on disk, count only once the thread has the user's yes to the project's settings and skills as they are now; until then a line in the chat says which one was not loaded. A project with only `.agents/skills` is asked about too; of two with the same name the user's own is taken, by its path.

## Approvals

Server requests (numeric `id` from 0):

- `item/commandExecution/requestApproval {itemId, command, commandActions, cwd, reason?, availableDecisions}` → `{"decision": "accept" | "acceptForSession" | "decline" | "cancel"}`. `availableDecisions` listed only `accept`, `acceptWithExecpolicyAmendment` and `cancel`, but `decline` and `acceptForSession` are accepted.
- `item/fileChange/requestApproval {itemId, reason?, grantRoot?}` → same decisions minus the amendment. The paths and diff come from the `fileChange` item already started. A new or deleted file's `diff` is its bare text, not a diff.

The card shows `command` as it runs (`commandActions` is only Codex's reading of it), `cwd`, `reason`, `grantRoot`, `networkApprovalContext {host, protocol}` and any `kind` other than `command` (`writeStdin`: input for a running command).

Bunshn: Allow once → `accept`, Always → `acceptForSession` for file changes; a command goes on Bunshn's list of what is allowed (`docs/PROTOCOL.md` "What is always allowed") and gets `accept` each time, unless it is part of one that runs already (`approvalId`), input (`kind`), a host (`networkApprovalContext`), runs elsewhere (`environmentId`) or has a field we do not know (a request to leave the sandbox is not surely marked, as `reason` is optional, so the card says that a yes covers that too), Deny → `decline`. **Declining does not end the turn**: the item completes `declined` and the model carries on (fixtures `approval_deny`, `edit_deny`). The reply has only `decision`, so **a typed deny message goes out as the thread's next message**.

**Agents below** (checked with 0.180.0): a sub-agent is a Codex thread of its own, and its requests carry its own `threadId`. The thread above names it first, in a `subAgentActivity` item (`agentThreadId`). Bunshn shows its requests in the thread at the top, and keeps its steps and messages as those of a helper (`helpers.rs`), under its `threadId`. Its row begins with the item of kind `started` (the title is the end of `agentPath`; the prompt is not told) or a `spawnAgent` call, and ends with the agent's own `turn/completed`, which can come after that of the thread. It ends as interrupted when the app-server exits, on `thread/deleted`, and when Bunshn starts again. One that is used again keeps its finished row; its further steps are added. An agent keeps the approval policy and sandbox it was started with when a later `turn/start` of its parent has others, so Bunshn declines what one asks while the thread is in Plan mode or has no `edit`, and ends those that were started in a wider mode: when the mode is changed, when a turn that still runs in the wider mode starts one, and again before `turn/start`, which fails if that does not work. `thread/archive` stops a running agent and those below it, and one that the parent uses again has the parent's policy of that moment. That does not hold for an agent that Codex had unloaded (it keeps about three idle ones): archiving succeeds, and the agent comes back with its old access. And a second archive fails (`no rollout found`), also when the agent was used since and runs. So Bunshn archives only a loaded agent of a thread with no turn, and else uses `thread/delete`, which worked in all these cases; the parent then hears that the agent is not found. All tried live. An agent stays loaded when its parent is closed (`thread/unsubscribe`). It can name its parent in a `subAgentActivity` too, which must not be archived. The card's input has `from: "sub-agent"`. With no turn open, or when the turn ends first, its requests are declined.

**Questions:** `item/tool/requestUserInput` (params `{threadId, turnId, itemId, isBlocking, questions: [{id, header, question, isOther, isSecret, options: [{label, description}] | null}]}`, from `codex app-server generate-json-schema`) becomes `ApprovalRequested` (tool `request_user_input`) plus `QuestionAsked` (no multi-select; free text when `isOther` or there are no options); `AnswerQuestion` replies `{answers: {<question id>: {answers: [...]}}}`, a deny replies `{answers: {}}` (fixture `question`). **A real Codex (0.177.1, checked with gpt-6-luna) never sends it**, not even in Plan mode with `capabilities.experimentalApi` (the request is in the stable schema, so the flag does not gate it; the `default_mode_request_user_input` feature did not change anything either). It asks asynchronously instead: a final `agentMessage` with `delivery: "async"` and `questions: [{title, options: [string] | null}]` (`AsyncUserInputQuestion`), then the turn completes. Bunshn opens a question approval after `TurnCompleted` (thread Needs you; free text always allowed; kept over a restart, `questions.rs`); `AnswerQuestion` sends "question: answer" lines as the next prompt, `Deny` or a typed prompt closes it (fixture `async_question`). Other server requests (`mcpServer/elicitation/request`, `item/permissions/requestApproval`, auth refresh) are answered `-32601`.

## Interrupt

`turn/interrupt {threadId, turnId}` → `{}`, then `turn/completed status:"interrupted"`. A command running at the time never gets `item/completed`; Bunshn closes open tools as failed. An interrupt that arrives before `turn/start` has answered is sent once the turn id is known; one that arrives while the process or thread is still starting ends the turn as interrupted before it is sent.

If the turn has not ended 5 s after the interrupt (`CANCEL_GRACE`), Bunshn gives up on that turn only, since the process serves other threads: it sends `turn/interrupt` once more, declines the turn's open approvals, ends the turn as interrupted and drops whatever Codex still sends for it. The process is not killed.

## Steer

`turn/steer {threadId, input, expectedTurnId}` gives the running turn a message (checked with 0.180.0). An error (the turn just ended, or cannot be steered) puts it first in Bunshn's queue.

## Open issues

- A typed deny reply reaches the model only after the turn it was typed in (see Approvals).
- `requestUserInput`, `turn/plan/updated` and the reasoning deltas are handled but were not seen from a real Codex.
- Real run before deferral: in `real_codex_smoke` (Default mode) the first `Set-Content` failed with "Access … denied" (read-only sandbox); the model retried "with elevated write access", Bunshn approved, the item completed ok with empty output, but `bunshn.txt` did not exist afterwards. The earlier hand probe (same mode, but no per-turn `sandboxPolicy`) did create the file. Suspect: the per-turn `sandboxPolicy {type:"readOnly"}` keeps the escalated command sandboxed on Windows. To check when Codex is available again: drop `sandboxPolicy` from `turn/start` unless the mode changed, or pass the escalation through.

## Plan limits

`account/rateLimits/read` (0.180.0, tried live) answers `rateLimits` and `rateLimitsByLimitId`, each with `primary` and `secondary` `{usedPercent, windowDurationMins, resetsAt}` (seconds), `planType` and `rateLimitReachedType`. A bucket other than `codex` is a quota of one model (from the schema, not seen). Recorded in `tests/fixtures/codex/rate_limits.json`.

- `accountId` is there too; Bunshn keeps a hash of it.
- Without a plan it is an error; `account/read` then says `account: null` (signed out) or `type: "apiKey"`.
- The shared app-server is asked if it runs, which does not count as use of it. Else one is started for the question, about a second.

## Goals

`thread/goal/set {threadId, objective, tokenBudget, status}`, `thread/goal/clear` and the notice `thread/goal/updated` (0.180.0, tried live).

- Codex begins each round as a turn of its own, at once after the last one. Bunshn sets the goal during its first turn, and takes all of them for one turn.
- There is no limit of rounds: Bunshn sets the goal to `paused` when the last one begins, and interrupts when that fails.
- `tokenBudget` ends it with `budgetLimited`. `tokensUsed` leaves out input that came from the cache; so does Bunshn's own count.
- `complete` is Codex's own word for met, `blocked` for "cannot be met". A paused goal can become `complete` too.
- An active goal starts turns as soon as its thread is resumed. So Bunshn clears it before `thread/resume`, and before an interrupt.
- The model can set a goal itself, without a budget. Bunshn clears that one, says so in the chat, and interrupts a turn that nobody asked for.

## Suggested prompts

`thread/prediction/request {threadId, sourceTurnId}` and the notice `thread/prediction/updated` are in the experimental schema, but 0.180.0 answers `-32601 "thread/prediction/request is not implemented yet"`, with `experimentalApi` too. Bunshn does not ask, and shows no switch.

## Not used

`thread/fork`, `thread/revert`, `review/start`, `collaborationMode`, `thread/settings/update`, `mcpServerStatus/list`, images.

## One-shot calls

Dictation rewrite (`polish.rs`): `codex exec --skip-git-repo-check --ephemeral -s read-only --ignore-user-config --disable shell_tool --disable apps --disable plugins --disable browser_use --disable computer_use --disable image_generation -c web_search="disabled" [-m M] [-c model_reasoning_effort="E"] -o <reply file> -`, prompt on stdin, run in `<data>/polish`.
