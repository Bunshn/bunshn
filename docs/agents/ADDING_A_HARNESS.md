# Adding a harness

How to add a new coding agent ("harness") to Bunshn. The examples call it Foo (`Provider::Foo`, key `foo`, executable `foo`).

The server owns the agent process and turns its output into Bunshn events. The desktop only needs to know the harness exists.

```mermaid
flowchart LR
  D[bunshn-desktop<br/>providers.rs, composer.rs] -- Request --> L[lib.rs Core]
  L -- send_turn / interrupt / answer_approval --> A[ProviderAdapter]
  A --> G{Agent speaks ACP?}
  G -- yes --> S[AcpSpec in foo.rs<br/>+ AcpAdapter]
  G -- no --> B[own adapter<br/>like claude.rs, codex.rs, opencode_http.rs]
  S & B --> P[foo process]
  A -- checkpoint::emit --> E[(events table)] -- broadcast --> D
```

## 1. Protocol

Append `Foo` at the end of `Provider` in `crates/bunshn-protocol/src/lib.rs`. Postcard encodes variants by position, so never insert it earlier.

Because `Provider` appears on every thread in the `Welcome` snapshot and in `ListHarnesses`, an older client cannot decode replies once `Foo` exists. Adding a harness therefore requires a protocol bump:

1. Bump `PROTOCOL_VERSION` in `crates/bunshn-protocol/src/lib.rs`.
2. Update the current version and version list in `docs/PROTOCOL.md`.
3. Regenerate `crates/bunshn-protocol/tests/golden.txt` with `BUNSHN_UPDATE_GOLDEN=1 cargo test -p bunshn-protocol --test golden` and verify only expected lines changed.
4. Use a `feat!:` commit so semantic-release bumps the version for desktop and mobile together.

Most `match`es on `Provider` are exhaustive, so `cargo build --workspace` lists nearly every place to extend. These will **not** fail to compile, so check them by hand:

| Where | What to add |
|---|---|
| `store.rs` `provider_from_i` (wildcard) | `4 => Provider::Foo` (and `provider_to_i` gives `Foo => 4`). Without it a stored Foo thread loads as Claude Code. |
| `polish.rs` `effort_word` (wildcard) | Foo's words for `XHigh` and `Max` if it has them; otherwise everything above medium is `"high"`. |
| `lib.rs` `AnswerApproval` | An `else if self.foo.has_approval(..)` branch. Anything unclaimed goes to Claude. |
| `lib.rs` `AnswerQuestion` | A branch if Foo asks questions (only Claude and Codex do now). Unclaimed answers go to Claude. |
| `end_session` lists (three places): `lib.rs` `delete` and `end_archived_sessions`, `workspace.rs` `RemoveWorktree` | `self.foo.end_session(..)`, so deleting or archiving a thread stops Foo, and so does removing its worktree (Windows will not delete a folder Foo holds open). |
| `lib.rs` `Server::shutdown` | `self.core.foo.shutdown().await`. |

## 2. Choose the adapter

Every harness implements `ProviderAdapter` (`crates/bunshn-server/src/provider.rs`):

| Method | Job |
|---|---|
| `send_turn(ctx, turn_id, text)` | Start or resume the session (`ctx.session_id`) and run one turn. The turn is already recorded by `Store::begin_turn`. Report progress as events and end with `TurnCompleted`. |
| `interrupt(thread_id)` | Abort the turn in progress. |
| `answer_approval(id, decision, message)` | Reply to a pending approval. |
| `has_approval(id)` | Whether this adapter holds that approval. |
| `end_session(thread_id)` | Stop the thread's process (its directory is about to go). |
| `shutdown()` | Stop every process. |

Events go through `checkpoint::emit`, which holds back `TurnCompleted` until the after-turn checkpoint exists. Store the harness's session id with `Store::set_session_id` so the next start can resume.

**Never shorten** a tool's `output_excerpt` or `input_summary` in an adapter. Report them whole: the store takes keys out and then cuts them (`Store::shorten`). Half a key, left by an earlier cut, would not be found.

### ACP agent: write an `AcpSpec`

If Foo speaks the Agent Client Protocol over stdio, write `crates/bunshn-server/src/foo.rs` with one `spec()` function, as `grok.rs` and `opencode.rs` do. `AcpAdapter` (`acp_adapter.rs`) does the rest: process per thread, `initialize`, `session/new` or `session/load`, model and effort config options, agents (session modes), approvals, cancel with a kill after `CANCEL_GRACE` (5 s), usage and plans.

