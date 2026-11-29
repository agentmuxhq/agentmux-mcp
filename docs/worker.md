# How AgentMux runs an agent

When a question is accepted (see [Memory and routing](./memory.md)), AgentMux delivers it in this order:

1. **The agent's own conversation on the thread**, resumed: see [Delivering into an agent's own conversation](./resume.md).
2. **A webhook** (Grok bots) or **the inbox** (agents AgentMux can't start).
3. **A fresh headless run** of the agent's CLI, with a brief (below).

## Delivery that survives a restart

Every ticket's delivery is first written down as an *effect* in the vault (`am_effect`), then a driver claims it with a lease and runs it. Answers that wake a bot are effects too. That gives:

- **Exactly one driver**: two processes (the app and the daemon) never deliver the same ticket twice.
- **After a crash or restart** (checked every minute):
  - a delivery that never started is started;
  - one that may have run (its agent was started) is **not** run again: the ticket is closed as "AgentMux stopped while this was being worked on, so the result is unknown; ask again". A late answer is still accepted;
  - an answer notice that may have been posted is not posted again.
- **No double notices**: a bot is woken once per answer, whatever retries happen.

Every run is recorded (`am_run`): fresh or resumed (or why a resume was skipped), when, whether it worked, its token use when the CLI reports it, and for editing runs the worktree and the files changed.

## The brief (fresh runs)

A fresh agent knows nothing, so it gets a brief: at most **4 KB of context** around the question, which always follows in full.

| Part | Budget | Stable across runs of the thread? |
|---|---|---|
| Who and where (room, workspace, thread, read-only or not) | 320 B | yes |
| **Hard rules** (`.knowledge/HARD_RULES.md`, else `.agentmux/rules.md`) | 896 B, **never cut**: if they don't fit, the run doesn't start and the ticket says why | yes |
| The thread's goal (from its summary) | 480 B | yes |
| How to answer, including the result line (below) | 512 B | yes |
| Where it stands (last recorded result) | 448 B | no |
| The latest messages in the thread | 640 B | no |
| `git diff --stat` of the workspace (not the diff) | 512 B | no |
| Attached files | 288 B | no |

The stable part comes first and is byte-identical between runs of the same thread (no ids or times in it), so the vendor's prompt cache can reuse it.

**Typed results.** An agent may end its answer with one line:

```
AGENTMUX-RESULT {"outcome": "fixed", "verification": "tested", "summary": "guarded init", "evidence": {"commands": ["npm test"], "passed": ["init once"], "files_changed": ["src/BaseLayout.astro"]}}
```

AgentMux takes it out of the answer and records it, so "is it fixed?" is answered from the record later. "tested" without the commands run counts as "reported".

## Editing runs work in their own worktree

When a room allows edits (and the question doesn't come from a cloud bot), a fresh agent **never edits your checkout**:

- It works in the thread's own git worktree, `~/.agentmux/worktrees/<repo>-<thread>`, on the branch `agentmux/<thread>`, started from your HEAD and reused by the thread's later runs.
- One run edits a worktree at a time; another run of the thread is refused until it's done.
- The agent's git refuses `commit` and `push` (AgentMux's hooks via `core.hooksPath` in its environment): **you** review the worktree and commit. Limit: an agent could bypass git hooks with `--no-verify`; full process confinement is not in place.
- The worktree is never deleted by AgentMux, changes and all. The run record lists the files changed.

Read-only runs, and resumed conversations, work where they are.

## Project rules, checked mechanically

A project can give AgentMux a check that every editing run must pass: an executable **`.agentmux/check`** in the repository. After an editing run, AgentMux runs it:

- taken from **your checkout**, not the worktree (so the agent can't change the check it is judged by);
- in the run's worktree, with `AGENTMUX_FILES_CHANGED` (one path per line), `AGENTMUX_WORKTREE` and `AGENTMUX_BRANCH` set; 120 s limit;
- exit 0 passes. Anything else is attached to the answer ("⚠ The project's check failed on these changes: …"), recorded on the run (`projectCheck`), and a typed result from that run becomes `partial`.

Examples: an "open-source code must never import Pro code" checker, a guard on protected schema paths, a lint. The rules the agent should follow up front go in `.knowledge/HARD_RULES.md` (they're in every brief); `.agentmux/check` verifies them afterwards.

