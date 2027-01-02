# Thread nesting: implementation options

The UX is decided (PLAN.md §9: children nested under parents, Inbox once per tree, global
orchestrator opt-in, per-project default thread). The protocol already carries
`Thread.parent_id` and `Thread.origin` (Fork / Spawn / Agent). (The sidebar no longer draws
the tree: sub-threads are tabs of the Sub-threads tool.) What is **not** decided is how each kind of child comes to exist. Three questions,
each with options and trade-offs.

## 1. Fork: how does a child get the parent's history?

A fork starts from a message in the parent and should continue "from there".

| Option | How | For | Against |
|---|---|---|---|
| **A. Native fork** | Ask the harness to copy its session: Claude `--resume <id> --fork-session`, Codex `thread/fork`, OpenCode ACP `session/fork` (advertised in `sessionCapabilities`). Workspace restored from the M3 checkpoint into a new worktree. | Exact context; no extra tokens; cheapest per fork. | Per-harness code and testing; Grok Build's support is unknown; native forks copy the *whole* session, so forking from an earlier message needs a rewind the harness may not offer (Claude has no "fork at message N"). |
| **B. Transcript seed** | New session in the child; Bunshn sends the parent's transcript up to the fork point (or a summary) as the first prompt, with a note. Workspace as in A. | Uniform across harnesses; can fork at any message; works across harnesses (fork a Claude thread into Codex). | Costs tokens; lossy (tool results trimmed, no hidden reasoning); a long parent may not fit the child model's context. |
| **C. Workspace-only fork** | Child gets a worktree at the checkpoint and a fresh conversation with a one-line note ("forked from X at turn N"). | Trivial; no context cost; clear semantics. | The agent knows nothing of the parent conversation; closer to "Spawn from a checkpoint" than a fork. |

A and B combine well: native where the harness supports forking at the latest message, a
transcript seed otherwise.

## 2. Agent: how does an agent start a thread?

The agent needs a tool ("delegate this task") that reaches the Bunshn server, which creates
the child, runs it, and reports back.

| Option | How | For | Against |
|---|---|---|---|
| **A. Bunshn MCP server** | bunshn-server exposes `delegate_task`, `thread_status`, `thread_wait` (and maybe `thread_message`) over MCP. Injected per session: Claude `--mcp-config`, OpenCode `mcpServers` in `session/new`, Codex MCP config, Grok ACP `mcpServers`. Transport: a stdio shim (`bunshn-server mcp --thread T`) or loopback HTTP with a per-thread token. | One definition for every harness; typed arguments; approvals can show "Agent wants to start a thread"; results come back as tool output. | Per-harness injection to verify; a per-thread credential to scope what an agent may touch; long waits inside a tool call can hit harness tool timeouts. |
| **B. CLI shim** | A `bunshn` command on the agent's PATH (`bunshn delegate "task" --harness codex`), talking to the local server with the thread's token from an env var. | Works with any harness that can run a shell; no MCP plumbing; easy to test by hand. | Goes through the harness's shell-permission prompt; output parsing; weaker typing; agents need to be told the command exists. |
| **C. Intercept native subagents** | Map Claude's Task tool, Codex sub-tasks etc. into child threads. | No new tool for the agent to learn. | PLAN §9 says provider subagents are *not* threads; they share the parent's process and context, so they can't be resumed, switched harness or given a worktree; per-harness and brittle. |

## 3. Children and the parent: what flows back?

| Option | How | For | Against |
|---|---|---|---|
| **A. Fire and forget** | The child runs; the parent sees a "Spawned → X" marker and the sidebar status. | Simplest; the user orchestrates. | The parent agent can't use the child's result without the user copying it. |
| **B. Result message** | When a child's turn completes, Bunshn appends a system message to the parent ("X finished: <last assistant message, trimmed>") and, if the parent is idle and opted in, sends it as the next prompt. | Agents can chain work; the default thread works as an orchestrator. | Unrequested prompts cost tokens and can loop; needs a per-thread "auto-continue" switch and a depth/fan-out limit. |
| **C. Tool-call result** | With option 2A, `thread_wait` blocks until the child finishes and returns its result to the agent. | Natural for agents; no unrequested prompts. | Ties the parent's turn up while the child runs (harness timeouts, a stuck "working" parent); only works for agent-started children. |

## Limits worth fixing whatever is chosen

- Depth and fan-out caps per tree so an agent can't spawn without bound (built: 3 levels, 8 busy children; see "First cut").
- Children inherit the parent's environment and harness by default; a child in another environment needs both servers involved (out of scope for the first cut).
- Archiving a parent archives its children (built); the default thread can't be archived.
- Protocol additions stay append-only: `Request::CreateThread` gains nothing; a new `Request::ForkThread` and `Request::SpawnThread` keep old clients working (built as `ForkThread { thread_id, before_user_message, title }`; see "First cut").

## Rough sizes (to help pick)

| Piece | Effort |
|---|---|
| Spawn (UI "New child thread", `parent_id` set, nothing flows back) | small |
| Fork option C | small (worktree from checkpoint exists in M3/M4) |
| Fork option B | medium |
| Fork option A | medium per harness |
| Agent option B | medium |
| Agent option A | large (four injections, credentials, timeouts) |
| Back-flow option B | medium (plus loop guards) |

## First cut (built)

Picked so the owner could try it; any part can still change.

- **Spawn:** palette "New child thread" opens a draft; on first send it becomes a child
  (`Request::SpawnThread`) with the parent's project, harness, model, mode, agent and
  workspace (changes made in the draft are applied after). Titled from the first prompt.
- **Fork, option B (transcript seed):** "Fork from here" on any user message (or palette "Fork
  thread" for the whole conversation) opens a draft with that prompt to edit
  (`Request::ForkThread { before_user_message }`). The server puts the parent's conversation
  before that message (system notes skipped, messages cut at 4 KB, oldest dropped past
  60 KB) ahead of the child's first prompt, through the same pending-note path a rewind uses,
  so the timeline shows only the user's own words. Works with any harness, including a
  different one from the parent's.
- **Back-flow, option B without auto-continue:** when a turn of a spawned child ends, the
  parent gets a system message "“child” finished:" with the child's last reply (cut at
  1.5 KB), shown as a card. Nothing is sent to the parent's agent, so nothing can loop.
  Forks do not report back.
- **Limits:** 3 levels; 8 busy (working or waiting) children per thread.
- **Built since:** agent-started threads through the Bunshn MCP server (option 2A: `spawn_thread`,
  `wait_thread` and more; `docs/agent-tools.md`), auto-continue (3B's second half: a per-thread
  switch, with the 25-turn loop guard), archiving (a whole subtree, idle only; default threads and
  the orchestrator never), and a worktree for a spawned child (`SpawnThread.worktree`, from the
  parent's HEAD or a given base).
- **Not built:** native forks (1A); forks always seed a transcript.
