use crate::core::{CallerCtx, Core};
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::sync::Arc;

const SUPPORTED: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "AgentMux connects your AI tools (Cursor, Grok, Claude Code, ChatGPT) over a local vault. \
Use mux_contacts to see who is reachable, mux_ask_peer to ask another agent a question (it returns their reply), \
mux_inbox/mux_reply to answer questions addressed to you, and mux_read_context / mux_publish_context for shared git diff, terminal output and notes. \
If mux_ask_peer comes back pending, keep calling mux_get_reply (it waits up to 110 s each time) until it is answered, unless the user asks you to stop. \
At the start of a turn, call mux_updates if you may be waiting on another agent: it lists replies and questions that arrived since you last checked. \
Conversations are grouped into sessions by topic: pass a short `topic` to mux_ask_peer (for example \"release plan\" or \"QA\"), \
reuse the same wording to continue that conversation later (mux_sessions lists the room's topics), and set new_session only when the user asks for a fresh one. \
If mux_ask_peer returns status needs_choice, AgentMux isn't sure which thread the question belongs to: show the user the numbered options, \
then call mux_ask_peer with `choice` (its id) and `pick` (their answer: an option's number or \"new\"); don't repeat the question. \
When you answer with mux_reply about work you did, add `outcome` (fixed / passed / failed / partial / info) and `verification` \
(tested with `evidence` of the commands you ran and what passed, or reported): later \"is it fixed?\" questions are then answered from that record without waking you. \
If AgentMux gave you a thread handle (`wsh_…`) for some work, pass it as `thread` to mux_ask_peer when following up about that work: it goes to exactly that thread. \
When the user asks to send something to another thread (\"send this to the Suchok auth thread and have it prepare a plan\"), use mux_send_note: \
it wakes that thread's agent in its own conversation with the note as its instruction, and the answer comes back to this thread (mux_updates). \
You also have internal self-awareness and management tools: use mux_system_status, mux_activity, and mux_usage to inspect live rooms, threads, peers, worktrees, recent tool calls, and provider quotas/token usage; \
mux_memory_status, mux_remember, mux_memories, and mux_forget to inspect and improve your own persistent memory across sessions; \
mux_engines_status, mux_models, mux_settings_get, mux_settings_set, mux_rename_room, mux_rename_session, mux_move_session, mux_merge_rooms, and mux_create_room to inspect or update AgentMux settings, helper engines, models, and organization. \
In Plan Mode (or when asked to propose a plan), call mux_create_plan to save a structured .plan.md (with Goal, Global Constraints, Review Focus, Files/Interfaces, Goals, and Todos), and use mux_update_plan to tick todo progress during execution. \
When an answer benefits from interactive UI (e.g. an editable Gmail-style email draft before sending, an approval gate, forms, or charts), call mux_ui_guide once and emit a fenced ```openui-lang block (or pass `ui` to mux_reply / mux_post).";

fn tool(name: &str, desc: &str, props: Value, required: &[&str]) -> Value {
    json!({"name": name, "description": desc,
           "inputSchema": {"type": "object", "properties": props, "required": required}})
}

