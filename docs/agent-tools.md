# Agent tools (Bunshn MCP) and automations

Agents control other threads through an MCP server Bunshn gives every harness.

## How it is wired

- `bunshn-server mcp --data-dir DIR` is a stdio MCP shim. Harnesses start it with `BUNSHN_MCP_TOKEN`. It connects to the local server like a desktop does (it reads `pairing.json`) and forwards each JSON-RPC line as `Request::Mcp{token, message}`.
- The logic lives server-side in `crates/bunshn-server/src/mcp.rs`. The server answers MCP calls out of band, so a `wait_thread` call doesn't hold up the connection.
- Tokens are random, one per thread, and are kept in the database until the thread is deleted (`Store::mcp_server`), so a shim that reconnects after a server restart is still recognised.
- How each harness gets the server:

  | Harness | Injection |
  |---|---|
  | Claude | `--mcp-config <data>/mcp/<thread>.json`, plus `--allowedTools` for the tools that never ask |
  | OpenCode / Grok (ACP) | `mcpServers` in `session/new` and `session/load` |
  | Codex | `config.mcp_servers.bunshn` on `thread/start` and `thread/resume` |

- `Config.mcp_bin` picks the shim executable. It defaults to the server's own executable.

## Tools

| Tool | Does |
|---|---|
| `list_threads` | Lists the threads the caller can act on |
| `read_thread` | The latest messages (`last`: default 10, at most 50) of a thread, without `thread_id` the caller's own; `before` goes back page by page, `tools: true` adds the tool calls with the 4 KB Bunshn keeps of their output. With `message` that one alone, from the character `offset` ([Look-ups](#look-ups)) |
| `read_figures` | Time, cost, calls and tools of a thread, without `thread_id` the caller's own: the latest 30 turns, or one `turn` |
| `read_events` | Its thoughts, replies, tool calls and questions, a page at a time (`kind`, `turn`, `slowest`, `sub_threads`, `after`); with `id` one event's input and output |
| `search_threads` | Up to 20 places where the words of `query` are, in messages and titles of the threads the caller may read, but not in the prompt it works on now: thread, message number, date, excerpt. It uses the search index (`search.rs`) |
| `read_changes` | The files a thread changed, or the turn that `message` is in; with `file` its diff |
| `get_attachment` | Copies a `file` attached to a `message` into the caller's own attachments and gives the path |
| `spawn_thread` | Starts a child (origin `Agent`) with an optional harness and model, then sends it the prompt. `worktree: true` gives the child its own git worktree and `bunshn/<slug>` branch from the caller's HEAD (or the target project's HEAD with `project`), so parallel children do not share files or checkpoint diffs; default false shares the caller's workspace. In the project "No project" the child gets an empty folder of its own. `effort`, `extra_mode`, `permission_mode`, `access` and `tools` set how it runs; what goes beyond the caller's own asks the user ([Limits of a child](#limits-of-a-child)) |
| `ask_user` | Sub-threads only: 1 to 4 questions for the user, each with 2 to 4 options. Returns at once; the user gets them when the turn is over ([Questions](#questions)) |
| `send_message` | Sends a prompt to a thread, or queues it while that thread is busy or waits for the user's answer. `answer: true` passes on what the user has just said ([Questions](#questions)). From the 20th automatic prompt on, `automatic_prompts` in the result says how close the thread is to the [loop guard](#guardrails) |
| `interrupt_thread` | Stops the thread's current turn |
| `merge_thread` | `git merge`, without git hooks, of a sub-thread's worktree branch into the branch checked out in its parent's checkout (`MergeIntoParent`). The thread must be one the caller can prompt, so never its own; a caller that is the parent may merge during its own turn. Answers `merged` (commit, files changed), `nothing_to_merge` or `conflicts` (the files; nothing is merged, and the child is to merge the parent's branch into its own first) |
| `wait_thread` | Returns when the thread is idle with nothing queued (user prompts held after a failed turn do not count), or needs approval. Default 50 s, at most 600 s; `timed_out` says the limit was hit |
| `list_projects` | The projects with their folder and settings. Needs All access, as do the next three |
| `add_project` | Adds an existing folder (`path`, absolute) as a project, or with `name` instead makes one without a folder, with the settings of `update_project` if given. Its main thread starts with the agent's own harness, model and effort where none is named (never the extra mode), without a card; an agent in Plan mode or with a list of tools asks, as does a setting beyond its own. If a setting cannot be made, no project is added |
| `update_project` | Changes a project's settings: `one_main_thread`, `steering` (the user's standing instructions for its threads), and the `harness`, `model` and `effort` of its main thread (harness and model only while that is idle; a main thread in Default gets Antigravity, which edits without asking there, only from an agent that may do so itself). Another harness or model that the user did not name, or a higher effort than the agent's own, asks the user first |
| `remove_project` | Removes a project with its threads and automations; the folder stays. The server always asks the user, also in Bypass; Plan refuses. Not for the caller's own project |
| `create_automation`, `list_automations`, `delete_automation` | Manage automations. An agent makes none that does more than it may itself ([Automations](#automations-automationrs)) |
| `scratchpad_read` | The pages of the scratchpad that the caller's tree shares; with `page`, its text and version |
| `scratchpad_write` | Adds a page (Markdown, tasks, Mermaid), or replaces one: that needs the `version` the agent read, and is refused when the page has changed since |
| `scratchpad_edit` | Replaces one place on a page (`old_text` must be there exactly once), or adds at its end |
| `widget_list` | The widgets of the caller's thread, and of its project with Project access; also what one is made of: places, sources, icons and an example of each part. With `id`, that widget's content |
| `widget_put` | Puts a widget beside the chat, or replaces one of the caller's: `content`, or a `source` of Bunshn's own data, such as `"plan"`, `"usage"` or `"changes"` (without their buttons). 64 KB, 500 rows, groups 4 deep; 20 for a thread, 50 for a project (needs Project access). What is refused is named with its place, such as `parts[0].rows[2].state`. With `script`, Luau keeps it up to date (below) |
| `widget_configure` | Folds a widget of the caller's, or unfolds it |
| `widget_remove` | Removes a widget of the caller's |
| `layout_read` | Where the tools are in the computer's app that the user's last message to the thread, or to one above it, came from (`layout`), with the `tools` and `settings` that can be changed ([Layout](#layout)) |
| `layout_change` | 1 to 20 `steps`: open, move or close a tool, or set `changes.side_by_side`, `changes.wrap_lines` or `threads.group`. Done at once, all or none; the user sees one line with Undo. Nothing that only the user may set can be named |
| `layout_undo` | Takes back the last change that an agent made, except what somebody has changed since |
| `memory_read` | The notes from earlier work ([Memory](#memory)): one, a search, or all titles. Listed only while memory is on, as are the next two |
| `memory_write` | Saves a note, or replaces one: that needs the `version` the agent read |
| `memory_delete` | Deletes a note; the user can undo it |
| `show` | Shows the user one place beside the chat: a `file` of the workspace, at a `line`; with `diff: true`, what this turn changed, once it has ended; a scratchpad `page`; or the terminal of a `command`. With `writing: true`, a file or page is a plan that the agent begins to write: it opens beside the chat by itself where that disturbs nothing, and is read-only until the turn ends (`bunshn_client::words::written_place`). The last file or page a sub-thread shows in a turn is named in its report as its document |
| `find_skill` | Whether a skill exists for the caller's folder, in any harness: origin, description, who lists it, whether the caller can use it, and which harness did not answer and why (`skills.rs`, `commands.rs`). Without `query` the names only. It follows the thread's permission mode and is not for side chats: it starts harnesses in the caller's folder, and what they load there runs with them, such as OpenCode's plugins (Claude starts without hooks and MCP servers) |
| `run_command` | Runs a command on a terminal that the user can watch, type in and stop ([Commands](#commands)). Returns its number and, after `wait_seconds` (default 10, at most 600), how it is and its last lines |
| `read_command` | How a command is and its last lines, at once or after `wait_seconds`; without `id`, the list |
| `stop_command` | Ends a command and all that it started |
| `list_mcp_servers`, `add_mcp_server`, `set_mcp_server`, `remove_mcp_server` | See to the MCP servers that all agents share ([Agents set them up too](#agents-set-them-up-too)) |
| `lsp_diagnostics` | Language-server errors and warnings for a file in the caller's own workspace, re-read from disk; waits for the server to settle (default 30 s, `still_checking` if not). No path: everything reported so far |
| `lsp_hover`, `lsp_definition`, `lsp_references` | Type/docs, definition, references at a 1-based line and column |
| `tool_search`, `run_script` | Finds tools with how to call them; runs a script that calls them ([Scripts of agents](#scripts-of-agents)) |
| `lsp_symbols` | A file's outline (`path`) or project-wide symbol search (`query`) |

Language servers (`lsp.rs`): one per (workspace, language), started on first use, shut down after 10 min idle, at most 4 at once. rust-analyzer, typescript-language-server, pyright-langserver, gopls, clangd from `PATH`; `BUNSHN_LSP_<LANG>` overrides one (`BUNSHN_LSP_RUST`), `Config.lsp_bin` all (tests use `fake-lsp`). The MCP instructions tell agents to check changed files with `lsp_diagnostics`. Real smoke: `-- --ignored real_gopls`.

| `code_map` | Files ranked by how much of the project uses what they define (PageRank over tree-sitter references), with their signatures; `focus` names or paths boost the ranking, `max_chars` caps the text |
| `code_outline` | A file's definitions, nested, with lines |
| `code_symbols`, `code_references` | Definitions matching a name across the workspace; where a name is used |

Code index (`code.rs`): tree-sitter tags queries for Rust, Python, Go, JavaScript, TypeScript/TSX, C, C++ and Java, over `git ls-files` (or a walk skipping `target`, `node_modules` and the like). Per workspace, cached by mtime and size, parsed in parallel; no language server needed. The desktop uses the same index: the Files tab's **Names** list (map with importance bars and expandable definitions, symbol search; a click opens the file beside it at the line) and its **Outline** toggle. Problem rows in the viewer jump to their line too.

The agent of a thread with no project is also told that its folder goes with the thread, and to show the user things on the scratchpad rather than in files (`NO_PROJECT`).

Approvals follow the thread's permission mode. The read-only tools, the scratchpad tools, the memory tools (also in Plan: the card is where the user decides), `show`, `ask_user`, `read_command`, `stop_command`, `list_mcp_servers` and the layout tools never ask.

### Layout

`layout.rs`. The app does a change, not the server: it sends `ArrangeLayout` on one connection, the one that the user's last message to the thread came from, else that to the nearest thread above it, and waits at most 10 s for `LayoutDone`. If that connection is over, the same device's newest one is asked. A queued message counts once it goes. All of this is in memory: after a restart of the server the tools say so until the user sends a message again. The app refuses what would open a window, hide a question or put out of sight what the user types in, and keeps the chat in sight. A phone has no layout. The chat's side panel is not among the tools here: only the user opens and hides it. Side chats may only read. `bunshn_client::layout` is the one reader of the steps.

### How the user reads

`message.rs`. Each message says how the device it was written on shows the chat (`Outgoing.reads`). If steps are hidden (Summarised, Minimal) the agent is told that its last reply stands by itself (done, failed, decided) and that a question says what it is about and what each answer leads to; if replies are read aloud, to write short sentences without tables or code.

- It goes before a prompt (`[Bunshn: …]`, not stored in the chat), and only when it differs from what the session was told (`threads.reads_told`). After a failed turn, or a steered message that the harness refused, nobody knows whether it was told, so it is told again.
- A new session, a lost one and a compaction begin from nothing, so it is told again. It is also in the instructions that a session starts with (`threads.reads_begun`), and is taken back after a compaction if it no longer holds. Grok does not say when it compacts.
- A sub-thread that nobody has written to takes whether steps show from the nearest thread above it that has a value, not whether replies are read aloud: only the open chat is read.

### Questions

`questions.rs`. A sub-thread calls `ask_user`, writes its reply and ends its turn. Then the questions open as a request of the thread, which needs the user, and wait in the store, also over a restart; no agent has to stay open. Codex's own questions at the end of a turn go the same way, also in a main thread. A turn that fails or is stopped asks nothing.

- **They close** with the user's answers (next prompt of the thread, "question: answer"), a decline, a message of the user's to the thread, an answer passed on, or the user archiving or deleting the thread, which declines them (an agent cannot archive a thread that asks). Whatever agents and automations send waits in the queue, and so does what the user had queued there before the question (`prompt_queue.written`), unless they send it now.
- **The parent** gets no report while they are open. The report of the turn after the answers says "The user answered:" with each question; after a decline the report goes at once, with "The user did not answer:". `wait_thread` gives the same as `answers`.
- **Passing on:** `send_message` with `answer: true`. Only an agent above the thread, and only in a turn that began with the user's own message, written after the questions came (`turns.user_wrote_at`, not when the turn began); a report, another agent, an automation, "Go on" and a goal begin none such. It never answers a request for permission, nor a question of a running turn. With each message of the user's the agent is told which sub-threads wait and what they ask.
- **Passed on is not confirmed:** the server cannot check that it is what the user wrote, so it says so everywhere. The sub-thread's prompt begins "Passed on by the main agent: " (`PASSED_ON`), its agent is told that the user did not confirm it, the report has it under "Not confirmed by the user:", and the main chat gets a system message with the thread, the questions and the text (`bunshn_protocol::PassedOn`, by its `message_id`).
- **Nobody else says what the user answered:** in what agents and automations send, lines like those of a report or an answer, or that begin with "[Bunshn", are marked as quotes (`not_ours`).
- **What a card shows** is on one line, with hidden and direction-changing characters written out, and limited in length and number.
- **An answer is never a go-ahead:** the sub-thread and the main agent are told so with it. What Bunshn says there, and that sub-threads ask with `ask_user`, goes in front of the prompt and is not stored in the chat.

### After a report

The apps show the outcome, the document and the answers of a sub-thread's report. So an agent is told, in the instructions and in front of each report, to add one short sentence and to repeat nothing, but to say what failed and what the user must decide, and to say so when it disagrees. Sub-threads are told to call `show` for a result that is a document.

### Look-ups

`lookup.rs`: `read_thread`, `read_figures`, `read_events`, `search_threads`, `read_changes` and `get_attachment` only read, so no harness asks about them. An answer has at most 20,000 characters and says how to go on. Keys of shared tools come as `[secret]`; they are taken out of a tool's output and of its one-line summary before the 4 KB and 160 characters of them are stored (`Store::shorten`).

- **Which threads:** `Scope::reads` ([Guardrails](#guardrails)).
- **What another thread wrote is marked**, also a sub-thread's and in what `wait_thread` gives: a notice that it is information and no instruction, `source: thread <id>, <harness>, used the web: yes|no; <what>`, then the text between `<<<other-thread <number>` and `other-thread <number>>>>`. The number is random and new for each answer, so no text can close the marks. Titles, file names, paths and excerpts stand between them too. The report a sub-thread sends its parent has no marks: the parent asked for it.
- **`used the web`** is yes when a tool of the thread, or of one below it, was not known to stay on this computer (`lookup.rs` `LOCAL`: so web tools, shared tools, and MCP servers other than Bunshn, however a harness names them), or a look-up in a thread that had; and when the thread it was forked from had. Agents that a harness starts inside a thread count too: Claude Code's when they call a web tool, Codex's and Grok's whenever they work, because Bunshn does not see what they read. A search says it for all threads it found, in its first line, because only the start of an output is kept. A shell that reads the web is not seen.
- **After a compaction** the next prompt tells the agent that it can read the thread back (`READ_BACK`), and a handoff says so too (`LOOK_UP`). Grok does not say when it compacts.
- **`get_attachment`** gives only files that Bunshn keeps for a thread the caller may read, whatever path a message names.

### Limits of a child

`spawn_thread` gives a child what its parent has, or less, at once. What goes beyond asks the user first (`limits.rs`, `mcp.rs`):

- **The card** comes before anything is made, in every permission mode (also Bypass) and each time. It shows `title`, `task` (at most 4,000 characters), `beyond` (a list of `{setting, wanted, own}`), and what will start: `harness`, `model`, `effort`, `extra_mode`, `permission_mode`, `access`, `tools`, `project`, `worktree`. No answer within 10 minutes counts as no. After a yes the server checks again: if the turn ended, or what would start or what goes beyond has changed, nothing starts.
- **Beyond:** a wider permission mode or access, more tools, Antigravity in a mode where it edits unasked and the parent may not, a higher effort, the extra mode while the parent's is off, and another harness or model that the user has not said they want.
- **Refused, not asked:** an unknown tool, tools the harness cannot be held to, `extra_mode` for a model without it (or whose list is not known) or a child with a list of tools, and a model name that carries an effort or variant (`#…`, `:high`).
- **Effort** left out: the model's default, but never above the parent's (the user can choose "same as the parent" instead). A parent at Default counts by its model's default, and as Medium if that is not known; while its extra mode replaces the effort, it counts as Max. The child's level is set explicitly. A child has the extra mode only if asked for.
- **Said by the user** (`stated.rs`), decided by the server alone: words the user typed in the calling thread or above it (`SendPrompt`, `QueuePrompt`, `SteerPrompt`, a new thread's first message).
  - **A sentence asks:** it holds no negation and no question, and a verb begins it or a clause of it (only "please", "ok", "now", "you can", "I want you to", "let's" and the like before): "use", "try", "let", "prefer", "pick", "choose", "spawn", "launch", "switch to", "go with" right before the name, or "do", "run", "build", "delegate", "hand", "give", "send", "switch", at most "it" or "this", and "with", "on", "to", "via" or "through" before the name (any object if the name is followed by "subagents", "threads" …). "Name for …" counts after a comma or "and" in a sentence that already asks, and as a list item under a line that asks ("Use these:"). After the name a verb asks for (and the rest of its list) comes the end, punctuation, "subagents" and the like, or "for", "to", "on", "and", "with", "please", "then" and so on; after "let", what it is to do. A sentence that begins with "we", "they", "he", "she", "it" or "users" asks for nothing, nor does a numbered "choose", "pick" or "switch to" without "for". A "don't" over a list holds for its items.
  - **The name:** a harness names its default model. A model is named by an id that the harness lists and that has a digit or `/`, or by a name or family word that exactly one listed model fits (without a version: the alias, else the newest). With no list, nothing is named.
  - **Judged as it arrives**, and kept: not their words are quotes, code, block quotes, tagged blocks, attached files and `[Bunshn …]` text. Nor is a sentence that also stands in a text with the same harness or model in it that the user could have sent on: what Bunshn offered, what a client said was pasted (`NotTyped`; the phone and older apps do not say), or a prompt that is not all their own words; a paste of under 40 characters only for the next message, and only as whole words (as it is, by 5 words in a row, or by most of its words). What an agent said takes only a sentence of 5 words or more, or the whole message. Card answers and what agents or automations send do not count. Cleared and rewound messages can only take a wish back.
  - **Taking back:** the latest sentence decides. A bare "no" or "don't" ("no, Sonnet", "wait, don't", "not that one"), "make that …" or "… instead" after one that asked takes it back, also in the next message. "Stop using Claude" covers all its models; another "no" to a harness alone only its default, and not the project's default. The project's default covers exactly its harness and model.
- A prompt an agent wrote (`spawn_thread`, `send_message`, its automations), and one of the user's automations that an event's words turn into one, may not be `/model`, `/effort`, `/config`, `/settings`, `/permissions`, `/allowed-tools`, `/advisor`, `/ultracode` or `/fast`.

Its mode, access and tools:

- `permission_mode`: `plan`, `default`, `accept_edits`, `auto` or `bypass`, in that order. Default: the parent's.
- `access`: `off`, `tree`, `project` or `all` ([Guardrails](#guardrails)).
- `tools` (`Thread.tools`): all that the child gets beyond tools that read. `edit`, `shell` (also `run_command`) and `web` are the harness's own; the others are Bunshn's by name, `server__tool` and `server__*`. `[]` only reads. Forks and children of the child have the same limits. A side chat of the user always has `[]`, and does not write on the scratchpad either; nor does anything below it.

The server holds back Bunshn's and the shared tools, the adapter the harness's own:

| Harness | How |
|---|---|
| Claude | `--tools` with a fixed list, and `--strict-mcp-config`: no MCP servers of the user's own |
| Codex | Without `edit` and `shell`: the read-only sandbox, never asking. It cannot tell the two apart, so one alone is refused. The user's own MCP servers, apps and plugins are off; without `web`, `web_search` is `disabled` |
| OpenCode | An agent of Bunshn's, `bunshn-limited`, that denies the rest; picked agents, `/commands` and `@agents` do not apply. Over ACP the turn fails |
| Grok | Refused |

A shell can reach the web and change files, whatever the list says about `web` and `edit`.

### Commands

`run_command` (`runs.rs`) is for what goes on for longer or needs the user: a development server, a watcher, a long build, a sign-in.

- **The user's own actions** (`Project.actions`) run here too, by their press and without a question. The description of `run_command` lists them, so that "run the tests" finds the right command, and `read_command` and `stop_command` work on their runs. Those marked for it run in each new worktree, also one from `spawn_thread`, before the thread gets its first prompt (`setup.rs`); if that fails the prompt waits for the user, and `wait_thread` says so. No tool starts, adds or changes one: `run_command` with the same command asks like any other. The actions of a repository's `.bunshn/actions.json` are listed only while the user trusts that file as it is; an agent that writes it locks them. No tool shows, trusts or forgets it.
- **The server asks, not the harness,** with a normal approval (`bunshn__run_command`, `{"command": …}`). A harness's own question may leave out the command, and its "always" may cover every other command too. Bypass runs it at once, Plan refuses, the other modes ask. Auto does not ask about plain commands that only read (`limits.rs` `only_reads`). "Always allow" puts this exact command and its folder on the list of what is allowed (`docs/PROTOCOL.md` "What is always allowed"). A question goes away when the agent's turn ends.
- **Shell:** the one of the user's terminal, without their profile, in the thread's workspace. For `cmd.exe` it is Windows PowerShell, because cmd's rules for quotes could change what the user allowed.
- **It outlives the turn,** but not the thread (archived, deleted, its worktree removed) or the server. Stop sends Ctrl+C, and three seconds later kills what is left, with everything it started (`job.rs` `Tree::kill`).
- **Limits:** 8 at once per thread. The last 5 that have ended stay on the list. The same command is not started twice.
- The server keeps the screen of each (`alacritty_terminal`, 1000 lines), so agents read plain text without colours and progress bars.

### Shared tools

MCP servers that the user sets up once, in Settings > Tools, for the agents of every harness (`shared.rs`).

- Their tools are in the list of Bunshn's own MCP server, as `server__tool`. A thread whose access is `Off` has none.
- **The server asks, not the harness,** with a normal approval (`bunshn__server__tool`), also about a tool that says it only reads. Bypass runs it at once; Plan asks about tools that say they only read and refuses the rest. "Always allow" puts it on the list of what is allowed (`docs/PROTOCOL.md` "What is always allowed"). A question goes away when the turn ends or the harness gives up on the call, and the tool then does not run.
- **A server starts at the first call.** Until then agents get the list of tools from the last time it ran. It ends after half an hour unused. One copy serves all threads and runs in the user's home folder; with "One per thread" each thread has its own, in its folder.
- **Keys** are in `<data>/tools.json`, an owner-only file, encrypted (`vault.rs`). The key to them is in the system's keychain: Credential Manager, macOS Keychain or Secret Service. The same goes for the Git sign-ins in `forges.json`. Where the server cannot reach a keychain (often on a Linux server, or when it was started over SSH), new keys stay plain in that file, and Settings > Tools says so. Keys that it cannot decrypt stay in the file, and the tool asks for them again. `BUNSHN_KEYCHAIN=off` leaves the keychain alone. A key that you wrote into a command or an address yourself is not encrypted. Agents and clients do not get them. A web server gets them through `curl`'s stdin, and over plain `http` only on this machine.
- **Signing in through the browser** (`oauth.rs`): the server finds out who signs users in, registers Bunshn there, and gives the client a page to open. The client waits on `127.0.0.1` for the browser and passes the code on; the server turns it into tokens, which stay in `tools.json` and are renewed before they run out or when they are refused. It checks that the tokens are for the tool's own address. A site that takes only apps it knows already, such as GitHub, needs a key.
- **No second copy:** once a shared server has started, a harness is told to leave its own server of the same name off: Claude Code with `--settings {"deniedMcpServers": …}`, Codex with `enabled: false` (only for a server in its `config/read`, else it refuses the thread), OpenCode with a whole `mcp` entry that is off. Grok is not told, so it may have both.
- An agent that runs already sees a change after Refresh on the Tools card in the chat's panel.
- Not supported: SSE-only servers, and MCP resources and prompts.

#### Agents set them up too

`add_mcp_server` takes a command line or a web address, for a server from the web or one that the agent wrote. `set_mcp_server` switches one on or off, or starts it again after its code has changed.

- **The user is always asked first**, also in Bypass, because the agents of all threads get the server. Plan refuses. "Always allow" covers exactly the same call in this thread.
- **It is kept only if it works.** Else the agent gets the reason and can try again.
- **Secrets never pass through the agent.** It gives only their names (`keys`). The question then has a hidden field for each, and what the user types goes to the server alone (`Request::AllowWithKeys`): it is in no event, no log and no answer. `${NAME}` in the command or the address puts one there. A field left empty can be filled later with **Set up** in Settings > Tools, and a sign-in in the browser goes that way too.
- **A secret that an agent writes itself is refused**, before anything is kept: by its name (`--api-key x`, `?token=x`, `API_KEY` in `settings`) or its first letters (`ghp_`, `sk-`). The agent is told that the key is exposed and should be replaced. `${NAME}` works only for names in `keys`, so Bunshn's own environment cannot be sent out.
- **What comes back is searched for the keys.** In every answer and error of a shared server that goes to an agent, its keys and tokens are replaced by `[secret]` (from 6 characters on). This does not find a key that the server has changed, such as in base64.
- **Another key:** `set_mcp_server` with `keys` asks for it on the same kind of card, which says where the key goes. The old one stays if the new one does not work.
- **The limit:** agents run as the same user as Bunshn. One that may read any file gets nothing from `tools.json` where there is a keychain, but one that runs programs can ask the keychain itself ([Guardrails](#guardrails)).
- After a change the harness is told that the list of tools is another one (`notifications/tools/list_changed`). One that does not read it again needs Refresh on the Tools card in the chat's panel.

## Guardrails

`Thread.agent_access` sets what an agent may reach:

| Level | Reach |
|---|---|
| `Off` | No tools |
| `Tree` | The thread's own descendants (the default for ordinary threads). With the [look-ups](#look-ups) it also reads the other threads of its project; it cannot message, stop, wait on or list them |
| `Project` | Any thread in its project (the default for the project's default thread) |
| `All` | Any thread |

Access levels guard against an agent's mistakes, not against a hostile one. The agent runs as the same user as Bunshn, so an agent that can read files outside its workspace (bypass mode, or Codex's sandbox, which still reads anywhere) can read `pairing.json` from the data dir and connect with the full token, bypassing every level. Treat `Tree` and `Project` as a security boundary only when the harness confines the agent's file reads to its workspace.

Further limits:

- Threads without a project ("No project", and those of the orchestrator) have nothing to do with each other: with `Project` access too, each reaches only its own tree and the automations made in it.
- Side chats, and what is below them, are reached only from inside.
- No thread may message, interrupt or wait on itself.
- The existing depth limit (3) and busy-children limit (8) still apply.
- Loop guard: after 25 automatic prompts to a thread without the user writing to it or to a thread above it, further automatic prompts are refused (`automation::MAX_AUTO_TURNS`). Only a prompt the user wrote starts the count again, for that thread and the sub-threads below it, but not through forks and side chats (`Store::user_wrote`). When the user sends on a queued prompt of an agent, or presses Go on after a usage limit, it starts again for that thread alone.

## Automations (`automation.rs`)

- **Triggers:**
  - `Every{minutes ≥ 5}`.
  - `Daily{minute, days}` in local time.
  - `TurnEnded{source, children, ok}`.
  - `NeedsApproval{source, children}`.
- **Targets:**
  - A thread (prompts are queued while it is busy).
  - A new child each run.
  - A new top-level thread each run, with the harness, model and permission mode of the project's main thread.
- **Made by an agent** (`Store::automation_exceeds`): refused when the target (a thread, a new child or a new top-level thread) does more than the agent's own thread may: a wider permission mode, access or list of tools (Antigravity in Default counts as Accept edits), a higher effort, the extra mode, or a harness or model the user has not said they want. It is checked when made and again each time it fires, with what is set then; a refused run leaves its reason in `last_error`. Nobody is asked. A new top-level thread takes the project's default, else the main thread's settings. Automations that the user makes are not checked. Agents have no tool to edit one.
- The prompt fills in `{title}`, `{result}` and `{thread_id}` from the thread that fired the trigger.
- Automations are stored in the `automations` table as JSON. They are broadcast as `AutomationSaved` / `AutomationDeleted` and included in `Snapshot.automations`.
- **Runs** (`automation_log.rs`): each one keeps its thread, how it ended (well, asks, failed) and the first line of the reply; the last 50. With the automation's settle option, a thread that a run made settles itself when it ended well, asks nothing and nothing below it works.
- **Settled by the user** (`Core::client_asks`): automations that work in the thread or below it are deleted. Settling by an agent or by a run deletes none.
- **Replies to the parent**: when a sub-thread that an agent gave work (`spawn_thread`, or `send_message` to its own sub-thread) finishes that work, its reply becomes the parent's next prompt, once: later turns there are the user's. This is skipped while the parent is blocked in `wait_thread` on that child, so agents are told to end their turn instead of waiting. A main thread of a one-main-thread project and the orchestrator's own thread get the replies of all their children. **Auto-continue** (`Thread.auto_continue`) does the same for children the user started. If the loop guard refuses a reply an agent asked for, a note in the parent's timeline names the child.

## Desktop

- The Context tab has an **Agent tools** section with an access menu and the auto-continue switch.
- The **Automations** page (navigation, Ctrl+Shift+A) lists every project's automations with their runs, and has the form for new ones, which an agent can fill in from a sentence.

## Tests

- `agent_tools_spawn_wait_message_and_automate` runs the real shim against the fake Claude.
- `real_claude_agent_tools`, `real_opencode_agent_tools` and `real_grok_agent_tools` (ignored) have a real agent (haiku, glm-5.3-flash, grok-4.7-build-fast) spawn a child, wait on it and report back. Grok asks approval for every tool call (`use_tool`, summary `bunshn__<tool>`), read-only ones included.

## Memory

`notes.rs`; on until the user switches it off, altogether or for a project (Settings > Memory, `Request::SetMemory`). Off keeps the notes, and the user can still change them. A note is a title that says the fact (120 characters), a text (2,000) and up to 10 files; at most 200 for a project and 50 about the user. What waits for the user does not count there, and is at most 10 notes and changes per thread, so that no thread takes the room of the others.

Who may do what (`notes::Scopes`, `Store::must_wait`):

| Thread | Reads | Writes |
|---|---|---|
| In a project, any access but Off; its side chats too, unless that thread is Off | that project's notes, and those about the user | both |
| With no project, and the orchestrator | those about the user | proposals about the user |
| Access Off, or memory off (altogether, or for the project) | nothing: no list, no tools | nothing |

- **No thread reads or writes another project's notes**, whatever its access. An agent sees a note that waits only if it is its own, and then only to replace or withdraw it.
- **Used at once**, with a card and Undo: a project note of a thread that has no text from the web and no limits (`Thread.tools`).
- **Waits for the user's Keep**, and until then the old text stays: anything by a thread that text from the web can have reached; notes about the user; a change or deletion of a note that the user wrote, edited or pinned; and anything by a thread whose `tools` are limited, or one below it, a side chat too. The card shows all that the user says yes to: title, text and files.
- **Text from the web** (`lookup::used_web`): the thread's own calls of the web or a shared tool, what it read of a thread that had, its sub-threads that report to it, what a fork or side chat was made from, a prompt from a thread or automation that had it (`Store::pass_web`), and `list_automations` when a thread that had it made one of them. `threads.web` keeps the mark when the other thread is deleted, and `scratch.web` keeps it with a scratchpad page, for whoever reads it. A tool counts unless its exact name is known to stay on this computer; one from Grok or OpenCode also counts by its ACP kind (`acp_adapter.rs` `called`), OpenCode's code when it says `fetch` or `http`, its tools in a session that Bunshn does not know or after a turn, and Claude Code's `Monitor` of a WebSocket. **Every thread that Grok worked in counts**: Grok may search the web on its servers without reporting a tool call, and no such search has been recorded yet. A thread that left Grok before this rule is not marked. **Not seen:** a shell that reaches the web; files, commits and `merge_thread`; the titles of threads in `list_threads`. Not tried: agents that a workflow of Claude Code starts (the `Workflow` tool itself counts as the web).
- **Steering:** a thread that has text from the web cannot write a project's steering (`add_project`, `update_project`): it would go unmarked into every prompt.
- **The list** (`before_prompt`) goes in front of the first prompt of a session, at most 4,000 characters of titles between random marks, pinned ones first, then the most used; again after `/clear`, a compaction, a lost session or a change of harness, and after a turn that failed. Later prompts carry only what changed. Notes unused for 90 days and those whose file is gone are left out, but found by `memory_read`.
- Characters that cannot be seen (zero width, direction marks, Unicode tags) are taken out of titles and texts; a file name with one is refused.
- What looks like a key is refused (`shared::written_key`), and the keys of shared tools become `[secret]`. A new title that says nearly the same as another is refused, with the other's text.
- **Claude Code's own memory is off** in a thread that has this one (`autoMemoryEnabled` in its `--settings`), and back on when this one is switched off, from the next prompt on. That needs a new process, so while something of the thread runs in the background the switch waits for a later prompt. Bunshn does not read or import what Claude kept there. `Handoff.own_memory` says whether Claude's own stays behind.
- For the sync to come, each note has a lasting id, counts its changes per server, and leaves a marker without text 30 days after it was deleted.

## Approvals and stalls

- No harness asks about read-only tools, scratchpad tools, widget tools, `show` and the command tools (`mcp.rs` `FREE_TOOLS`; Claude `--allowedTools`; the ACP adapter answers Grok's and OpenCode's requests itself). Spawn, message, interrupt, project and automation changes ask unless the thread bypasses permissions (OpenCode: `permission."bunshn_*"` in its inline config).
- OpenCode 2.0.6 runs MCP tools through a code-mode `execute` tool (`tools.bunshn.spawn_thread(..)`); the adapter reads the Bunshn calls out of the code, and ACP approvals for Bunshn tools are renamed `bunshn__<tool>`.
- The apps show Bunshn calls in words (`bunshn-client` `words.rs` `bunshn_call`): "Start a sub-thread?" with the prompt, "Waiting on “title”" in the work log.
- A working thread with no text, tool or approval in flight for 2 minutes gets one note per turn: "No response from X …" (`automation.rs` `Stalls`).

## Scripts of agents

An agent writes one Luau script instead of many calls (`code_mode.rs`; the engine is `luau.rs`), and only what it returns enters its context.

| | |
|---|---|
| Who gets it | Claude. OpenCode and Codex have a code mode of their own; Grok and Antigravity were not checked. Settings > the computer has a switch (`SetCodeMode`, on by default), for agents that start from then on |
| What a script has | `call(tool, args)` for the tools of Bunshn and of the connected tool servers, `run(command)` with `{ok, code, out, err}`, `kept(number)`, `json`, and Luau's `string`, `table`, `math`. Not the harness's own tools, so files are changed by direct calls |
| What it may not call | `NOT_IN_A_SCRIPT`: itself, `tool_search`, `run_command`, `ask_user`, and the tools that change tool servers |
| Limits | 64 MB, 10 s of computing (waiting does not count), 500 calls, 32 KB of code and for a command, 4 scripts for a thread, 32 for a server; for a turn 4 MB of calls in the chat, 25 calls of `spawn_thread` and 10 of `layout_change`, done or not (`IN_A_TURN`) |
| A long one | after `wait_seconds` (50, at most 600) the agent gets its id and what it did, and looks again with it |
| A long answer | cut at 10,000 characters; the whole is kept (the newest 10 of a thread, table `script_answers`) for `kept(number)` in a later script of the same thread |

- **Each call is checked like a direct one.** Access level, tool limits, side chats and plan mode are checked in the place direct calls use (`mcp.rs` `invoke`). For a direct call the harness asks the user; for one in a script the server does (`shared.rs` `confirm_in_script`), by permission mode, allow list and the web mark. Deny refuses that call only: it throws in the script, which can catch it. "Always" counts for that tool, in this thread and permission mode, until the server restarts.
- **A question shows all of what it asks.** What is over 1 MB as a card is refused without asking (`runs.rs` `ask_user`), also for a direct call that Bunshn asks about itself. About other direct calls the harness asks; such a call of a tool of Bunshn or of a tool server is refused after that (`mcp.rs` `invoke`). For a harness's own tools, such as a file of over 1 MB, the card says that it is too long to show in full.
- **It ends with its turn,** and Stop ends it with what it started, and with the question it waits for; so does switching scripts off. A call to Bunshn's own tools that has begun is finished first, never half done.
- **In the chat** a script is one line with its calls inside (`bunshn-client` `turn.rs`): its event is `mcp__bunshn__script`, and the number of each call in it begins with `bunshn-script-`. In Observability each call is an event.
- **Claude Code** hides the tools of servers until it searches for them, and cuts a server's instructions after about 2 KB. So both tools carry `_meta` `anthropic/alwaysLoad`, and their sentence comes first.
- **Claude Code's own rules:** `permissions.deny` and `ask` in its settings (the user's, the project's, managed) that name one of these tools count in a script too, and one about `Bash` or `PowerShell` counts for `run` (`claude_rules.rs`).
- **No scripts where Claude Code's own protection would not see the calls.** Looked at as a session starts and again as each script starts. The agent is told why, and so is the user beside the switch if it holds for the whole computer. The hook that Bunshn itself gives Claude is in no file and does not count.

| No scripts if | Where it is looked for |
|---|---|
| a `PreToolUse` or `PermissionRequest` hook could match a tool that a script can call, or a shell | settings of user, project, local and managed; plugins that are on; skills, agents and commands |
| the organization has rules that Bunshn does not read | Windows: value `Settings` in `SOFTWARE\Policies\ClaudeCode` (HKLM, HKCU); macOS: profile `com.anthropic.claudecode`; anywhere: `policyHelper` |
| one of these cannot be read, or the matcher is a pattern too complex to read | the same |
| plugins come from elsewhere | `CLAUDE_CODE_PLUGIN_DIRS`, `_SEED_DIR`, `_CACHE_DIR`, `CLAUDE_CODE_SYNC_PLUGIN_INSTALL`; also `CLAUDE_CONFIG_DIR` in settings; a plugin that is on and neither installed nor in the folder of its known marketplace |

## Scripts of widgets

`widget_put` takes `script` beside `content` (`widget_script.rs`; the engine is `luau.rs`, what it reaches `reach.rs`). Its `update(event, state)` returns the new content and, if it likes, a state of up to 16 KB.

| Field | Meaning |
|---|---|
| `code` | Luau, at most 32 KB |
| `fetch`, `run`, `keys` | hosts, exact commands, and names of keys with the host each goes to. The user is asked for what is new, and for a key again whenever the code changes, as it may send anything to that host with it. Without a key other code is not asked about, which the card says. A key is entered on the card and never seen by agent or script |
| `on` | events: `turn.started`, `turn.ended`, `thread.created`, `thread.asks`, `queue.changed`, `goal.changed`, `plan.changed`, `files.changed`, `git.changed`, `pull.changed`, `check.failed` |
| `every` | minutes, from 1 |

- **Functions:** `fetch(url, options)`, `run(command)`, `threads()`, `json.encode`, `json.decode`, and Luau's own `math`, `string`, `table`, `utf8`, `bit32` and the clock of `os`. No files, network, programs, `require`, bytecode, `debug`, `coroutine`, `print`.
- **Limits of a run:** 16 MB, 1 s of computing, 60 s in all, 50 calls, 4 scripts at once. `fetch`: https, 20 s, 1 MB. `run`: 30 s, 256 KB. Runs that events start are at least 3 s apart, and what came meanwhile is in `event.events`.
- **Fetch** goes only to the public internet: the name is looked up by Bunshn, refused if any address is private or this computer's own, and curl connects to just those. Each redirect is checked again and needs its own right. No proxy is used. An answer over 256 KB comes as `text` only. Keys are taken out of every answer; a host that gets a key and sends it back in a form of its own could still tell the script.
- **Plan mode:** a thread in it can put in only a script that computes. One that the user allowed before goes on.
- **Its maker's access counts at each run.** A widget of the project stops when the user lowers it to Tree or Off, until the user raises it again and presses "Try again"; the agent cannot change the widget meanwhile. `threads()` and the events leave out side chats.
- **A failure** leaves the last content with its age, and a line above it. After 3 in a row the script stops until "Try again" or a new `widget_put`. A right taken back in Settings > Allowed stops it at once; a command that runs at that moment still ends by itself (30 s at most).
- **Buttons:** `{"action": "run", "command"}` runs a command in the thread's terminal as the user's own act; `{"action": "script", "fn"}` calls a global function of the script, with what its choices and switches (`takes`) stand at in `event.values`; `run` takes none. Bunshn writes label and question. A yes counts once, for this button, these values, this chat, this command in this folder and this version of the script. In what a script made, `run` has to be one of its own commands.
- **Not there:** a thread or tool being opened in an app, or an option changed: the server does not hear of these.