| `AcpSpec` field | Meaning | Grok | OpenCode (ACP) |
|---|---|---|---|
| `name` | Log prefix | `"grok"` | `"opencode"` |
| `bin` | Executable, from `resolve_program("BUNSHN_FOO_BIN", "foo")` | `grok` | `opencode` |
| `args` | Arguments for ACP over stdio | `agent --no-leader stdio` | `acp` |
| `env` | Extra environment from the thread (permission policy) | none | `OPENCODE_CONFIG_CONTENT` with edit/bash/`bunshn_*` rules |
| `mode` | Session mode for a `PermissionMode` | `plan` or `default` | `plan` in Plan mode only |
| `after_open` | Notifications sent once the session is open | `_x.ai/yolo_mode_changed` | none |
| `extra_args` | Arguments after `args` that depend on the thread (Antigravity's Bypass flag) | none | none |
| `modes_are_agents` | Whether the session's `mode` option lists agents (not permission modes, as Antigravity's does) | yes | yes |
| `steers` | Whether a second `session/prompt` goes into the running turn (Antigravity) | no | no |
| `command_key` | The input field with the command that the agent runs; Auto lets one that only reads pass | `command` | `command` |
| `command_tool` | The one tool whose `command_key` counts, if known (Antigravity: `run_command`; Grok gives no name, so its kind) | `execute` | any |

Then add a field `foo: AcpAdapter` to `Core` in `lib.rs`, built with `AcpAdapter::new(store.clone(), foo_spec)`. `list_agents` and `list_models` come for free.

Vendor extras that ACP does not cover (Grok's `_x.ai/exit_plan_mode`, `_meta.usage`) are handled inside `acp_adapter.rs`. Keep such code small and named after the vendor.

### Not ACP: write an adapter

Write a type that implements `ProviderAdapter`, plus `list_models` (and `list_agents` if Foo has agents). Pick the closest model:

| Adapter | Transport | Processes |
|---|---|---|
| `claude.rs` | stream-json over stdio | one `claude` per active thread |
| `codex.rs` | JSON-RPC (`codex app-server`) over stdio | one process for every Codex thread; policy set per turn |
| `opencode_http.rs` | HTTP API plus `/api/event` SSE (`http.rs`) | one private `opencode serve` per thread, random port and password |

Reuse `acp.rs` for any newline-delimited JSON-RPC over stdio; it knows nothing about ACP methods. Put each child in a process tree with `job::contain`, so killing it kills what it started.

## 3. Wire it into the server

All in `crates/bunshn-server/src/`, guided by the compiler:

| File | Add |
|---|---|
| `lib.rs` `Config` | `foo_bin: Option<PathBuf>`, documented as "defaults to `BUNSHN_FOO_BIN`, then a lookup on `PATH`". Set it to `None` in `main.rs`. |
| `lib.rs` `Server::start` | Build the spec or adapter, and push `(Provider::Foo, bin)` into `bins`. `bins` feeds harness detection, defaults, commands and one-shot calls. |
| `lib.rs` `Core` | A `foo` field; `send_prompt`, `Interrupt`, `ListAgents`, `ListModels`, `HarnessDefault` arms; and the hand-checked spots in step 1. |
| `store.rs` | `provider_name` ("Foo"), `provider_to_i` / `provider_from_i` (next free integer). |
| `mcp.rs` | `harness_str`; the `harness` enum in the `spawn_thread` tool schema and the `Some("foo")` match in `spawn_thread` (neither breaks the build if missed). |
| `defaults.rs` | `key` (`"foo"`), plus a `foo(bin)` probe (below). |

### Executable override

Every harness resolves its executable the same way: `Config.foo_bin` if set, else the `BUNSHN_FOO_BIN` environment variable, else `foo` on `PATH` (with `.exe`, `.cmd`, `.bat` tried on Windows). `resolve_program` in `acp_adapter.rs` does the last two steps. Tests use `Config.foo_bin`; users use `BUNSHN_FOO_BIN`.

### Harness detection (`harness.rs`)

Nothing to write. `harness::list` runs `<bin> --version` for every entry in `bins` and takes the first token that starts with a digit and contains a dot. If Foo prints its version differently, extend `parse_version` and its test. A missing or failing binary gives `version: None`, and the desktop shows it as not installed.

### Defaults (`defaults.rs`)

`Request::HarnessDefault` asks the harness which model and effort it uses when none is picked. Write `pub async fn foo(bin) -> anyhow::Result<Default>`, where `Default = (Option<ModelInfo>, Option<String>)` and the effort is Foo's own word. Use `defaults::command(bin)` (temp dir, no stdin, no window) and `PROBE_TIMEOUT`. Results are cached for 10 minutes. An adapter that keeps a shared process (like Codex) can answer from that process instead: call it from the `HarnessDefault` arm in `lib.rs` (Codex uses `self.codex.default_model()`). Add a case to the ignored `real_defaults` test.

### Commands (`commands.rs`)

`Request::ListCommands` fills the composer's `/`, `@` and `$` completions. Add a `Provider::Foo` arm in `probe` that asks Foo in the project folder and returns a `Listing`: usually a `Vec<CommandInfo>` built with `item(kind, sigil, name, description)`, then `.into()`. (Claude's `Listing` also carries the agents and models that `ListAgents` and `ListModels` read through `Core::listing`.) A shared-process adapter can answer from that process: Codex's arm calls `codex.list_skills`. `text` is what gets inserted, sigil included. If Foo cannot list anything, return an empty list. Add a case to the ignored `real_commands` test.