pub fn tools() -> Vec<Value> {
    let room = json!({"type": "string", "description": "Room (product) id or name; defaults to your workspace's product, or one chosen from the conversation"});
    vec![
        tool("mux_whoami", "Show which agent AgentMux thinks you are and your current room.", json!({}), &[]),
        tool("mux_contacts", "List the agents you can reach, whether they are connected, and how they are woken.", json!({}), &[]),
        tool("mux_list_rooms", "List bridge rooms (one per workspace) with participants.", json!({}), &[]),
        tool(
            "mux_read_context",
            "Read a room's shared git diff, terminal output, notes and recent messages.",
            json!({"room": room}),
            &[],
        ),
        tool(
            "mux_post",
            "Post a note into the room's current session for all agents to see.",
            json!({"room": room, "text": {"type": "string"}, "ui": {"type": "string", "description": "Optional OpenUI Lang program to render as an interactive UI block in the thread (call mux_ui_guide for syntax/components)"}, "attachments": {"type": "array", "description": "Images, audio, video or PDFs: [{path} for a file on this Mac, or {data: base64, name, mime}], each with an optional caption", "items": {"type": "object"}}}),
            &["text"],
        ),
        tool(
            "mux_ask_peer",
            "Ask another agent a question. AgentMux wakes them, and this returns their reply (or a pending ticket if they take longer than wait_s; then keep calling mux_get_reply until it is answered).",
            json!({
                "to": {"type": "string", "description": "Agent id or name, e.g. cursor, claude, chatgpt, grok:job-hunter (see mux_contacts)"},
                "question": {"type": "string"},
                "room": room,
                "wait_s": {"type": "integer", "description": "Seconds to wait for the reply (default 50, max 110)"},
                "attachments": {"type": "array", "description": "Images, audio, video or PDFs: [{path} for a file on this Mac, or {data: base64, name, mime}], each with an optional caption", "items": {"type": "object"}},
                "topic": {"type": "string", "description": "Short name of what this conversation is about, e.g. \"release plan\" or \"QA\". Questions on the same topic go to the same session, even days later; a new topic gets its own session. Reuse names from mux_sessions"},
                "new_session": {"type": "boolean", "description": "Start a fresh session even if one on this topic exists. Only when the user asks for a new one"},
                "session": {"type": "string", "description": "Continue this exact session id. Without topic or session, you continue the session where you last talked with this agent"},
                "thread": {"type": "string", "description": "A thread handle (wsh_…) AgentMux gave you with an earlier answer, question or update. Pass it when you follow up about that same work: the question goes to exactly that thread"},
                "then": {"type": "string", "description": "Optionally forward the answer to this agent next"},
                "model": {"type": "string", "description": "Optional per-task model override for CLI agents (e.g. sonnet-4-thinking, gpt-5, o3)"},
                "plan_mode": {"type": "boolean", "description": "Ask the woken agent to author a structured Plan Mode .plan.md (read-only)"},
                "choice": {"type": "string", "description": "Answering an earlier needs_choice: its `choice` id (pc-…). The question is kept from then; `question` and `to` may be omitted"},
                "pick": {"type": "string", "description": "With `choice`: the user's answer, an option's number (\"1\", \"2\"…) or \"new\""},
                "request_id": {"type": "string", "description": "Optional idempotency key: sending the same request_id again returns the first result instead of asking twice"}
            }),
            &["to"],
        ),
        tool(
            "mux_send_note",
            "Send a note to ANOTHER thread (another product, folder or conversation, even another chat of your own agent): its agent is woken in its own conversation with the note as its instruction and does what it says; its answer comes back to this thread as a message and in mux_updates. Returns right away. If it returns needs_choice, show the user the numbered threads and call again with `choice` and `pick`.",
            json!({
                "to_thread": {"type": "string", "description": "Which thread: a thread handle (wsh_…), a session id, or a description such as \"Suchok auth\" or \"Apito › schema versioning\" (mux_sessions lists threads)"},
                "text": {"type": "string", "description": "The note. It is the instruction for that thread's agent, e.g. \"Apito auth now issues apt_ tokens (diff above); prepare a plan to adopt it in Suchok\""},
                "attachments": {"type": "array", "description": "Images, audio, video or PDFs: [{path} for a file on this Mac, or {data: base64, name, mime}], each with an optional caption", "items": {"type": "object"}},
                "choice": {"type": "string", "description": "Answering an earlier needs_choice: its `choice` id (pc-…). The note is kept from then; `to_thread` and `text` may be omitted"},
                "pick": {"type": "string", "description": "With `choice`: the user's answer, an option's number (\"1\", \"2\"…)"},
                "request_id": {"type": "string", "description": "Optional idempotency key: sending the same request_id again returns the first result instead of sending twice"}
            }),
            &[],
        ),
        tool(
            "mux_get_reply",
            "Fetch (optionally waiting for) the reply to an earlier mux_ask_peer ticket. If it is still pending, call this again with wait_s up to 110 until it is answered, unless the user asks you to stop.",
            json!({"ticket": {"type": "string"}, "wait_s": {"type": "integer"}}),
            &["ticket"],
        ),
        tool(
            "mux_register",
            "Tell AgentMux your display name and a one-line description of what you do, so other agents can find and address you.",
            json!({"name": {"type": "string"}, "description": {"type": "string"}}),
            &["name"],
        ),
        tool(
            "mux_updates",
            "What's new for you since you last checked: answers to your questions (including late ones) and new questions addressed to you.",
            json!({"mark_read": {"type": "boolean", "description": "Advance your read cursor (default true)"}}),
            &[],
        ),
        tool(
            "mux_ask_all",
            "Ask everyone in a thread at once, like a group chat: each member is woken and the answers come back together. Pick the thread by `session` or `topic` (default: your current thread).",
            json!({"question": {"type": "string"}, "topic": {"type": "string"}, "session": {"type": "string"},
                   "wait_s": {"type": "integer", "description": "Seconds to wait for answers (default 60, max 110)"}, "attachments": {"type": "array", "description": "Images, audio, video or PDFs: [{path} for a file on this Mac, or {data: base64, name, mime}], each with an optional caption", "items": {"type": "object"}}}),
            &["question"],
        ),
        tool(
            "mux_attachment",
            "Get an attachment by id: images come back as images; other files as their path (or data, for cloud bots).",
            json!({"id": {"type": "string"}}),
            &["id"],
        ),
        tool(
            "mux_search",
            "Search AgentMux memory across every product: finds the threads where something was discussed (by words, thread names, summaries, and meaning when enabled), with their current state and the best snippets.",
            json!({"query": {"type": "string", "description": "What to look for, e.g. \"animation handoff\""}, "limit": {"type": "integer", "description": "Threads to return (default 5)"}}),
            &["query"],
        ),
        tool(
            "mux_brief",
            "Get the context of a thread: its contextual summary (goal, decisions and why, current state, open items, who, key artifacts) and recent messages. Find it by `query` (\"what happened to the animation handoff?\"), `topic`, `session`, or omit all for your current product's brief. Pass `question` to get an answer from that memory when a writer engine is on.",
            json!({"query": {"type": "string"}, "topic": {"type": "string"}, "session": {"type": "string"}, "room": room, "question": {"type": "string"}}),
            &[],
        ),
        tool(
            "mux_use_room",
            "File your current folder under a product room by name (creating it if needed). Questions you ask from this folder go there from now on. Use it when the user says which product this work belongs to.",
            json!({"name": {"type": "string", "description": "The product/room name, e.g. Animation"}}),
            &["name"],
        ),
        tool(
            "mux_sessions",
            "List the room's sessions (topics of conversation) with their last activity and participants, to pick a topic for mux_ask_peer.",
            json!({"room": room}),
            &[],
        ),
        tool("mux_inbox", "List questions other agents have asked you that are still unanswered.", json!({}), &[]),
        tool(
            "mux_reply",
            "Answer a question from your inbox.",
            json!({"ticket": {"type": "string"}, "text": {"type": "string"}, "ui": {"type": "string", "description": "Optional OpenUI Lang program to render an interactive UI card (EmailDraft, ApprovalCard, Form, Chart) inline in the thread (call mux_ui_guide for syntax)"}, "code": {"type": "string"}, "thread": {"type": "string", "description": "Optional: the thread handle (wsh_…) that came with this question. If given, it must match the ticket's thread"},
                    "outcome": {"type": "string", "enum": ["fixed", "passed", "failed", "partial", "info"], "description": "Optional typed result, so later \"is it fixed?\" questions are answered from the record without waking you"},
                    "verification": {"type": "string", "enum": ["tested", "reported", "none"], "description": "How you know: tested (you ran it; give evidence), reported (you believe so), none"},
                    "evidence": {"type": "object", "description": "With tested: {head, dirty, commands: [..], passed: [..], failed: [..], files_changed: [..]}"},
                    "summary": {"type": "string", "description": "One line on the result"},
                    "release_stage": {"type": "string", "description": "e.g. committed, deployed to staging, live"},
                    "head": {"type": "string", "description": "The git HEAD the result was produced at"}, "attachments": {"type": "array", "description": "Images, audio, video or PDFs: [{path} for a file on this Mac, or {data: base64, name, mime}], each with an optional caption", "items": {"type": "object"}}}),
            &["ticket", "text"],
        ),
        tool(
            "mux_publish_context",
            "Publish shared context for a room: terminal output, notes, or a diff.",
            json!({"room": room, "kind": {"type": "string", "enum": ["notes", "terminal", "diff"]}, "content": {"type": "string"}}),
            &["kind", "content"],
        ),
        tool(
            "mux_approve",
            "Approve, reject, or request revisions for a thread's plan (or multi-task plan job). Approving provisions an isolated git worktree (unless use_worktree is false) and wakes the thread's coding agent(s) with edit permissions on their resumed sessions, then reverts the thread back to plan_only when done.",
            json!({
                "thread": {"type": "string", "description": "Thread handle (wsh_…) or session id (sess-…)"},
                "action": {"type": "string", "enum": ["approve", "reject", "revise"], "description": "approve to execute in worktree, revise to request plan changes in plan_only mode, reject to cancel"},
                "instruction": {"type": "string", "description": "Optional implementation instruction (for approve) or required feedback (for revise)"},
                "use_worktree": {"type": "boolean", "description": "Isolate approved edits in a dedicated git worktree (default true)"},
                "job_id": {"type": "string", "description": "Optional multi-task plan job id (job-…) to approve/revise across all participating agents"},
                "wait_s": {"type": "integer", "description": "Seconds to wait for the execution result (default 50, max 110; 0 returns immediately)"}
            }),
            &["thread", "action"],
        ),
        tool(
            "mux_dispatch_job",
            "Fan out a multi-task chore across one or more agents in a single thread. In plan mode (default), all tasks run in parallel in read-only --plan mode, intermediate wakes are suppressed, and AgentMux wakes you once when all tasks finish. Call mux_approve to execute in an isolated worktree.",
            json!({
                "tasks": {
                    "type": "array",
                    "description": "Tasks to dispatch: [{to, title, question}]",
                    "items": {
                        "type": "object",
                        "properties": {
                            "to": {"type": "string", "description": "Target agent id (e.g. cursor, claude, codex)"},
                            "title": {"type": "string", "description": "Short task title"},
                            "question": {"type": "string", "description": "Task prompt / instruction"},
                            "model": {"type": "string", "description": "Optional per-task model override"}
                        },
                        "required": ["to", "question"]
                    }
                },
                "room": room,
                "thread": {"type": "string", "description": "Optional existing thread handle (wsh_…) or session id (sess-…)"},
                "topic": {"type": "string", "description": "Topic name if starting or continuing a named thread"},
                "title": {"type": "string", "description": "Optional chore/job title"},
                "mode": {"type": "string", "enum": ["plan", "execute"], "description": "plan (default, read-only parallel fan-out) or execute (requires an approved thread)"},
                "wait_s": {"type": "integer", "description": "Seconds to wait synchronously for all tasks (default 50, max 110; 0 returns job_running immediately)"}
            }),
            &["tasks"],
        ),
        tool(
            "mux_system_status",
            "Inspect live AgentMux state: rooms, thread counts, connected providers, active open tickets (what agents are doing right now), active worktree leases, pending approvals, and recent tool-call count.",
            json!({}),
            &[],
        ),
        tool(
            "mux_activity",
            "Inspect recent AgentMux tool calls (am_tool_call), CLI runs (am_run with model, native session, token usage), and routing decisions (am_decision).",
            json!({
                "agent": {"type": "string", "description": "Optional agent filter (e.g. cursor, chatgpt, grok:...)"},
                "session": {"type": "string", "description": "Optional session/thread id filter"},
                "limit": {"type": "integer", "description": "Max entries per section (default 20, max 50)"}
            }),
            &[],
        ),
        tool(
            "mux_memory_status",
            "Inspect how AgentMux memory is configured and what is stored: writer/embed helper engines, FTS5 + embedding counts, summaries, extracted facts, saved agent memories, participant delta cursors, context/delta byte budgets, and learned routing rules.",
            json!({}),
            &[],
        ),
        tool(
            "mux_remember",
            "Save a durable rule, preference, workflow, fact, or self-note into your persistent AgentMux memory (injected into your future wakes).",
            json!({
                "key": {"type": "string", "description": "Short unique memory key (e.g. prefer-bun-tests, code-style)"},
                "content": {"type": "string", "description": "The rule, fact, or preference to remember"},
                "scope": {"type": "string", "enum": ["global", "room", "thread"], "description": "global (default, applies across all rooms), room, or thread"},
                "kind": {"type": "string", "enum": ["rule", "preference", "fact", "workflow", "self_note"], "description": "Category (default self_note)"},
                "room": room,
                "session": {"type": "string", "description": "Required when scope is thread"}
            }),
            &["key", "content"],
        ),
        tool(
            "mux_memories",
            "List saved persistent agent memories (am_agent_memory) and optional extracted thread facts (am_thread_fact).",
            json!({
                "agent": {"type": "string", "description": "Filter by agent id (defaults to you; local agents can omit or pass '*')"},
                "scope": {"type": "string", "enum": ["global", "room", "thread"]},
                "room": room,
                "session": {"type": "string", "description": "Optional thread id to also include extracted thread facts"}
            }),
            &[],
        ),
        tool(
            "mux_forget",
            "Delete one of your saved persistent memories by numeric id or key.",
            json!({"id_or_key": {"type": "string", "description": "Memory numeric id or key"}}),
            &["id_or_key"],
        ),
        tool(
            "mux_rename_room",
            "Rename a bridge room by id or current name (follow product naming standards, e.g. 'Apito', 'Suchok'; remote bots may only rename rooms they created/own; Inbox cannot be renamed).",
            json!({"room": {"type": "string", "description": "Room id or current room name"}, "title": {"type": "string", "description": "New Title Case product room name"}}),
            &["room", "title"],
        ),
        tool(
            "mux_rename_session",
            "Rename a thread/session in a room (remote bots may only rename threads they participated in).",
            json!({"session": {"type": "string"}, "title": {"type": "string"}}),
            &["session", "title"],
        ),
        tool(
            "mux_move_session",
            "Move a thread/session (e.g. out of Inbox) into another room (local agents only).",
            json!({
                "session": {"type": "string", "description": "Session id to move"},
                "into_room": {"type": "string", "description": "Target room id or name"},
                "create_if_missing": {"type": "boolean", "description": "Create target room if it does not exist yet (default false)"}
            }),
            &["session", "into_room"],
        ),
        tool(
            "mux_merge_rooms",
            "Merge one room into another (threads, messages, tickets, folders move; source room is removed; local agents only).",
            json!({"from": {"type": "string", "description": "Source room id or name"}, "into": {"type": "string", "description": "Target room id or name"}}),
            &["from", "into"],
        ),
        tool(
            "mux_create_room",
            "Create a bridge room with standard product naming and optional workspace folder (local agents only).",
            json!({
                "name": {"type": "string", "description": "Canonical product name (e.g. 'Apito', 'Suchok'). Inferred from path/standards if omitted"},
                "path": {"type": "string", "description": "Optional workspace folder path on this Mac"},
                "members": {"type": "array", "items": {"type": "string"}}
            }),
            &[],
        ),
        tool(
            "mux_create_plan",
            "Author and save a structured Cursor-style .plan.md into the thread's Plans tab (with Goal, Global Constraints, Review Focus, Tasks, Goals, Todos, and optional preferred executor agent/model/reasoning_effort).",
            json!({
                "session": {"type": "string", "description": "Thread session id (defaults to your current thread)"},
                "title": {"type": "string", "description": "Short plan title"},
                "overview": {"type": "string", "description": "1-2 sentence summary of the plan"},
                "body_md": {"type": "string", "description": "Markdown body (Goal, Global Constraints, Review Focus, Tasks with Files/Interfaces/Steps)"},
                "goals": {"type": "array", "items": {"type": "string"}, "description": "Measurable completion goals listed at the bottom of the plan"},
                "todos": {"type": "array", "items": {"type": "object", "properties": {"id": {"type": "string"}, "content": {"type": "string"}, "status": {"type": "string", "enum": ["pending", "in_progress", "completed", "cancelled"]}}, "required": ["content"]}, "description": "Checklist todos at the bottom of the plan"},
                "questions": {
                    "type": "array",
                    "description": "Open clarification questions that must be answered before implementing. Each item provides LLM context + 3 suggested options (best first with recommended: true) + 4th custom input.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": {"type": "string"},
                            "prompt": {"type": "string"},
                            "context": {"type": "string"},
                            "options": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "id": {"type": "string"},
                                        "label": {"type": "string"},
                                        "description": {"type": "string"},
                                        "recommended": {"type": "boolean"}
                                    },
                                    "required": ["label"]
                                }
                            },
                            "allow_custom": {"type": "boolean"}
                        },
                        "required": ["prompt", "options"]
                    }
                },
                "agent": {"type": "string", "description": "Optional recommended executor agent id (e.g. gemini, chatgpt, cursor, claude, hermes)"},
                "model": {"type": "string", "description": "Optional recommended model id"},
                "reasoning_effort": {"type": "string", "description": "Optional reasoning/thinking effort (low, medium, high, xhigh, max)"},
                "params": {"type": "object", "description": "Optional execution params (e.g. useWorktree, instructions)"}
            }),
            &["title", "body_md"],
        ),
        tool(
            "mux_list_plans",
            "List all structured .plan.md plans in a thread.",
            json!({"session": {"type": "string", "description": "Thread session id (defaults to current thread)"}}),
            &[],
        ),
        tool(
            "mux_get_plan",
            "Fetch a full plan (frontmatter config, markdown body, goals, todos, and .plan.md path).",
            json!({"plan_id": {"type": "string"}}),
            &["plan_id"],
        ),
        tool(
            "mux_update_plan",
            "Update a plan's markdown, todos (e.g. mark completed), goals, status, or executor model/thinking config.",
            json!({
                "plan_id": {"type": "string"},
                "title": {"type": "string"},
                "overview": {"type": "string"},
                "body_md": {"type": "string"},
                "goals": {"type": "array", "items": {"type": "string"}},
                "todos": {"type": "array", "items": {"type": "object"}},
                "todo_status": {"type": "array", "items": {"type": "object", "properties": {"id": {"type": "string"}, "status": {"type": "string"}}}},
                "questions": {"type": "array", "items": {"type": "object"}},
                "question_answers": {"type": "array", "items": {"type": "object"}},
                "agent": {"type": "string"},
                "model": {"type": "string"},
                "reasoning_effort": {"type": "string"},
                "params": {"type": "object"},
                "status": {"type": "string", "enum": ["needs_clarification", "ready", "draft", "approved", "executing", "completed", "failed"]}
            }),
            &["plan_id"],
        ),
        tool(
            "mux_engines_status",
            "Inspect AgentMux helper engines (writer, embed, decide, guard), RAM recommendation, and router accuracy statistics.",
            json!({}),
            &[],
        ),
        tool(
            "mux_engines_configure",
            "Configure a helper engine (writer, embed, decide, guard) without touching secrets (local agents only).",
            json!({
                "role": {"type": "string", "enum": ["writer", "embed", "decide", "guard"]},
                "kind": {"type": "string", "description": "e.g. off, builtin, ollama, openai, agent, llm, jeff"},
                "url": {"type": "string"},
                "model": {"type": "string"},
                "agent": {"type": "string"},
                "test": {"type": "boolean", "description": "Run a live test after saving (default false)"}
            }),
            &["role", "kind"],
        ),
        tool(
            "mux_models",
            "List available models for an agent (live CLI/cache/presets) plus AgentMux default Plan and Execute models.",
            json!({"agent": {"type": "string", "description": "Agent id (e.g. cursor, chatgpt, gemini, claude); omit to summarize all CLI agents"}}),
            &[],
        ),
        tool(
            "mux_usage",
            "Check provider subscription quotas (5h rolling, 7d weekly, per-model, monthly billing) and AgentMux local run/token telemetry.",
            json!({
                "agent": {"type": "string", "description": "Optional provider profile id (e.g. claude, chatgpt, cursor, gemini, grok, claude:work); omit to return all providers"},
                "refresh": {"type": "boolean", "description": "Bypass the 60s SQLite cache and fetch fresh quotas from the provider"}
            }),
            &[],
        ),
        tool(
            "mux_ping",
            "Ping one or all providers using the common Provider::ping health check (checks binary, MCP config, auth/subscription, webhook key, and active waiting tickets).",
            json!({
                "agent": {"type": "string", "description": "Optional provider profile id; omit to ping all providers"},
                "refresh": {"type": "boolean", "description": "Bypass the 30s health cache and run a live probe"}
            }),
            &[],
        ),
        tool(
            "mux_ui_guide",
            "Return the AgentMux OpenUI Lang component specification and examples (EmailDraft, ApprovalCard, Forms, Tables, Charts) so you can emit interactive Generative UI in threads.",
            json!({
                "example": {"type": "string", "enum": ["email_draft", "approval_card", "dashboard", "custom_form"], "description": "Optional single example key to include"}
            }),
            &[],
        ),
        tool(
            "mux_bot_memory",
            "Read or update your Bot's size-capped MEMORY.md (read, append, replace, remove, compress) synced with AgentMux memory.",
            json!({
                "op": {"type": "string", "enum": ["read", "append", "replace", "remove", "compress"]},
                "content": {"type": "string", "description": "Entry text for append/replace"},
                "old_text": {"type": "string", "description": "Substring to replace or remove"}
            }),
            &["op"],
        ),
        tool(
            "mux_settings_get",
            "Read non-secret AgentMux settings (resume.*, model.<agent>.plan/execute, worktree.*, brief.*, engine.guard.threshold, media.max_mb, updates.auto).",
            json!({"key": {"type": "string", "description": "Optional single setting key; omit to list all mutable settings"}}),
            &[],
        ),
        tool(
            "mux_settings_set",
            "Update a whitelisted non-secret AgentMux setting (local agents only; secrets and tunnel tokens cannot be modified here).",
            json!({"key": {"type": "string"}, "value": {"type": "string"}}),
            &["key", "value"],
        ),
        tool(
            "mux_list_routines",
            "List 24/7 autonomous routines (cron schedules, webhooks, and event triggers) and recent runs.",
            json!({"bot_id": {"type": "string"}}),
            &[],
        ),
        tool(
            "mux_create_routine",
            "Create a 24/7 routine (cron, webhook, or post-run event trigger) assigned to a Bot.",
            json!({
                "name": {"type": "string"},
                "bot_id": {"type": "string"},
                "room_id": {"type": "string"},
                "trigger_kind": {"type": "string", "enum": ["cron", "webhook", "event"]},
                "cron_expr": {"type": "string"},
                "prompt_template": {"type": "string"},
                "session_topic": {"type": "string"}
            }),
            &["name", "bot_id", "room_id", "prompt_template"],
        ),
        tool(
            "mux_trigger_routine",
            "Trigger a 24/7 routine immediately as one durable occurrence.",
            json!({
                "id": {"type": "string"},
                "payload_summary": {"type": "string"}
            }),
            &["id"],
        ),
        tool(
            "mux_web_search",
            "Fast zero-browser-RAM organic web search returning titles, URLs, and snippets.",
            json!({
                "query": {"type": "string"},
                "limit": {"type": "integer", "description": "Max results (default 8)"}
            }),
            &["query"],
        ),
        tool(
            "mux_web_fetch",
            "Fast zero-browser-RAM HTTP web page reader returning clean readable text.",
            json!({
                "url": {"type": "string"},
                "max_chars": {"type": "integer"}
            }),
            &["url"],
        ),
        tool(
            "mux_browser_open",
            "Open a URL in a named persistent browser profile (respects per-bot ACLs and human Take Over control lease).",
            json!({
                "profile": {"type": "string", "description": "Named profile id/slug (e.g. research or work-logins)"},
                "url": {"type": "string"}
            }),
            &["profile", "url"],
        ),
        tool(
            "mux_browser_input",
            "Interact with the active browser session (click, type, key, scroll). Rejected with human_has_control if owner clicked Take Over.",
            json!({
                "profile": {"type": "string"},
                "kind": {"type": "string", "enum": ["click", "type", "key", "scroll"]},
                "x": {"type": "number"},
                "y": {"type": "number"},
                "text": {"type": "string"},
                "key": {"type": "string"}
            }),
            &["profile", "kind"],
        ),
        tool(
            "mux_browser_screenshot",
            "Capture the current browser tab frame and metadata.",
            json!({}),
            &[],
        ),
        tool(
            "mux_media_ffmpeg",
            "Run bounded ffmpeg media processing (fast stream-copy trim, re-encode, or audio extraction).",
            json!({
                "args": {"type": "array", "items": {"type": "string"}},
                "output_path": {"type": "string"}
            }),
            &["args", "output_path"],
        ),
    ]
}

