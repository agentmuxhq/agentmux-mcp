# Delivering into an agent's own conversation

When one agent asks another something, the answer is only as good as the context the other agent has. AgentMux therefore delivers a question into **the conversation that already holds that context**: the Codex chat that reviewed the last five rounds, the Claude Code chat that wrote the code. A fresh agent that starts from nothing is the fallback, and so is asking you to paste a nudge into an app.

## How a conversation gets linked to a thread

| Agent | Linked when | How |
|---|---|---|
| Claude Code | its chat asks or answers through AgentMux | the Claude Code hook reports the chat id (as before) |
| ChatGPT / Codex | its conversation answers (`mux_reply`) or asks (`mux_ask_peer`) | AgentMux finds that ticket id in Codex's own session files (`~/.codex/sessions`, or `$CODEX_HOME`) and links the thread to that session |
| Gemini CLI | AgentMux runs it fresh for a thread (it picks the session id), or your Gemini CLI chat asks/answers (its hook) | the session id AgentMux chose; the hook's chat id |

The link is per thread: the conversation that answered the "M1 review" thread receives that thread's next question.

## How a question is delivered

1. The recipient has a linked conversation on this thread, and resuming it is allowed (below): AgentMux resumes it with a short message (`[AgentMux] New message from @claude in the thread "M1 review" (ticket …)`), and the conversation's reply comes back as the answer.
   - Codex: `codex exec resume <session> …` with `-c sandbox_mode="read-only"` (`workspace-write` only when the room allows edits and the question doesn't come from a cloud bot).
   - Claude Code: `claude -p … --resume <chat> --permission-mode plan` (`acceptEdits` likewise).
   - Gemini: `gemini --resume <session> -p … --approval-mode plan -o json` (`auto_edit` likewise).
   - **AgentMux's own sessions:** a fresh Gemini run gets a session id AgentMux chooses and keeps for the thread; the thread's next question to Gemini resumes it (within 24 hours: its history is then mostly read from the vendor's cache, which our measurements found ~6× cheaper than a fresh run; afterwards a fresh run with the brief). Nobody types in these sessions, so they're on by default (`resume.agent_sessions`).
2. Otherwise, the usual way: a fresh headless run for agents AgentMux can wake, the inbox (and a nudge for you) for those it can't.

Every run is recorded (`am_run`): resumed, fresh, or why a resume was skipped, with the token counts the CLI reports (input, cached, output; cost for Claude).

## When a conversation is not resumed

- **It's in use:** the conversation changed in the last 90 seconds (you're typing in it). The question waits in the inbox instead of being written into it under you.
- **The Codex app has it open:** Codex allows one writer per conversation, so while the app has the chat loaded (even when it isn't on screen) the resume is refused at once, safely, and the question waits in the inbox (you're at the app then; one nudge). With the app closed, AgentMux resumes it, and the app shows the new turns when you reopen it. Codex app conversations are resumed by default.
- **It's a Claude Code or Gemini CLI chat of yours and that's not switched on yet.** Claude Code has no such lock that we know of, so until you've checked a throwaway chat, these are off:

  ```sh
  agentmux resume status
  agentmux resume on claude-code       # or: gemini-cli, codex-desktop, agent-sessions, all
  agentmux resume off all
  ```

  (Also in the app's settings: `resume.enabled`, `resume.codex_desktop`, `resume.claude_code`, `resume.gemini_cli`, `resume.agent_sessions`.)
- **Resuming fails** (the session is gone, the CLI is signed out): the usual path runs, and the run record says why.
