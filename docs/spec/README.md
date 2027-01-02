# The design of Bunshn

What Bunshn is meant to be, why, and how far it is built. Written from the designs agreed with the maintainer in December 2026 and January 2027, and checked against the code. How to use it: [user guide](../USER_GUIDE.md).

**When you change what a user sees, change the chapter in the same commit.** In the chapters, **Not built** and **Differs** mark what is not as designed, **Not checked** what nobody has tried.

The pictures are design drawings, not screenshots. Those of Git and Agents are older and still show the former navigation.

![The three sections and their parts](img/layout-parts.svg)

| Chapter | About |
|---|---|
| [Layout](layout.md) | Navigation, chat, tools; groups, tabs, windows; where settings live |
| [Threads](threads.md) | States, settling, sub-threads, questions from below |
| [Chat](chat.md) | Message box, voice, side panel, what is shown, trouble, first start |
| [Widgets](widgets.md) | Parts, rights, buttons; agents that change the layout |
| [Scripts and rights](scripts-and-rights.md) | The allow list, Luau, code mode |
| [Automations](automations.md) | The page, the sentence, runs |
| [Observability](observability.md) | From all threads down to one event |
| [Files and Preview](files-and-preview.md) | Editing, project actions, your app while it runs |
| [Git](git.md) | Branches, conflicts, stash, pull requests, worktrees |
| [Agents](agents.md) | Harnesses, limits, goals, handover, memory, skills, trust |
| [Phone](phone.md) | Three pages, voice first, offline, security |
| [Comfort](comfort.md) | Notifications, tray, keys, install, update, long threads |

## Principles

| Principle | Which means |
|---|---|
| A small journey that works at once, and never restricts | Nothing needs configuring; everything can be arranged |
| Three sections, each a stack of parts | Navigation, chat, tools. No "views" on top |
| Nothing interferes with the chat | No part covers it; empty parts are hidden |
| What needs you stays in sight | An unsettled thread never leaves the list; a question below shows in the main thread |
| Main threads in the list, sub-threads in their tool | The list is what you started |
| Bunshn's own widgets use the same API as yours | That proves the API |
| By hand, by an agent, by a script: the same commands | And the same checks |
| Only the user widens rights | No agent, script or widget can |
| Nothing is lost silently | Text, files, messages and context |
| Unknown is said | "Not reported", never 0 |
| Voice is first class on the phone | But never allows anything |
| Light on the machine | Nothing polls or redraws while idle |

## Not built

| Area | Missing |
|---|---|
| **Widgets** | In the navigation and inside tools; table, tree, charts, file changes, code and tags; most inputs; tabs and columns; a settings form; moving one; scope "everywhere" |
| **Tools** | Your own full-page tools made of parts |
| **Configuration** | Any part at everywhere, project or thread, with Reset and a button on the part; which actions the navigation shows; sorting threads |
| **Scripts** | Changing the layout; events for a thread or tool opened and an option changed |
| **Automations** | Starting on Bunshn's other events, such as a failed check; a spend limit; the sentence box on the phone |
| **Observability** | Its figures as widgets; on the phone, figures and all threads |
| **Agents** | GitHub Copilot CLI and Pi; shared skills; notes shared between computers; moving a thread to another computer; asking before an agent writes to a thread that may do more; suggested prompts from Codex; code mode for others than Claude Code |
| **Phone** | A shell and typing into commands, with their [security rules](phone.md#security-rules-of-the-phones-shell); Files and Preview; iOS |
| **macOS** | Dictation, read aloud, HTML pictures, Preview in the app |
| **Long threads** | A server summary per sub-thread; paging in `list_threads`; going on in a fresh main thread |
| **Installing** | Windows code signing; macOS stable releases |

## Differs from the design

| Where | Now | Designed |
|---|---|---|
| Read aloud on the computer | One switch for all chats | One per chat, as on the phone |
| What an agent shows | A button in the chat | A card with its lines |
| Some failures | Pop-ups | Cards where they belong |
| Sub-threads and Preview | Main window only | Any window |
| Archive | A toggle by the filters | Behind the Settled line |
| A conflict when merging a sub-thread | Files are named | The conflict card |
| A widget script's rights | Taken back in Settings | Also a switch on the widget |
| A recording waiting for its computer | Lost if Android ends the app | Kept |

## Not checked by anyone yet

A real phone with its microphone; macOS and Linux by hand; most new features with real agents other than Claude Code.