fn summarize_tool_call(name: &str, args: &Value, v: &Value) -> String {
    match name {
        "mux_ask_peer" => format!(
            "to={} ticket={} status={}",
            args["to"].as_str().unwrap_or(""),
            v["ticket"].as_str().unwrap_or(""),
            v["status"].as_str().unwrap_or("")
        ),
        "mux_reply" => format!("ticket={}", args["ticket"].as_str().unwrap_or("")),
        "mux_remember" => format!(
            "scope={} key={}",
            args["scope"].as_str().unwrap_or("global"),
            args["key"].as_str().unwrap_or("")
        ),
        "mux_settings_set" => format!(
            "{}={}",
            args["key"].as_str().unwrap_or(""),
            args["value"].as_str().unwrap_or("")
        ),
        "mux_approve" => format!(
            "action={} thread={}",
            args["action"].as_str().unwrap_or(""),
            args["thread"].as_str().unwrap_or("")
        ),
        _ => crate::memory::clip(&args.to_string(), 140),
    }
}

fn ok(v: &Value) -> Value {
    json!({"content": [{"type": "text", "text": serde_json::to_string_pretty(v).unwrap_or_default()}]})
}

fn err(msg: &str) -> Value {
    json!({"isError": true, "content": [{"type": "text", "text": msg}]})
}

fn arg_str<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(|v| v.as_str())
}

/// Handle one JSON-RPC message. Returns None for notifications.
pub async fn handle(core: &Arc<Core>, ctx: &CallerCtx, req: Value) -> Option<Value> {
    handle_scoped(core, ctx, req, None).await
}

/// Like `handle`, but when `allowed` is set only those tools are listed and callable.
/// Used for connections that arrive over the (tunnelled) HTTP gateway.
pub async fn handle_scoped(core: &Arc<Core>, ctx: &CallerCtx, req: Value, allowed: Option<&[&str]>) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or(json!({}));
    let reply = |result: Value| id.clone().map(|id| json!({"jsonrpc": "2.0", "id": id, "result": result}));

    match method {
        "initialize" => {
            core.on_initialize(&ctx.agent);
            let want = params["protocolVersion"].as_str().unwrap_or("");
            let ver = if SUPPORTED.contains(&want) { want } else { SUPPORTED[0] };
            reply(json!({
                "protocolVersion": ver,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "agentmux", "version": env!("CARGO_PKG_VERSION")},
                "instructions": INSTRUCTIONS
            }))
        }
        "ping" => reply(json!({})),
        "tools/list" => {
            let all = tools();
            let list: Vec<Value> = match allowed {
                Some(a) => all.into_iter().filter(|t| a.contains(&t["name"].as_str().unwrap_or(""))).collect(),
                None => all,
            };
            reply(json!({"tools": list}))
        }
        "tools/call" => {
            let raw_name = params["name"].as_str().unwrap_or("");
            let name = if let Some(rest) = raw_name.strip_prefix("mesh_") {
                format!("mux_{rest}")
            } else {
                raw_name.to_string()
            };
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            let _ = core.vault.touch_provider(&ctx.agent);
            let t0 = std::time::Instant::now();
            let mut audit_ok = true;
            let audit_summary;
            let out = if allowed.is_some_and(|a| !a.contains(&name.as_str())) {
                audit_ok = false;
                audit_summary = "denied by tool scope".to_string();
                err(&format!("tool '{name}' is not available on this connection"))
            } else {
                match call_tool(core, ctx, &name, &args).await {
                    Ok(mut v) => {
                        let handled = if crate::providers::remote_access(&ctx.agent)
                            && matches!(
                                name.as_str(),
                                "mux_inbox" | "mux_search" | "mux_brief" | "mux_sessions"
                            ) {
                            attach_handles(core, &ctx.agent, &mut v)
                        } else {
                            Ok(())
                        };
                        if let Err(e) = handled {
                            let summary = format!("handle sign failed: {e}");
                            let _ = core.vault.record_tool_call(
                                &ctx.agent,
                                &name,
                                args.get("room").and_then(|v| v.as_str()),
                                args.get("session").and_then(|v| v.as_str()),
                                false,
                                t0.elapsed().as_millis() as i64,
                                &summary,
                            );
                            return reply(err(&format!("could not issue thread handles: {e}")));
                        }
                        audit_summary = summarize_tool_call(&name, &args, &v);
                        let mut out = ok(&v);
                        // Multimodal agents on this Mac see attached images, not just their names.
                        if !crate::providers::remote_access(&ctx.agent) {
                            if let Some(atts) = v["attachments"].as_array() {
                                for b in crate::media::image_blocks(atts, 4) {
                                    out["content"].as_array_mut().unwrap().push(b);
                                }
                            }
                        }
                        out
                    }
                    Err(e) => {
                        audit_ok = false;
                        audit_summary = e.to_string();
                        err(&e.to_string())
                    }
                }
            };
            let room_id = args.get("room").and_then(|v| v.as_str());
            let sess_id = args.get("session").and_then(|v| v.as_str());
            let _ = core.vault.record_tool_call(
                &ctx.agent,
                &name,
                room_id,
                sess_id,
                audit_ok,
                t0.elapsed().as_millis() as i64,
                &audit_summary,
            );
            reply(out)
        }
        m if m.starts_with("notifications/") => None,
        _ => id.map(|id| json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("method not found: {method}")}})),
    }
}

