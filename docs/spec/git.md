# Git

How Bunshn helps with git: branches, updates, conflicts, stash, pull requests, worktrees. The everyday commands are in the [user guide](../USER_GUIDE.md#git-worktrees-commit-push-pull-requests); the wire is in [PROTOCOL.md](../PROTOCOL.md).

## Ideas that hold everywhere

| Rule | Why |
|---|---|
| No Git screen. The branch label under the message box and in the header is a live menu | Git is a side of a thread, not a place |
| Trouble becomes a card in the chat with its actions on it | Like an approval |
| One hand-over: "Ask the agent" and "Fix failing check" put a ready message, with logs as files, in the message box. **You send it** | Logs are text by strangers; nothing goes to an agent unread |
| Nothing is lost silently. What is in the way is committed or stashed, as you choose. No forcing without a question that says what is replaced | |
| Only a person merges a pull request or force-pushes. No agent tool leads there | Public and final |
| Bunshn's merges and updates run no git hooks; only Commit and Push do | Hooks could come from the branch being merged |
| The shared local checkout moves all its threads, so every action there names them, and waits while one works | It surprises people |

Not a goal: commit graph, tags, renaming or deleting branches, squashing or reordering commits, a three-column merge editor, background updates.

## Branch menu

![The branch menu](img/git-branch-menu.svg)

- The top lists only what needs doing: pull, update from base, push. Up to date: nothing there.
- One box finds a branch or names a new one. A branch checked out elsewhere names its thread; git allows a branch in one place only.
- Opening the menu fetches, at most once a minute. Offline: last known counts and the reason. Nothing asks for a password.
- During a turn the switch rows are off. During a merge or rebase, switching and stashing are off.
- An ignored file that the other branch has (such as `.env`) stops the switch with its name, as a stash does not hold it.
- The **base** is the pull request's target, else the branch the worktree started from, else the default branch.

## Update from the base

A project setting: **Merge** (default) or **Rebase**. The button says which you get.

- Conflicts are looked for first, without touching a file.
- **Rebase** of a pushed branch asks every time: which commits get new ids, what it does to the pull request, with "Merge this time" as a way out. Nothing is pushed until you press **Force-push**, which only replaces exactly the commits last seen on the remote. Undo exists until then; old commits are kept 30 days.
- Where rewriting would hurt (others' commits, other threads built on the branch, the base itself, merge commits in it), Bunshn merges and says why.
- Merge into parent and "move back by merging" always merge.

## Conflicts

![The conflict card](img/git-conflict-card.svg)

| Press | Does |
|---|---|
| Ask the agent | Starts the merge, fills the message box with files and sides. The agent edits but does not commit |
| Solve here | Opens the first file: "Keep this", "Keep both", or type your own. A deleted or binary file: keep one side |
| Finish / Next commit | Only you. A rebase goes one commit at a time |
| Undo all | Back to the state before, byte for byte, until Finish |
| Not now | Nothing changed |

- **Why "agent solves, you press Finish":** the judgement stays with you, the work does not.
- The state is read from git and from a record written before the first file, so the card returns after a restart; nothing is undone by itself.
- In Plan mode only "Solve here" is offered.

## Stash

Used when uncommitted changes are in the way of a switch or update: **Commit…** or **Stash and switch**.

- All uncommitted changes, new and staged files too, not ignored ones. Kept byte for byte, per thread and branch, in Bunshn's own store, **not** in git's stash list: all worktrees share that list, so an agent's `git stash pop` could take the wrong one.
- Comes back by itself when the thread returns to the branch (after an update: when it is finished or undone). If both sides changed the same lines, no file is touched; a card offers solving it or **Keep as a branch**.
- After a switch made in a terminal it only offers "Bring back": an agent may be working.
- It survives the worktree's removal and archiving. Deleting a thread or project asks: keep as a branch, or delete too.
- Nothing is deleted before its copy was read back.

## Pull request card and checks

The card is a built-in widget ([widgets.md](widgets.md)), on the computer and the phone, which proves that a user's widget could do the same.

- Checks: failed first, then running, then passed (folded above 5). **Log** opens the end of the log, or the host's page.
- **Fix failing check** attaches up to three logs under what you had typed.
- "N commits not pushed" with Push, as checks are about what the host has.
- The host is asked every 30 s while checks run and the thread is watched, else every 5 minutes, and on push and sign-in. With no app connected, never.

| State | The card offers |
|---|---|
| All passed | Merge (method: only what the repository allows; then delete the branch and the worktree) |
| Running | Merge when ready, with Cancel (GitHub, GitLab). Elsewhere **no button**, rather than one that pretends |
| Conflicts with base | Update from base |
| Draft | Mark as ready |
| Review needed or blocked | The reason; no way round it |

- Merge, Merge when ready and Force-push ask in a dialog that names pull request, branch and commit, with focus on Cancel. The server sends the commit you saw; if someone pushed meanwhile, it asks again or refuses.
- Bitbucket's merge takes no commit, so a push between Bunshn's last read and the merge would be merged unseen.
- After a merge only a branch Bunshn made and a clean worktree are removed, and never what was not merged, nor a worktree with ignored files the project does not have the same; the card names these first.
- Hosts: GitHub (also Enterprise), GitLab, Bitbucket Cloud and Data Center, signed in per computer without the `gh` program. A GitHub token that cannot read checks shows only Actions jobs, and the card says so.
- An agent may place the pull request in its own card, to read, without buttons that change anything.
- **Differs from the design:** how to merge is three rows above Merge, not a menu on the button. The phone's card can merge too (the first phone design left merging out).
- Out of scope: review comments, approving, re-running checks, fixing in a loop (an [automation](automations.md) can).

## Worktrees

- A new thread works in the local checkout or its own worktree (branch `bunshn/<thread>`; folder and prefix are settings). Removing a worktree returns the thread, and the agent keeps the conversation.
- A new worktree holds only what git has. Per project: ignored files to copy (`.worktreeinclude` counts instead) and actions marked to run there ([project actions](files-and-preview.md#project-actions)).

### Moving a thread

![Moving to an own worktree](img/git-move.svg)

- **Out:** the dialog ticks the files this thread changed, not those of others, and says what stops (commands, terminal). Copy, compare, then remove; anything failing leaves the local files as they were.
- **Back**, asked each time: switch the local checkout to the branch (preselected), or merge the branch into what is checked out. Conflicts are found first.
- Only between turns; sub-threads in the folder move along; stashes go with the thread.
- The agent's session follows the folder. It is confirmed before the old folder goes, because a harness that silently keeps working in the old folder is the danger. One that cannot follow gets a [handoff](agents.md#context-that-moves-between-agents).
- Only a press of the user moves a thread.

## Merging sub-threads

- A sub-thread with its own worktree has **Merge into parent** (also the agent tool `merge_thread`, for a parent's own sub-threads during its turn).
- It needs committed work and idle threads. The parent's uncommitted changes stay; git refuses if one would be overwritten.
- On conflicts nothing is merged and the files are named. **Differs from the design:** there is no conflict card here; the sub-thread must merge the parent's branch into its own first.
- Not built: squash or rebase for this merge.

**Not checked:** rewinding after a branch switch (designed to be refused with "switch back first").
