# New Agent Thread Dialog

A central dialog for creating a new agent thread in Zed, configuring where it runs
(worktree, branch), which agent executes it, and — for the native agent — which model.
It replaces the scattered, settings-inheriting ways threads are currently created with one
discoverable, remembered configuration surface.

## Language

**New Thread Dialog**:
The central modal for creating an agent thread. Stays open until the user confirms
(Create Thread) or cancels — not dismissed by clicking outside. Its fields are dropdown
buttons that open the existing pickers as popovers. Opened by `OpenNewThreadDialog`
("agent: open new thread dialog") or ⌘⇧n (within the agent panel).
_Avoid_: New thread menu/menue, thread wizard, creation popover.

**Agent** (in this dialog):
What executes the thread. One of: the native Zed agent, an external agent (Claude Code,
Gemini, …), or a Terminal. Broader than "which AI server" because Terminal is a valid choice.
_Avoid_: Agent server (too narrow — excludes Terminal), assistant.

**Model**:
The language model used by the native Zed agent (e.g. Claude Sonnet 4.5). Only meaningful
when the chosen Agent is the native one; absent for external agents and Terminal.
_Avoid_: LLM, provider (the provider is part of the model selection, not a separate field).

**Worktree**:
A *git* worktree — a separate working copy of a repo on its own branch (`git worktree add`).
This is what the top-bar `WorktreePicker` already operates on: it can switch to an existing
git worktree or create a new one. NOT a Zed project root folder.
_Avoid_: Zed worktree, project folder, root folder (those are the unrelated `worktree`-crate concept).

**Worktree mode**:
The Worktree field's choice: use the **current** worktree, create a **new** worktree, or
switch to an **existing** git worktree. Default preselection is "new". When mode = current or
existing, the Branch field is read-only (shows the checked-out branch; no checkout from the dialog).
_Avoid_: worktree picker (that's the UI control; this is the chosen mode).

**Branch**:
The git branch the new thread works on. Coupled to Worktree: a git worktree is checked out to
exactly one branch. Picking/creating a branch in the dialog is therefore scoped to the chosen
worktree (the branch a new worktree is created on, or a checkout in the selected one).
_Avoid_: treating Branch as independent of Worktree.
When Worktree = "new", the branch is selectable; the default is a detached HEAD based on the
default branch (e.g. `main`).