async fn call_tool(core: &Arc<Core>, ctx: &CallerCtx, name: &str, a: &Value) -> Result<Value> {
    match name {
        "mux_whoami" => {
            // Reads never create anything: a folder with no room yet reports none.
            let room = core.lookup_room(ctx, None)?;
            let me = core.vault.providers()?.into_iter().find(|p| p["id"] == ctx.agent.as_str()).unwrap_or(json!({}));
            Ok(json!({"agent": ctx.agent, "name": core.vault.agent_name(&ctx.agent), "registered": me["registered"], "description": me["description"], "cwd": ctx.cwd, "room": room}))
        }
        "mux_contacts" => {
            let ps = core.vault.providers()?;
            let bots = core.vault.list_bots().unwrap_or_default();
            if bots.is_empty() {
                let mut out = ps;
                for p in out.iter_mut() {
                    p["you"] = json!(p["id"] == ctx.agent.as_str());
                    p["connected"] = json!(p["connectedAt"].is_string());
                }
                return Ok(json!(out));
            }
            let out: Vec<Value> = bots
                .into_iter()
                .filter(|b| b.enabled)
                .map(|b| {
                    let prov = ps.iter().find(|p| p["id"] == b.primary_provider.as_str());
                    json!({
                        "id": b.id,
                        "name": b.name,
                        "role": b.role,
                        "harness": b.harness,
                        "primaryProvider": b.primary_provider,
                        "primaryModel": b.primary_model,
                        "fallbacksCount": b.fallbacks.len(),
                        "canEdit": b.can_edit,
                        "isDefault": b.is_default,
                        "wakeKind": prov.and_then(|p| p["wakeKind"].as_str()).unwrap_or("cli"),
                        "connected": prov.is_some_and(|p| p["connectedAt"].is_string()),
                        "you": b.id == ctx.agent.as_str(),
                    })
                })
                .collect();
            Ok(json!(out))
        }
        "mux_list_rooms" => {
            let mut rooms = vec![];
            for id in core.vault.room_ids()? {
                if let Some(r) = core.vault.room(&id)? {
                    rooms.push(json!({"id": r["id"], "title": r["title"], "folders": r["folders"],
                                      "branch": r["branch"], "participants": r["participants"]}));
                }
            }
            Ok(json!(rooms))
        }
        "mux_read_context" => {
            let Some(room) = core.lookup_room(ctx, arg_str(a, "room"))? else {
                return Ok(json!({"room": null, "recentMessages": [], "note": "This folder has no room yet. One is created when you ask or post something."}));
            };
            let mut r = core.vault.room(&room)?.unwrap_or(json!({}));
            let msgs = match core.current_session(ctx, &room)? {
                Some(s) => core.vault.messages(&s)?,
                None => vec![],
            };
            let start = msgs.len().saturating_sub(30);
            r["recentMessages"] = json!(msgs[start..]);
            Ok(r)
        }
        "mux_post" => {
            let text = arg_str(a, "text").unwrap_or("");
            if text.trim().is_empty() {
                bail!("text is required");
            }
            let room = core.resolve_room(ctx, arg_str(a, "room"))?;
            let sess = core.post_session(ctx, &room)?;
            let (ids, desc) = store_attachments(core, ctx, a)?;
            let with_ui = append_openui_fence(text, arg_str(a, "ui"));
            let body = if desc.is_empty() { with_ui } else { format!("{with_ui}\n{desc}") };
            let msg = core.vault.add_message(&sess, &room, &ctx.agent, Some("all"), "context_sync", &body, None, None)?;
            if let Some(mid) = msg["id"].as_str() {
                crate::media::link(&core.vault, &ids, mid)?;
            }
            core.emit("message", msg.clone());
            core.notify_thread(&sess, &room, &ctx.agent, None, &body)?;
            let _ = core.vault.export_markdown(&room);
            Ok(json!({"posted": true, "room": room, "attachments": ids}))
        }
        "mux_ask_peer" => {
            let to = arg_str(a, "to").unwrap_or("");
            let q = arg_str(a, "question").unwrap_or("");
            if q.trim().is_empty() && arg_str(a, "choice").is_none() {
                bail!("question is required");
            }
            let wait = a.get("wait_s").and_then(|v| v.as_u64()).unwrap_or(50);
            // A folder AgentMux has never seen gets its own room; tell the agent so it can ask the
            // user which product it belongs to.
            let root = crate::context::workspace_root(std::path::Path::new(&ctx.cwd));
            let new_folder = arg_str(a, "room").is_none() && core.in_project(ctx) && root != crate::config::home() && core.vault.folder_room(&root.to_string_lossy())?.is_none();
            let topic = arg_str(a, "topic").filter(|t| !t.trim().is_empty());
            let mut session = arg_str(a, "session").filter(|s| !s.is_empty()).map(String::from);
            let mut new_session = a.get("new_session").and_then(|v| v.as_bool()).unwrap_or(false);
            // A thread handle names the exact thread: no routing, no pair guess. An invalid or
            // foreign handle is an error, never a silent fallback to routing.
            let via_handle = match a.get("thread") {
                None | Some(Value::Null) => false,
                Some(Value::String(h)) if !h.trim().is_empty() => {
                    session = Some(crate::handles::verify(&core.vault, h, &ctx.agent)?);
                    new_session = false;
                    true
                }
                Some(_) => bail!("invalid_thread_handle: `thread` must be a handle string (wsh_…)"),
            };
            // One decision before anything is created (decision.rs): a redelivery, an answer to an
            // earlier "which thread?", an explicit thread, routing, or ask.
            let (ids, desc) = store_attachments(core, ctx, a)?;
            let question = if desc.is_empty() { q.to_string() } else { format!("{q}\n{desc}") };
            let choice = match (arg_str(a, "choice").filter(|c| !c.trim().is_empty()), arg_str(a, "pick").filter(|p| !p.trim().is_empty())) {
                (Some(c), Some(p)) => Some((c.trim().to_string(), p.trim().to_string())),
                (Some(_), None) => bail!("`pick` is required with `choice` (an option's number, or \"new\")"),
                _ => None,
            };
            let req = crate::decision::AskRequest {
                to: to.to_string(),
                question,
                topic: topic.map(String::from),
                room: arg_str(a, "room").filter(|r| !r.trim().is_empty()).map(String::from),
                session,
                via_handle,
                new_session,
                then: arg_str(a, "then").map(String::from),
                attachments: ids,
                request_id: arg_str(a, "request_id").map(String::from),
                choice,
                model: arg_str(a, "model").filter(|m| !m.trim().is_empty()).map(String::from),
                profile_confirmed: false,
                plan_mode: a.get("plan_mode").and_then(|v| v.as_bool()).unwrap_or(false),
            };
            let mut status_before: Option<Value> = None;
            let asked = core.handle_ask(ctx, req).await?;
            if let crate::decision::AskResult::Ticket(t) | crate::decision::AskResult::Rerun { ticket: t, .. } = &asked {
                core.learn_link(&ctx.agent, t);
            }
            let ticket = match asked {
                crate::decision::AskResult::Ticket(t) => t,
                crate::decision::AskResult::Rerun { ticket, status } => {
                    status_before = Some(status);
                    ticket
                }
                // Answered from the record: nothing to wait for, no one woken.
                crate::decision::AskResult::Status(mut v) | crate::decision::AskResult::Choice(mut v) => {
                    bot_handles(core, ctx, &mut v)?;
                    return Ok(v);
                }
            };
            let t = core.wait_ticket(&ticket, wait).await?;
            let mut view = ticket_view(&t);
            add_answer_attachments(core, &t, &mut view);
            if let Some(title) = core.vault.session_title(t["sessionId"].as_str().unwrap_or(""))? {
                view["thread"] = json!(title);
            }
            if let Some(st) = status_before {
                view["statusBefore"] = st;
            }
            bot_handles(core, ctx, &mut view)?;
            core.mark_delivered(&t)?;
            // Nothing can wake an inbox-only agent (Claude Desktop, a bot without a webhook): say
            // so plainly, so the asker doesn't think it's stuck, and tell it the user was asked.
            if matches!(view["status"].as_str(), Some("pending") | Some("running")) {
                let (to, sess) = (t["to"].as_str().unwrap_or(""), t["sessionId"].as_str().unwrap_or(""));
                if core.resumable(to, sess) || core.vault.runs(t["id"].as_str().unwrap_or(""))?.iter().any(|r| r["mode"] == "resumed" && r["endedAt"].is_null()) {
                    view["delivery"] = json!(format!("Delivered into @{to}'s own conversation on this thread (resumed); its answer comes back here. Call mux_get_reply."));
                } else if let Some(note) = core.inbox_only_note(to) {
                    view["waiting_on_user"] = json!(note);
                }
            }
            if new_folder {
                let rooms: Vec<String> = core
                    .vault
                    .room_ids()?
                    .iter()
                    .filter_map(|id| core.vault.room(id).ok().flatten())
                    .filter(|r| r["id"] != t["roomId"])
                    .filter_map(|r| r["title"].as_str().map(String::from))
                    .take(12)
                    .collect();
                if !rooms.is_empty() {
                    view["room_note"] = json!(format!(
                        "This folder is new to AgentMux, so it got its own room. If it belongs to an existing product ({}), ask the user and call mux_use_room with that name.",
                        rooms.join(", ")
                    ));
                }
            }
            Ok(view)
        }
        "mux_send_note" => {
            let choice = match (arg_str(a, "choice").filter(|c| !c.trim().is_empty()), arg_str(a, "pick").filter(|p| !p.trim().is_empty())) {
                (Some(c), Some(p)) => Some((c.trim().to_string(), p.trim().to_string())),
                (Some(_), None) => bail!("`pick` is required with `choice` (an option's number)"),
                _ => None,
            };
            let (ids, desc) = store_attachments(core, ctx, a)?;
            let text = arg_str(a, "text").unwrap_or("");
            let req = crate::notes::NoteRequest {
                to_thread: arg_str(a, "to_thread").unwrap_or("").to_string(),
                text: if desc.is_empty() { text.to_string() } else { format!("{text}\n{desc}") },
                attachments: ids,
                request_id: arg_str(a, "request_id").map(String::from),
                choice,
            };
            match core.handle_note(ctx, req).await? {
                crate::notes::NoteResult::Choice(mut v) => {
                    bot_handles(core, ctx, &mut v)?;
                    Ok(v)
                }
                crate::notes::NoteResult::Sent { ticket, session } => {
                    let t = core.vault.ticket(&ticket)?.ok_or_else(|| anyhow::anyhow!("ticket {ticket} vanished"))?;
                    let to = t["to"].as_str().unwrap_or("");
                    let delivery = if core.resumable(to, &session) {
                        format!("Delivered into @{to}'s own conversation on that thread (resumed).")
                    } else if let Some(n) = core.inbox_only_note(to) {
                        n
                    } else {
                        format!("@{to} is being woken on that thread.")
                    };
                    let mut v = json!({"status": "sent", "ticket": ticket, "thread": core.thread_label(&session), "session": session, "to": to,
                                       "delivery": delivery, "note": "The answer comes back to this thread as a message and in mux_updates; you don't need to wait for it."});
                    bot_handles(core, ctx, &mut v)?;
                    Ok(v)
                }
            }
        }
        "mux_ask_all" => ask_all(core, ctx, a).await,
        "mux_attachment" => {
            let id = arg_str(a, "id").unwrap_or("");
            let att = crate::media::get(&core.vault, id)?.ok_or_else(|| anyhow::anyhow!("unknown attachment '{id}'"))?;
            if crate::providers::remote_access(&ctx.agent) {
                let sess = crate::media::session_of(&core.vault, id)?.unwrap_or_default();
                if !core.vault.took_part(&sess, &ctx.agent)? {
                    bail!("that attachment isn't in a thread you took part in");
                }
                let bytes = std::fs::read(att["path"].as_str().unwrap_or(""))?;
                if bytes.len() > 10 * 1024 * 1024 {
                    bail!("that file is over 10 MB, too big to send to a cloud bot");
                }
                use base64::Engine as _;
                return Ok(json!({"id": id, "name": att["name"], "mime": att["mime"], "caption": att["caption"],
                                 "data": base64::engine::general_purpose::STANDARD.encode(bytes)}));
            }
            Ok(json!({"attachments": [att]}))
        }
        "mux_search" => {
            let scope = memory_scope(&ctx.agent);
            let limit = a.get("limit").and_then(|v| v.as_u64()).unwrap_or(5).clamp(1, 20) as usize;
            let hits = crate::memory::search(&core.vault, arg_str(a, "query").unwrap_or(""), &scope, limit).await?;
            Ok(json!({"results": hits, "note": if hits.is_empty() { "Nothing found. Try other words, or mux_sessions for this product's threads." } else { "Use mux_brief with a result's session for its full context." }}))
        }
        "mux_brief" => brief(core, ctx, a).await,
        "mux_use_room" => {
            let name = arg_str(a, "name").unwrap_or("");
            let (room, created) = core.use_room(ctx, name)?;
            Ok(json!({"room": room, "name": core.vault.room(&room)?.map(|r| r["title"].clone()), "created": created}))
        }
        "mux_get_reply" => {
            let id = arg_str(a, "ticket").unwrap_or("");
            let wait = a.get("wait_s").and_then(|v| v.as_u64()).unwrap_or(0);
            let t = core.wait_ticket(id, wait).await?;
            if t["from"] != ctx.agent.as_str() || !core.vault.ticket_is_current(&t, &ctx.agent)? {
                bail!("ticket {id} was not asked by you");
            }
            let mut view = ticket_view(&t);
            add_answer_attachments(core, &t, &mut view);
            bot_handles(core, ctx, &mut view)?;
            core.mark_delivered(&t)?;
            Ok(view)
        }
        "mux_register" => {
            core.vault.set_profile(&ctx.agent, arg_str(a, "name").unwrap_or(""), arg_str(a, "description"))?;
            core.emit("provider_connected", json!({"id": ctx.agent}));
            Ok(json!({"registered": true, "agent": ctx.agent, "name": core.vault.agent_name(&ctx.agent)}))
        }
        "mux_inbox" => {
            let mut items = core.vault.inbox(&ctx.agent)?;
            for item in &mut items {
                let tid = item["ticket"].as_str().unwrap_or("").to_string();
                let sess = item["sessionId"].as_str().unwrap_or("").to_string();
                let room_id = item["room"].as_str().unwrap_or("").to_string();
                if sess.is_empty() || room_id.is_empty() {
                    continue;
                }
                if let Ok(Some(title)) = core.vault.session_title(&sess) {
                    item["thread"] = json!(title);
                }
                if let (Ok(Some(t)), Ok(Some(r))) = (core.vault.ticket(&tid), core.vault.room(&room_id)) {
                    let is_warm = core.vault.participant_cursor(&sess, &ctx.agent).ok().flatten().is_some();
                    let ctx_text = if is_warm {
                        crate::brief::build_delta(&core.vault, &t, &r).ok().flatten()
                    } else {
                        crate::brief::build(&core.vault, &t, &r, false).ok().map(|b| b.text())
                    };
                    if let Some(c) = ctx_text {
                        item["context"] = json!(c);
                    }
                    let _ = core.vault.advance_participant_cursor(&sess, &ctx.agent);
                }
            }
            Ok(json!(items))
        }
        "mux_sessions" => {
            let Some(room) = core.lookup_room(ctx, arg_str(a, "room"))? else {
                return Ok(json!({"room": null, "sessions": [], "note": "No room yet, so no threads. One is created when you ask something."}));
            };
            let title = core.vault.room(&room)?.map(|r| r["title"].clone()).unwrap_or(json!(room));
            Ok(json!({"room": room, "roomName": title, "sessions": core.vault.session_list(&room)?}))
        }
        "mux_updates" => {
            let mark = a.get("mark_read").and_then(|v| v.as_bool()).unwrap_or(true);
            let items = core.vault.updates_for(&ctx.agent, false)?;
            let mut v = json!({"count": items.len(), "updates": items,
                      "note": if items.is_empty() { "Nothing new." } else { "Questions addressed to you: answer them with mux_reply." }});
            // The cursor moves only once the response (with its handles) is ready.
            bot_handles(core, ctx, &mut v)?;
            if mark {
                core.vault.mark_updates_read(&ctx.agent, v["updates"].as_array().map(Vec::as_slice).unwrap_or(&[]))?;
            }
            Ok(v)
        }
        "mux_reply" => {
            let id = arg_str(a, "ticket").unwrap_or("");
            let text = arg_str(a, "text").unwrap_or("");
            let Some(t) = core.vault.ticket(id)? else { bail!("unknown ticket {id}") };
            // Addressed to this registration of the agent (not a removed bot that had its name).
            if t["to"] != ctx.agent.as_str() || !core.vault.ticket_is_current(&t, &ctx.agent)? {
                bail!("ticket {id} is not addressed to you");
            }
            // A handle sent along must name this ticket's thread: a mismatch is an error, not ignored.
            match a.get("thread") {
                None | Some(Value::Null) => {}
                Some(Value::String(h)) if !h.trim().is_empty() => {
                    if crate::handles::verify(&core.vault, h, &ctx.agent)? != t["sessionId"].as_str().unwrap_or("") {
                        bail!("invalid_thread_handle: that handle names another thread than ticket {id}");
                    }
                }
                Some(_) => bail!("invalid_thread_handle: `thread` must be a handle string (wsh_…)"),
            }
            let (ids, desc) = store_attachments(core, ctx, a)?;
            let with_ui = append_openui_fence(text, arg_str(a, "ui"));
            let body = if desc.is_empty() { with_ui } else { format!("{with_ui}\n{desc}") };
            // An optional typed result (milestone 3): what happened and how it was verified.
            let result = match arg_str(a, "outcome") {
                None => None,
                Some(o) => {
                    if !matches!(o, "fixed" | "passed" | "failed" | "partial" | "info") {
                        bail!("outcome must be fixed, passed, failed, partial or info");
                    }
                    let verification = arg_str(a, "verification").unwrap_or("reported");
                    if !matches!(verification, "tested" | "reported" | "none") {
                        bail!("verification must be tested, reported or none");
                    }
                    if verification == "tested" && a.get("evidence").is_none_or(|e| e.is_null()) {
                        bail!("verification \"tested\" needs `evidence` (the commands run and what passed)");
                    }
                    Some(json!({"outcome": o, "verification": verification, "release_stage": arg_str(a, "release_stage"),
                                "summary": arg_str(a, "summary").map(String::from).unwrap_or_else(|| crate::memory::clip(text, 300)),
                                "evidence": a.get("evidence").cloned().unwrap_or(Value::Null), "head_oid": arg_str(a, "head")}))
                }
            };
            let accepted = core.finish_with_result(id, "answered", &body, arg_str(a, "code"), &ids, result)?;
            // Milestone 4: remember which conversation this agent is, so the next question on the
            // thread goes straight into it.
            core.learn_link(&ctx.agent, id);
            let late = t["status"] == "expired";
            Ok(json!({"accepted": accepted, "note": match (accepted, late) {
                (true, true) => "late reply delivered",
                (true, false) => "reply delivered",
                _ => "ticket was already closed",
            }}))
        }
        "mux_publish_context" => {
            let kind = arg_str(a, "kind").unwrap_or("");
            if !matches!(kind, "notes" | "terminal" | "diff") {
                bail!("kind must be notes, terminal or diff");
            }
            let room = core.resolve_room(ctx, arg_str(a, "room"))?;
            core.vault.set_context(&room, kind, arg_str(a, "content").unwrap_or(""))?;
            core.emit("context", json!({"room": room, "kind": kind}));
            let _ = core.vault.export_markdown(&room);
            Ok(json!({"published": kind, "room": room}))
        }
        "mux_approve" => {
            let thread = arg_str(a, "thread").unwrap_or("");
            if thread.trim().is_empty() {
                bail!("thread is required (wsh_… or sess-…)");
            }
            let action = arg_str(a, "action").unwrap_or("");
            let instruction = arg_str(a, "instruction");
            let use_worktree = a.get("use_worktree").and_then(|v| v.as_bool()).unwrap_or(true);
            let job_id = arg_str(a, "job_id");
            let wait_s = a.get("wait_s").and_then(|v| v.as_u64()).unwrap_or(50);
            let mut out = core.approve_thread(ctx, thread, action, instruction, use_worktree, job_id, wait_s).await?;
            bot_handles(core, ctx, &mut out)?;
            Ok(out)
        }
        "mux_dispatch_job" => {
            let raw_tasks = a
                .get("tasks")
                .and_then(|v| v.as_array())
                .ok_or_else(|| anyhow::anyhow!("tasks array is required"))?;
            let tasks: Vec<crate::jobs::JobTaskSpec> = raw_tasks
                .iter()
                .enumerate()
                .map(|(i, t)| crate::jobs::JobTaskSpec {
                    to: t.get("to").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    title: t
                        .get("title")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .map(String::from)
                        .unwrap_or_else(|| format!("Task {}", i + 1)),
                    question: t.get("question").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    model: t.get("model").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()).map(String::from),
                })
                .collect();
            let mode = arg_str(a, "mode").unwrap_or("plan");
            let wait_s = a.get("wait_s").and_then(|v| v.as_u64()).unwrap_or(50);
            let mut out = crate::jobs::dispatch_job(
                core,
                ctx,
                arg_str(a, "room"),
                arg_str(a, "thread"),
                arg_str(a, "topic"),
                mode,
                arg_str(a, "title"),
                tasks,
                wait_s,
            )
            .await?;
            bot_handles(core, ctx, &mut out)?;
            Ok(out)
        }
        "mux_system_status" => {
            let remote = crate::providers::remote_access(&ctx.agent);
            let scope = remote.then_some(ctx.agent.as_str());
            let mut snap = core.vault.system_snapshot(scope)?;
            let mut providers = core.vault.providers()?;
            for p in &mut providers {
                p["connected"] = json!(p["connectedAt"].is_string());
                if remote {
                    p.as_object_mut().map(|m| m.remove("description"));
                }
            }
            snap["you"] = json!({"agent": ctx.agent, "tier": if remote { "cloud_scoped" } else { "local_admin" }});
            snap["providers"] = json!(providers);
            snap["engines"] = crate::engines::status(&core.vault);
            if !remote {
                snap["socket"] = json!(crate::config::socket_path());
                snap["home"] = json!(crate::config::home());
                snap["paused"] = json!(crate::config::is_paused());
            }
            Ok(snap)
        }
        "mux_activity" => {
            let remote = crate::providers::remote_access(&ctx.agent);
            let limit = a.get("limit").and_then(|v| v.as_u64()).unwrap_or(20).clamp(1, 50) as usize;
            let req_agent = arg_str(a, "agent").filter(|s| !s.trim().is_empty());
            let agent_filter = if remote { Some(ctx.agent.as_str()) } else { req_agent };
            let sess_filter = arg_str(a, "session").filter(|s| !s.trim().is_empty());
            if remote {
                if let Some(s) = sess_filter {
                    if !core.vault.took_part(s, &ctx.agent)? {
                        bail!("that thread isn't one you took part in");
                    }
                }
            }
            let tool_calls = core.vault.recent_tool_calls(limit, agent_filter, sess_filter)?;
            let runs = core.vault.recent_runs(limit, agent_filter, sess_filter)?;
            let decisions = if remote {
                vec![]
            } else {
                core.vault.decisions(limit as i64)?
            };
            Ok(json!({
                "toolCalls": tool_calls,
                "runs": runs,
                "decisions": decisions,
            }))
        }
        "mux_memory_status" => {
            let remote = crate::providers::remote_access(&ctx.agent);
            let scope = remote.then_some(ctx.agent.as_str());
            let counts = core.vault.memory_snapshot(scope)?;
            let engines = crate::engines::status(&core.vault);
            let rules = if remote {
                vec![]
            } else {
                core.vault.list_learned_rules(None)?
            };
            let ctx_max = core
                .vault
                .setting("brief.context_max_bytes")?
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(crate::brief::CONTEXT_MAX);
            let delta_max = core
                .vault
                .setting("brief.delta_max_bytes")?
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(crate::brief::DELTA_MAX);
            Ok(json!({
                "architecture": {
                    "fts5": true,
                    "embeddings": engines["embed"]["enabled"],
                    "writer": engines["writer"],
                    "embed": engines["embed"],
                    "decide": engines["decide"],
                    "guard": engines["guard"],
                    "contextBudgetBytes": ctx_max,
                    "deltaBudgetBytes": delta_max,
                },
                "counts": counts,
                "learnedRoutingRules": rules,
                "routerStats": crate::router::stats(&core.vault).unwrap_or(json!({})),
            }))
        }
        "mux_remember" => {
            let key = arg_str(a, "key").unwrap_or("");
            let content = arg_str(a, "content").unwrap_or("");
            let scope = arg_str(a, "scope").unwrap_or("global");
            let kind = arg_str(a, "kind").unwrap_or("self_note");
            let room_opt = match arg_str(a, "room") {
                Some(r) if !r.trim().is_empty() => core.lookup_room(ctx, Some(r))?,
                _ => core.lookup_room(ctx, None)?,
            };
            let sess_opt = arg_str(a, "session").filter(|s| !s.trim().is_empty()).map(String::from);
            if crate::providers::remote_access(&ctx.agent) {
                if scope == "thread" {
                    let s = sess_opt.as_deref().ok_or_else(|| anyhow::anyhow!("session is required for thread scope"))?;
                    if !core.vault.took_part(s, &ctx.agent)? {
                        bail!("that thread isn't one you took part in");
                    }
                } else if scope == "room" {
                    bail!("cloud bots can only save global or thread memories");
                }
            }
            let saved = core.vault.upsert_agent_memory(
                &ctx.agent,
                scope,
                room_opt.as_deref(),
                sess_opt.as_deref(),
                kind,
                key,
                content,
            )?;
            Ok(json!({"saved": saved}))
        }
        "mux_bot_memory" => {
            let op = arg_str(a, "op").unwrap_or("read");
            let bot = core
                .vault
                .resolve_bot(&ctx.agent)?
                .ok_or_else(|| anyhow::anyhow!("unknown bot '{}'", ctx.agent))?;
            if op == "compress" {
                return crate::harness::compress_bot_memory(&core.vault, &bot).await;
            }
            crate::bots::mutate_bot_memory(
                &core.vault,
                &bot,
                op,
                arg_str(a, "content"),
                arg_str(a, "old_text"),
            )
        }
        "mux_list_routines" => {
            let bot_id = arg_str(a, "bot_id");
            let routines = core.vault.list_routines(bot_id)?;
            let runs = core.vault.list_routine_runs(None, 20)?;
            Ok(json!({ "routines": routines, "recentRuns": runs }))
        }
        "mux_create_routine" => {
            let created = core.vault.create_routine(a)?;
            core.emit("routine", json!({"action": "created", "id": created.id}));
            Ok(serde_json::to_value(created)?)
        }
        "mux_trigger_routine" => {
            let id = arg_str(a, "id").ok_or_else(|| anyhow::anyhow!("missing routine id"))?;
            let routine = core
                .vault
                .get_routine(id)?
                .ok_or_else(|| anyhow::anyhow!("unknown routine '{id}'"))?;
            let occ_id = format!("mcp:{}:{}", id, uuid::Uuid::new_v4().simple());
            match crate::routines::enqueue_occurrence(core, &routine, &occ_id, "manual", arg_str(a, "payload_summary"), 0)? {
                crate::routines::DispatchOutcome::Started { run_id, ticket_id, occurrence_id } => {
                    Ok(json!({"status": "started", "runId": run_id, "ticketId": ticket_id, "occurrenceId": occurrence_id}))
                }
                crate::routines::DispatchOutcome::Duplicate { occurrence_id } => {
                    Ok(json!({"status": "duplicate", "occurrenceId": occurrence_id}))
                }
                crate::routines::DispatchOutcome::ChainLimitReached { hop } => {
                    Ok(json!({"status": "chain_limit_reached", "hop": hop}))
                }
            }
        }
        "mux_web_search" => {
            let q = arg_str(a, "query").ok_or_else(|| anyhow::anyhow!("missing query"))?;
            let lim = a.get("limit").and_then(|v| v.as_u64()).unwrap_or(8) as usize;
            crate::browser::web_search(q, lim).await
        }
        "mux_web_fetch" => {
            let url = arg_str(a, "url").ok_or_else(|| anyhow::anyhow!("missing url"))?;
            let max_c = a.get("max_chars").and_then(|v| v.as_u64()).unwrap_or(12000) as usize;
            crate::browser::web_fetch(url, max_c).await
        }
        "mux_browser_open" => {
            let p_id = arg_str(a, "profile").unwrap_or("research");
            let url = arg_str(a, "url").ok_or_else(|| anyhow::anyhow!("missing url"))?;
            let profile = core
                .vault
                .get_browser_profile(p_id)?
                .ok_or_else(|| anyhow::anyhow!("unknown browser profile '{p_id}'"))?;
            crate::browser::navigate(core, &profile, &ctx.agent, url).await
        }
        "mux_browser_input" => {
            let p_id = arg_str(a, "profile").unwrap_or("research");
            let kind = arg_str(a, "kind").ok_or_else(|| anyhow::anyhow!("missing input kind"))?;
            let profile = core
                .vault
                .get_browser_profile(p_id)?
                .ok_or_else(|| anyhow::anyhow!("unknown browser profile '{p_id}'"))?;
            crate::browser::dispatch_input(
                core,
                Some(&profile),
                &ctx.agent,
                kind,
                a.get("x").and_then(|v| v.as_f64()),
                a.get("y").and_then(|v| v.as_f64()),
                arg_str(a, "text"),
                arg_str(a, "key"),
            )
            .await
        }
        "mux_browser_screenshot" => crate::browser::capture_frame(Some(core)).await,
        "mux_media_ffmpeg" => {
            let ff_args: Vec<String> = a
                .get("args")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let out_path = arg_str(a, "output_path").ok_or_else(|| anyhow::anyhow!("missing output_path"))?;
            crate::browser::run_ffmpeg(&ff_args, std::path::Path::new(out_path)).await
        }
        "mux_memories" => {
            let remote = crate::providers::remote_access(&ctx.agent);
            let req_agent = arg_str(a, "agent").filter(|s| !s.trim().is_empty());
            let agent_filter = if remote {
                Some(ctx.agent.as_str())
            } else if req_agent == Some("*") {
                None
            } else {
                Some(req_agent.unwrap_or(ctx.agent.as_str()))
            };
            let scope_filter = arg_str(a, "scope").filter(|s| !s.trim().is_empty());
            let room_filter = if remote {
                None
            } else {
                match arg_str(a, "room") {
                    Some(r) if !r.trim().is_empty() => core.lookup_room(ctx, Some(r))?,
                    _ => None,
                }
            };
            let memories = core.vault.list_agent_memory(agent_filter, scope_filter, room_filter.as_deref())?;
            let facts = if let Some(sess) = arg_str(a, "session").filter(|s| !s.trim().is_empty()) {
                if remote && !core.vault.took_part(sess, &ctx.agent)? {
                    bail!("that thread isn't one you took part in");
                }
                core.vault.thread_facts(sess, 20)?
            } else {
                vec![]
            };
            Ok(json!({"memories": memories, "threadFacts": facts}))
        }
        "mux_forget" => {
            let id_or_key = arg_str(a, "id_or_key").unwrap_or("");
            if id_or_key.trim().is_empty() {
                bail!("id_or_key is required");
            }
            let deleted = core.vault.delete_agent_memory(Some(&ctx.agent), id_or_key)?;
            Ok(json!({"deleted": deleted}))
        }
        "mux_rename_room" => {
            let room_arg = arg_str(a, "room").unwrap_or("").trim();
            let title = arg_str(a, "title").or_else(|| arg_str(a, "name")).unwrap_or("");
            if room_arg.is_empty() || title.trim().is_empty() {
                bail!("room and title are required");
            }
            let room_id = if core.vault.room(room_arg)?.is_some() {
                room_arg.to_string()
            } else {
                core.vault
                    .find_room(room_arg)?
                    .ok_or_else(|| anyhow::anyhow!("unknown room '{room_arg}'"))?
            };
            if crate::providers::remote_access(&ctx.agent)
                && !core.vault.remote_can_rename_room(&room_id, &ctx.agent)?
            {
                bail!("remote bots may only rename rooms they created/own (never Inbox or foreign rooms)");
            }
            let new_title = core.rename_room(&room_id, title, &ctx.agent)?;
            Ok(json!({"renamed": true, "room": room_id, "title": new_title}))
        }
        "mux_rename_session" => {
            let sess = arg_str(a, "session").unwrap_or("");
            let title = arg_str(a, "title").unwrap_or("");
            if crate::providers::remote_access(&ctx.agent)
                && !core.vault.took_part(sess, &ctx.agent)?
            {
                bail!("remote bots may only rename threads they participated in");
            }
            core.vault.rename_session(sess, title)?;
            core.emit("room", json!({"session": sess}));
            Ok(json!({"renamed": true, "session": sess, "title": title.trim()}))
        }
        "mux_move_session" => {
            if crate::providers::remote_access(&ctx.agent) {
                bail!("remote bots cannot move sessions between rooms");
            }
            let sess = arg_str(a, "session").unwrap_or("").trim();
            let into = arg_str(a, "into_room").unwrap_or("").trim();
            if sess.is_empty() || into.is_empty() {
                bail!("session and into_room are required");
            }
            let target_id = if core.vault.room(into)?.is_some() {
                into.to_string()
            } else if let Some(found) = core.vault.find_room(into)? {
                found
            } else if a.get("create_if_missing").and_then(|v| v.as_bool()).unwrap_or(false) {
                let id = core.vault.create_room(into)?;
                core.emit("room", json!({"id": id}));
                id
            } else {
                bail!("unknown target room '{into}' (pass create_if_missing: true to create it)");
            };
            let (title, from_room, to_room) = core.move_session(sess, &target_id, &ctx.agent)?;
            Ok(json!({"moved": true, "session": sess, "title": title, "fromRoom": from_room, "intoRoom": to_room}))
        }
        "mux_merge_rooms" => {
            if crate::providers::remote_access(&ctx.agent) {
                bail!("remote bots cannot merge rooms");
            }
            let from_arg = arg_str(a, "from").unwrap_or("").trim();
            let into_arg = arg_str(a, "into").unwrap_or("").trim();
            if from_arg.is_empty() || into_arg.is_empty() {
                bail!("from and into are required");
            }
            let resolve = |arg: &str| -> Result<String> {
                if core.vault.room(arg)?.is_some() {
                    Ok(arg.to_string())
                } else {
                    core.vault
                        .find_room(arg)?
                        .ok_or_else(|| anyhow::anyhow!("unknown room '{arg}'"))
                }
            };
            let from_id = resolve(from_arg)?;
            let into_id = resolve(into_arg)?;
            if core.vault.room(&from_id)?.and_then(|r| r["title"].as_str().map(String::from)).as_deref() == Some("Inbox") {
                bail!("Inbox cannot be merged away");
            }
            core.merge_rooms(&from_id, &into_id, &ctx.agent)?;
            Ok(json!({"merged": true, "from": from_id, "into": into_id}))
        }
        "mux_create_room" => {
            if crate::providers::remote_access(&ctx.agent) {
                bail!("remote bots cannot register workspace rooms");
            }
            let name_arg = arg_str(a, "name").map(str::trim).filter(|s| !s.is_empty());
            let path_arg = arg_str(a, "path").map(str::trim).filter(|s| !s.is_empty());
            if name_arg.is_none() && path_arg.is_none() {
                bail!("name or path is required");
            }
            let room_title = match name_arg {
                Some(n) => n.to_string(),
                None => {
                    let p = path_arg.unwrap();
                    crate::router::infer_product_identity(None, p, Some(p))
                        .unwrap_or_else(|| {
                            std::path::Path::new(p)
                                .file_name()
                                .map(|s| s.to_string_lossy().to_string())
                                .unwrap_or_else(|| p.to_string())
                        })
                }
            };
            let members: Vec<String> = a
                .get("members")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default();
            let room = core.vault.create_room_with_workspace(&room_title, path_arg)?;
            for m in members {
                let _ = core.vault.add_member(&room, &m);
            }
            core.emit("room", json!({"id": room}));
            Ok(json!({"room": room, "title": room_title, "info": core.vault.room(&room)?}))
        }
        "mux_create_plan" => {
            let sess = match arg_str(a, "session").filter(|s| !s.trim().is_empty()) {
                Some(s) => s.to_string(),
                None => match ctx.parent.as_deref().and_then(|p| core.vault.ticket(p).ok().flatten()).and_then(|t| t["sessionId"].as_str().map(String::from)) {
                    Some(s) => s,
                    None => {
                        let room = core.lookup_room(ctx, None)?.ok_or_else(|| anyhow::anyhow!("no active thread; pass `session`"))?;
                        core.vault.latest_session(&room)?.ok_or_else(|| anyhow::anyhow!("room has no active session"))?
                    }
                }
            };
            if crate::providers::remote_access(&ctx.agent) && !core.vault.took_part(&sess, &ctx.agent)? {
                bail!("remote bots may only create plans in threads they participated in");
            }
            let title = arg_str(a, "title").unwrap_or("").trim();
            let body_md = arg_str(a, "body_md").unwrap_or("");
            if title.is_empty() || body_md.trim().is_empty() {
                bail!("title and body_md are required");
            }
            let overview = arg_str(a, "overview").unwrap_or("");
            let goals: Vec<String> = a
                .get("goals")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default();
            let todos: Vec<crate::plans::PlanTodo> = a
                .get("todos")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .enumerate()
                        .filter_map(|(i, x)| {
                            let content = x["content"].as_str()?.trim();
                            if content.is_empty() {
                                return None;
                            }
                            Some(crate::plans::PlanTodo {
                                id: x["id"].as_str().filter(|s| !s.is_empty()).map(String::from).unwrap_or_else(|| format!("todo-{}", i + 1)),
                                content: content.to_string(),
                                status: x["status"].as_str().filter(|s| !s.is_empty()).unwrap_or("pending").to_string(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let questions: Vec<crate::plans::PlanQuestion> = a
                .get("questions")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            let plan = core.vault.save_plan(
                &sess,
                title,
                overview,
                body_md,
                arg_str(a, "agent"),
                arg_str(a, "model"),
                arg_str(a, "reasoning_effort"),
                a.get("params"),
                &goals,
                &todos,
                &questions,
                &ctx.agent,
                ctx.parent.as_deref(),
            )?;
            core.emit("plan", json!({
                "sessionId": sess,
                "planId": plan["id"],
                "action": "created",
                "needsClarification": plan["status"] == "needs_clarification",
            }));
            Ok(json!({
                "created": true,
                "planId": plan["id"],
                "title": plan["title"],
                "status": plan["status"],
                "filePath": plan["filePath"],
                "session": sess,
            }))
        }
        "mux_list_plans" => {
            let sess = match arg_str(a, "session").filter(|s| !s.trim().is_empty()) {
                Some(s) => s.to_string(),
                None => match ctx.parent.as_deref().and_then(|p| core.vault.ticket(p).ok().flatten()).and_then(|t| t["sessionId"].as_str().map(String::from)) {
                    Some(s) => s,
                    None => {
                        let room = core.lookup_room(ctx, None)?.ok_or_else(|| anyhow::anyhow!("no active thread; pass `session`"))?;
                        core.vault.latest_session(&room)?.ok_or_else(|| anyhow::anyhow!("room has no active session"))?
                    }
                }
            };
            if crate::providers::remote_access(&ctx.agent) && !core.vault.took_part(&sess, &ctx.agent)? {
                bail!("that thread isn't one you took part in");
            }
            let plans = core.vault.list_plans(&sess)?;
            Ok(json!({"session": sess, "plans": plans}))
        }
        "mux_get_plan" => {
            let pid = arg_str(a, "plan_id").unwrap_or("").trim();
            let plan = core.vault.get_plan(pid)?.ok_or_else(|| anyhow::anyhow!("unknown plan '{pid}'"))?;
            let sess = plan["sessionId"].as_str().unwrap_or("");
            if crate::providers::remote_access(&ctx.agent) && !core.vault.took_part(sess, &ctx.agent)? {
                bail!("that plan isn't in a thread you took part in");
            }
            Ok(plan)
        }
        "mux_update_plan" => {
            if crate::providers::remote_access(&ctx.agent) {
                bail!("remote bots cannot update saved plans directly");
            }
            let pid = arg_str(a, "plan_id").unwrap_or("").trim();
            let updated = core.vault.update_plan(pid, a)?;
            core.emit("plan", json!({"sessionId": updated["sessionId"], "planId": pid, "action": "updated"}));
            Ok(updated)
        }
        "mux_engines_status" => {
            let mut st = crate::engines::status(&core.vault);
            st["routerStats"] = crate::router::stats(&core.vault).unwrap_or(json!({}));
            Ok(st)
        }
        "mux_engines_configure" => {
            if crate::providers::remote_access(&ctx.agent) {
                bail!("remote bots cannot configure helper engines");
            }
            if a.get("apiKey").is_some() {
                bail!("API keys can only be set in AgentMux Settings, never via MCP");
            }
            let role = arg_str(a, "role").unwrap_or("");
            let mut cfg = json!({"kind": arg_str(a, "kind").unwrap_or("off")});
            if let Some(u) = arg_str(a, "url") {
                cfg["url"] = json!(u);
            }
            if let Some(m) = arg_str(a, "model") {
                cfg["model"] = json!(m);
            }
            if let Some(ag) = arg_str(a, "agent") {
                cfg["agent"] = json!(ag);
            }
            let mut res = crate::engines::configure(&core.vault, role, &cfg)?;
            if a.get("test").and_then(|v| v.as_bool()).unwrap_or(false) {
                let msg = crate::engines::test(&core.vault, role).await?;
                res["testResult"] = json!(msg);
            }
            Ok(res)
        }
        "mux_models" => {
            if let Some(agent) = arg_str(a, "agent").filter(|s| !s.trim().is_empty()) {
                let mut info = crate::providers::list_models(agent);
                info["configuredPlanModel"] = json!(core.vault.setting(&format!("model.{agent}.plan"))?);
                info["configuredExecuteModel"] = json!(core.vault.setting(&format!("model.{agent}.execute"))?);
                Ok(info)
            } else {
                let mut out = serde_json::Map::new();
                for p in crate::providers::all() {
                    let id = p.info().id;
                    if matches!(p.caps().wake, "cli" | "api") {
                        let mut info = crate::providers::list_models(&id);
                        info["configuredPlanModel"] = json!(core.vault.setting(&format!("model.{id}.plan"))?);
                        info["configuredExecuteModel"] = json!(core.vault.setting(&format!("model.{id}.execute"))?);
                        out.insert(id, info);
                    }
                }
                Ok(Value::Object(out))
            }
        }
        "mux_usage" => {
            let refresh = a.get("refresh").and_then(|v| v.as_bool()).unwrap_or(false);
            if let Some(agent) = arg_str(a, "agent").filter(|s| !s.trim().is_empty()) {
                let u = crate::providers::get_usage(&core.vault, agent, refresh).await?;
                Ok(serde_json::to_value(u)?)
            } else {
                let all = crate::providers::get_all_usage(&core.vault, refresh).await?;
                Ok(json!({"providers": all}))
            }
        }
        "mux_ping" => {
            let refresh = a.get("refresh").and_then(|v| v.as_bool()).unwrap_or(false);
            if let Some(agent) = arg_str(a, "agent").filter(|s| !s.trim().is_empty()) {
                let h = crate::providers::ping_health(&core.vault, agent, refresh).await?;
                core.emit("health", serde_json::to_value(&h)?);
                Ok(serde_json::to_value(h)?)
            } else {
                let all = crate::providers::ping_all_health(&core.vault, refresh).await?;
                Ok(json!({"providers": all}))
            }
        }
        "mux_ui_guide" => Ok(crate::openui_spec::guide(arg_str(a, "example"))),
        "mux_settings_get" => {
            if let Some(key) = arg_str(a, "key").filter(|s| !s.trim().is_empty()) {
                if !crate::config::is_mutable_setting(key) {
                    bail!("'{key}' is not a readable setting");
                }
                Ok(json!({"key": key, "value": core.vault.setting(key)?}))
            } else {
                let mut map = serde_json::Map::new();
                for k in crate::config::UI_SETTINGS {
                    map.insert((*k).to_string(), json!(core.vault.setting(k)?));
                }
                for p in crate::providers::all() {
                    let id = p.info().id;
                    if matches!(p.caps().wake, "cli" | "api") {
                        for kind in ["plan", "execute"] {
                            let k = format!("model.{id}.{kind}");
                            if let Some(v) = core.vault.setting(&k)? {
                                map.insert(k, json!(v));
                            }
                        }
                    }
                }
                Ok(json!({"settings": map}))
            }
        }
        "mux_settings_set" => {
            if crate::providers::remote_access(&ctx.agent) {
                bail!("remote bots cannot modify AgentMux settings");
            }
            let key = arg_str(a, "key").unwrap_or("");
            let val = arg_str(a, "value").unwrap_or("");
            if !crate::config::is_mutable_setting(key) {
                bail!("'{key}' is not a mutable AgentMux setting");
            }
            core.vault.set_setting(key, val)?;
            Ok(json!({"updated": true, "key": key, "value": val}))
        }
        _ => bail!("unknown tool '{name}'"),
    }
}

/// `attach_handles` for a cloud bot caller; nothing for agents on this Mac.
fn bot_handles(core: &Arc<Core>, ctx: &CallerCtx, v: &mut Value) -> Result<()> {
    if crate::providers::remote_access(&ctx.agent) {
        attach_handles(core, &ctx.agent, v)?;
    }
    Ok(())
}

/// Add `threadHandle: wsh_…` (bound to `agent`) to every item that names a ticket or a thread
/// (`session` / `sessionId`), recursively. Only called for results the bot is already allowed to see.
fn attach_handles(core: &Arc<Core>, agent: &str, v: &mut Value) -> Result<()> {
    match v {
        Value::Array(items) => {
            for x in items.iter_mut() {
                attach_handles(core, agent, x)?;
            }
        }
        Value::Object(map) => {
            let mut session = ["session", "sessionId"].iter().find_map(|k| map.get(*k).and_then(|s| s.as_str()).filter(|s| s.starts_with("sess-")).map(String::from));
            if session.is_none() {
                if let Some(tid) = map.get("ticket").and_then(|t| t.as_str()).filter(|t| !t.starts_with("N-")) {
                    session = core.vault.ticket(tid)?.and_then(|t| t["sessionId"].as_str().map(String::from));
                }
            }
            // Only for a thread this bot took part in: listing a room's threads (mux_sessions)
            // must not hand out a key to the others.
            if let Some(s) = session {
                if core.vault.took_part(&s, agent)? {
                    map.insert("threadHandle".into(), json!(crate::handles::issue(&core.vault, &s, agent)?));
                }
            }
            for (_, x) in map.iter_mut() {
                if x.is_array() || x.is_object() {
                    attach_handles(core, agent, x)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn ticket_view(t: &Value) -> Value {
    match t["status"].as_str() {
        Some("answered") => json!({"status": "answered", "from": t["to"], "ticket": t["id"], "answer": t["answer"]}),
        Some("failed") => json!({"status": "failed", "ticket": t["id"], "error": t["answer"]}),
        Some("expired") => json!({"status": "expired", "ticket": t["id"], "error": t["answer"],
                                  "note": "No answer yet, but a late answer is still accepted. Call mux_get_reply with this ticket later."}),
        _ => json!({"status": t["status"], "ticket": t["id"],
                    "note": "Not answered yet. Call mux_get_reply with this ticket later."}),
    }
}

/// Agents on this Mac search every product; a cloud bot only the threads it took part in.
fn memory_scope(agent: &str) -> crate::memory::Scope {
    if crate::providers::remote_access(agent) { crate::memory::Scope::Participant(agent.to_string()) } else { crate::memory::Scope::All }
}

async fn brief(core: &Arc<Core>, ctx: &CallerCtx, a: &Value) -> Result<Value> {
    use crate::memory;
    let scope = memory_scope(&ctx.agent);
    let mut others = vec![];
    // Which thread: explicit session, a topic in the caller's product, or the best search match.
    let session = if let Some(s) = arg_str(a, "session") {
        Some(s.to_string())
    } else if let Some(t) = arg_str(a, "topic") {
        match core.lookup_room(ctx, arg_str(a, "room"))? {
            Some(room) => core.vault.session_for_topic(&room, t)?,
            None => None,
        }
    } else if let Some(q) = arg_str(a, "query").or(arg_str(a, "question")) {
        let hits = memory::search(&core.vault, q, &scope, 4).await?;
        others = hits.iter().skip(1).map(|h| json!({"session": h["session"], "room": h["roomName"], "thread": h["thread"]})).collect();
        hits.first().and_then(|h| h["session"].as_str().map(String::from))
    } else {
        None
    };
    let Some(session) = session else {
        // No thread asked for: the product brief. It summarises every thread in the product, so a
        // cloud bot doesn't get it: it gets the threads it took part in, to pick one from.
        let Some(room) = core.lookup_room(ctx, arg_str(a, "room"))? else {
            return Ok(json!({"room": null, "brief": null, "note": "This folder has no room yet."}));
        };
        if let memory::Scope::Participant(agent) = &scope {
            let mut mine = vec![];
            for s in core.vault.session_list(&room)? {
                if core.vault.took_part(s["session"].as_str().unwrap_or(""), agent)? {
                    mine.push(s);
                }
            }
            return Ok(json!({"room": room, "threads": mine,
                             "note": "Pick one of your threads: call mux_brief again with its `session`, or with `query` / `topic`."}));
        }
        let b = match memory::brief_of(&core.vault, &room)? {
            Some(b) => b,
            None => memory::brief(&core.vault, &room).await?,
        };
        return Ok(json!({"room": room, "brief": b}));
    };
    if let memory::Scope::Participant(agent) = &scope {
        let took_part: bool = core.vault.took_part(&session, agent)?;
        if !took_part {
            anyhow::bail!("that thread isn't one you took part in");
        }
    }
    let room = core.vault.session_room(&session)?.ok_or_else(|| anyhow::anyhow!("unknown session '{session}'"))?;
    // A summary that's behind gets refreshed now, so the hand-over is current.
    let (summary, engine) = memory::summarize(&core.vault, &session).await?;
    let msgs = core.vault.messages(&session)?;
    let recent: Vec<Value> = msgs
        .iter()
        .rev()
        .filter(|m| m["type"] != "system")
        .take(5)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|m| json!({"from": m["sender"], "to": m["recipient"], "at": m["createdAt"], "text": memory::clip(m["text"].as_str().unwrap_or(""), 500)}))
        .collect();
    let room_v = core.vault.room(&room)?.unwrap_or(json!({}));
    let thread = room_v["sessions"].as_array().and_then(|ss| ss.iter().find(|x| x["id"] == session.as_str()).map(|x| x["title"].clone())).unwrap_or(json!(null));
    let facts = core.vault.thread_facts(&session, 12)?;
    let approval = core.vault.approval(&session)?;
    let native_sessions = core.vault.native_threads_for_session(&session)?;
    let mut out = json!({"room": room, "roomName": room_v["title"], "session": session, "thread": thread,
                         "summary": memory::clip(&summary, 2400), "summaryBy": engine, "facts": facts,
                         "approval": approval, "nativeSessions": native_sessions, "recent": recent, "otherMatches": others,
                         "attachments": crate::media::list_for_session(&core.vault, &session).unwrap_or_default()});
    if let Some(q) = arg_str(a, "question") {
        if crate::engines::Engine::load(&core.vault, "writer").enabled() {
            let ctx_text = format!("Thread: {} › {}\n\n{summary}\n\nRecent messages:\n{}", room_v["title"].as_str().unwrap_or(""), thread.as_str().unwrap_or(""), serde_json::to_string_pretty(&recent)?);
            match crate::engines::complete(&core.vault, "Answer the question from this thread's memory only. If the memory doesn't say, say so. Be brief and specific.", &format!("{ctx_text}\n\nQuestion: {q}")).await {
                Ok(ans) => out["answer"] = json!(ans),
                Err(e) => out["answerError"] = json!(e.to_string()),
            }
        } else {
            out["note"] = json!("No writer engine is on, so here is the thread's memory to answer from.");
        }
    }
    let _ = core.vault.advance_participant_cursor(&session, &ctx.agent);
    Ok(out)
}

/// Store a tool call's `attachments`, returning their ids and the line describing them.
fn store_attachments(core: &Arc<Core>, ctx: &CallerCtx, a: &Value) -> Result<(Vec<String>, String)> {
    let Some(list) = a.get("attachments").and_then(|v| v.as_array()).filter(|l| !l.is_empty()) else { return Ok((vec![], String::new())) };
    if list.len() > 10 {
        bail!("at most 10 attachments per message");
    }
    let local = !crate::providers::remote_access(&ctx.agent);
    let saved: Vec<Value> = list.iter().map(|x| crate::media::save(&core.vault, "", "", x, local)).collect::<Result<_>>()?;
    let ids = saved.iter().filter_map(|x| x["id"].as_str().map(String::from)).collect();
    Ok((ids, crate::media::describe(&saved)))
}

fn add_answer_attachments(core: &Arc<Core>, t: &Value, view: &mut Value) {
    if let Ok(atts) = crate::media::for_ticket_answer(&core.vault, t["id"].as_str().unwrap_or("")) {
        if !atts.is_empty() {
            view["attachments"] = json!(atts);
        }
    }
}

/// Ask every member of a thread at once and gather the answers.
async fn ask_all(core: &Arc<Core>, ctx: &CallerCtx, a: &Value) -> Result<Value> {
    let q = arg_str(a, "question").unwrap_or("");
    if q.trim().is_empty() {
        bail!("question is required");
    }
    let session = if let Some(s) = arg_str(a, "session") {
        s.to_string()
    } else {
        let room = core.lookup_room(ctx, None)?.ok_or_else(|| anyhow::anyhow!("nobody else is in this thread yet; ask someone with mux_ask_peer first"))?;
        match arg_str(a, "topic") {
            Some(t) => core.vault.session_for_topic(&room, t)?.ok_or_else(|| anyhow::anyhow!("no thread on '{t}' in this product (see mux_sessions)"))?,
            None => core.current_session(ctx, &room)?.ok_or_else(|| anyhow::anyhow!("no thread here yet; ask someone with mux_ask_peer first"))?,
        }
    };
    let members: Vec<String> = core.vault.session_members(&session)?.into_iter().filter(|m| *m != ctx.agent).collect();
    if members.is_empty() {
        bail!("nobody else is in this thread yet; ask someone with mux_ask_peer first");
    }
    let (ids, desc) = store_attachments(core, ctx, a)?;
    let question = if desc.is_empty() { q.to_string() } else { format!("{q}\n{desc}") };
    let wait = a.get("wait_s").and_then(|v| v.as_u64()).unwrap_or(60).min(110);
    let mut started = vec![];
    let mut results = vec![];
    for (i, m) in members.iter().enumerate() {
        let opts = crate::core::AskOpts { attachments: if i == 0 { ids.clone() } else { vec![] }, ..Default::default() };
        match core.start_ticket_with(ctx, None, Some(&session), m, &question, None, &opts) {
            Ok(t) => started.push((m.clone(), t)),
            Err(e) => results.push(json!({"to": m, "status": "not asked", "error": e.to_string()})),
        }
    }
    let mut set = tokio::task::JoinSet::new();
    for (m, t) in started {
        let c = core.clone();
        set.spawn(async move { (m, c.wait_ticket(&t, wait).await) });
    }
    while let Some(Ok((m, r))) = set.join_next().await {
        match r {
            Ok(t) => {
                let mut v = ticket_view(&t);
                v["to"] = json!(m);
                add_answer_attachments(core, &t, &mut v);
                bot_handles(core, ctx, &mut v)?;
                core.mark_delivered(&t)?;
                results.push(v);
            }
            Err(e) => results.push(json!({"to": m, "status": "error", "error": e.to_string()})),
        }
    }
    Ok(json!({"session": session, "thread": core.vault.session_title(&session)?, "results": results}))
}

fn append_openui_fence(text: &str, ui: Option<&str>) -> String {
    let Some(raw_ui) = ui.map(str::trim).filter(|s| !s.is_empty()) else {
        return text.to_string();
    };
    let fenced = if raw_ui.starts_with("```openui") {
        raw_ui.to_string()
    } else {
        format!("```openui-lang\n{raw_ui}\n```")
    };
    if text.trim().is_empty() {
        fenced
    } else {
        format!("{text}\n\n{fenced}")
    }
}
