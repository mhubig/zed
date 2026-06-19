# New Thread Dialog and changed ⌘n behavior

We add a central New Thread Dialog (`OpenNewThreadDialog`, ⌘⇧n within the agent panel) for
configuring worktree, branch, agent (incl. Terminal) and — for the native agent — model, and we
change the existing `agent: new thread` (⌘n) to create a thread **directly** from the remembered
settings instead of inheriting from the active thread. The dialog's choices are persisted into the
existing global stores (agent → `LAST_USED_AGENT_KEY`, model → `default_model` setting) plus a new
"always new worktree" boolean setting (default on).

## Why

The previous flow scattered thread creation across several entry points and silently inherited
settings, with no discoverable way to choose worktree/branch/agent up front (see discussion #59557).
A single remembered configuration surface makes creation explicit and repeatable: ⌘⇧n to review/adjust,
⌘n (or ⌘⇧n + ⏎) to act on the remembered settings.

## Consequences

- ⌘n is muscle memory for many users and now behaves differently: with the "always new worktree"
  default it creates a fresh git worktree (detached HEAD on the default branch) and opens it in a new
  workspace on **every** invocation. This is intentional — it realizes the discussion's "always create
  a new worktree" goal — but is surprising without this context and costly to reverse once relied upon.
- Changing the model in the dialog mutates the **global** `default_model` setting, affecting other
  windows/threads. Accepted as the price of reusing existing stores rather than a separate preferences object.
- ⌘⇧n only opens the dialog when the agent panel is focused, so `workspace::NewWindow` keeps ⌘⇧n elsewhere.