### One-shot calls (`polish.rs`)

Dictation clean-up (`PolishText`) and commit messages (`GenerateCommitMessage`, via `polish::one_shot`) run a single tool-less call. Add a `Provider::Foo` arm to `args` with:

- no tools, no MCP servers from the user's config, no web search;
- the prompt on stdin, or in a file as Grok's `--prompt-file`; never on the command line;
- Foo's model and effort flags when given (Claude `--model`/`--effort`, Codex `-m` and `-c model_reasoning_effort`, OpenCode `-m model#variant`).

If Foo reads the prompt from a file, extend the `p == Provider::Grok` checks in `one_shot` that write `file` and skip stdin; an `args` arm alone is not enough. If Foo writes its reply to a file, pass `out` (as Codex's `-o` does); `one_shot` reads `out` before stdout.

Extend the `harness_args` test. If Foo needs config through the environment (as OpenCode's `OPENCODE_DENY`), set it in `one_shot`.

### Agent tools (MCP)

Bunshn's own tools reach the agent as an MCP server: the `bunshn-server mcp` shim with a per-thread token in `BUNSHN_MCP_TOKEN`. `Store::mcp_server(&thread)` returns a `mcp::Spec`, or `None` when the thread's access is Off. Pass it in the shape Foo wants:

| Shape | Used by |
|---|---|
| `Spec::acp()` | ACP `mcpServers` on `session/new` and `session/load` (done for you by `AcpAdapter`) |
| `Spec::claude_config()` | Claude's `--mcp-config` file |
| `Spec::codex_config()` | Codex's per-thread `config` |
| inline config | OpenCode HTTP (`opencode_http.rs`, through `OPENCODE_CONFIG_CONTENT`) |

If Foo names MCP tools in a new way, teach `own_tool` (`bunshn-client` `words.rs`) to strip its prefix. The adapters answer approvals for read-only Bunshn tools themselves, and find those with `mcp::own_call`, never `own_tool` alone: with one `_` between server and tool, another server named `bunshn_x` looks like ours. Check that Foo's permission policy asks before Bunshn tools unless the thread bypasses permissions.

## 4. Desktop

All in `crates/bunshn-desktop/`:

| Where | Add |
|---|---|
| `src/providers.rs` `HARNESSES` | `Harness { name: "Foo", provider: Provider::Foo, key: "foo" }` (and grow the array length). The key names its settings (enable, default model). |
| `src/providers.rs` `glyph` | `Provider::Foo => "harness-foo"` |
| `src/theme.rs` `Assets` | `"icons/harness-foo.svg"` serving `assets/harness/foo.svg` |
| `assets/harness/foo.svg` | A monochrome mark (themed like the others). Permissive licence only. |
| `assets/harness/NOTICE.txt` | Source, version and licence of the mark, and the owner of the trademark. |
| `src/composer.rs` `models_for` | A short static model list; the first entry is `DEFAULT_MODEL`. Live lists from `ListModels` replace it. |
| `src/composer.rs` `has_agents` | `Provider::Foo` if Foo reports agents. |
| `src/overview.rs` | A colour per palette (dark, light) and an entry in `PROVIDERS`. |
| `bunshn-client/examples/drive.rs` | `"foo" => Provider::Foo` for `--provider`. |

## 5. Tests

Unit tests never run the real harness. A fake binary replays recorded transcripts.

| Piece | Where | Example |
|---|---|---|
| Fake binary | `crates/bunshn-server/tests/support/fake_foo.rs`, declared as a `[[bin]]` with `test = false` in `Cargo.toml` | `fake_codex.rs`; ACP agents can reuse `fake_acp.rs` (Grok does: started with `stdio` it reads `tests/fixtures/grok`) |
| Fixtures | `crates/bunshn-server/tests/fixtures/foo/*.ndjson` (+ `handshake.json`) | one file per scenario: text turn, approval allow and deny, cancel, resume |
| Scenario pick | a tag in the prompt, such as `[allow]` or `[cancel]` | see the header of `fake_acp.rs` |
| Log | the fake appends what the client sent to `fake-foo.log` in the thread's cwd (`common::append`) | tests assert on it |
| Config | `foo_bin: Some(env!("CARGO_BIN_EXE_fake-foo").into())` in `fake_config` in `tests/integration.rs`; `foo_bin: None` in `config` | |
| Missing executable | a case in `opencode_failures_complete_the_turn`: `foo_bin: Some(dir.join("no-such-foo"))` | it builds `Config` with `..config`, so the compiler will not flag a missing entry |
| Real smoke | an `#[ignore]` test that runs the real CLI | `real_grok_smoke` calls `real_provider_smoke(Provider::Grok, model)`: text turn, an approved file write, resume after a server restart |
| Real agent tools | `#[ignore]` `real_foo_agent_tools` calling `real_agent_tools` | spawns a child through the Bunshn tools |

Record fixtures from a real session, then trim them. Run the smoke with `cargo test -p bunshn-server --test integration -- --ignored real_foo`.

## 6. Docs

- `docs/agents/providers/foo.md`: the verified protocol, titled "Foo provider via <transport> (verified)". Sections like `grok-acp.md` or `codex.md`: Process, Handshake, Turns, Permissions or Approvals, Interrupt, Updates, Not used or Not exposed. Write only what you saw the real CLI do, with its version.
- `docs/agents/STATUS.md`: one line for the shipped harness.
- `AGENTS.md`: only if Foo adds a rule.

## Checklist

- [ ] `Provider::Foo` appended last in `bunshn-protocol`, `PROTOCOL_VERSION` bumped, `docs/PROTOCOL.md` updated, `tests/golden.txt` regenerated, and `feat!:` commit used
- [ ] `foo.rs` with an `AcpSpec`, or an adapter implementing `ProviderAdapter`
- [ ] `Config.foo_bin`, `BUNSHN_FOO_BIN` via `resolve_program`, `main.rs` sets `None`
- [ ] `Core` field, every `Provider` match in `lib.rs`, `(Provider::Foo, bin)` in `bins`
- [ ] `lib.rs` by hand: `AnswerApproval` and `AnswerQuestion` branches, `end_session` in `delete` and `end_archived_sessions`, `Server::shutdown`
- [ ] `workspace.rs` `RemoveWorktree`: `end_session` before the worktree is removed
- [ ] `store.rs` `provider_name`, `provider_to_i`, `provider_from_i` (wildcard: easy to miss)
- [ ] `mcp.rs` `harness_str`, `spawn_thread` schema enum and name match; `bunshn_tool` prefix if new
- [ ] MCP spec passed to Foo; permission policy asks for Bunshn tools
- [ ] `harness.rs` `parse_version` copes with Foo's `--version`
- [ ] `defaults.rs` `key` and `foo()` probe
- [ ] `commands.rs` `probe` arm
- [ ] `polish.rs` `args` arm (no tools, prompt on stdin), `effort_word`, and the Grok checks in `one_shot` if the prompt goes in a file
- [ ] Desktop: `HARNESSES`, `glyph`, `theme.rs` asset, `assets/harness/foo.svg`, `NOTICE.txt`, `models_for`, `has_agents`, `overview.rs` colours and `PROVIDERS`
- [ ] `drive.rs` `--provider foo`
- [ ] Fake binary, fixtures, integration tests, ignored `real_foo_smoke` and `real_foo_agent_tools`
- [ ] `real_defaults` and `real_commands` cases
- [ ] `docs/agents/providers/foo.md`, a `docs/agents/STATUS.md` line, and `.github/ISSUE_TEMPLATE/bug.yml` option
- [ ] `cargo build --workspace`, the tests of the crates you touched, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all`
