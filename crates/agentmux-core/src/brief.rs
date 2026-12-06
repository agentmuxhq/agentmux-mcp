//! The brief a fresh agent run gets (milestone 4): at most `CONTEXT_MAX` bytes of context around the
//! question, laid out for the vendor's prompt cache.
//!
//! Stable prefix first, byte-identical across wakes of the same thread (no timestamps, ticket ids or
//! run ids in it): who you are and where, the project's **hard rules** (never truncated: if they
//! don't fit, the run doesn't start), the thread's goal, and the reporting contract. Then the
//! volatile tail: where the thread stands (its last recorded result), the latest messages, the
//! diff *stat* (not the diff), attachments. The question itself always follows in full.
//!
//! Hard rules come from the workspace: `.knowledge/HARD_RULES.md`, else `.agentmux/rules.md`.
use crate::vault::Vault;
use anyhow::{bail, Result};
use serde_json::Value;
use std::path::Path;

/// Context budget (bytes), not counting the question.
pub const CONTEXT_MAX: usize = 4096;
/// Compact delta budget (bytes) prepended when resuming a warm agent after other agents spoke.
pub const DELTA_MAX: usize = 1536;
const IDENTITY: usize = 320;
const RULES: usize = 896;
const AGENT_MEMORY: usize = 384;
const GOAL: usize = 480;
const CONTRACT: usize = 512;
const STATE: usize = 448;
const RECENT: usize = 640;
const DIFFSTAT: usize = 512;
const FILES: usize = 288;

/// Clip to `max` bytes at a char boundary, marking the cut.
fn clip(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max.saturating_sub(3);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

/// The workspace's hard rules, if it has any.
pub fn hard_rules(workspace: &str) -> Option<String> {
    [".knowledge/HARD_RULES.md", ".agentmux/rules.md"]
        .iter()
        .find_map(|f| std::fs::read_to_string(Path::new(workspace).join(f)).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// The "## Goal" section of a thread summary.
fn goal_of(summary: &str) -> String {
    let mut out = vec![];
    let mut on = false;
    for l in summary.lines() {
        if l.starts_with("## ") {
            on = l.to_lowercase().contains("goal");
            continue;
        }
        if on && !l.trim().is_empty() {
            out.push(l.trim());
        }
    }
    out.join("\n")
}

/// `git diff --stat` for the workspace: which files changed and how much, not the content.
fn diff_stat(workspace: &str) -> String {
    std::process::Command::new("git")
        .args(["-C", workspace, "diff", "HEAD", "--stat", "--stat-width=100"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

pub struct Brief {
    /// The cache-friendly part: identical for every fresh wake of this agent in this thread.
    pub prefix: String,
    /// What changes between wakes, plus the question.
    pub tail: String,
}

impl Brief {
    pub fn text(&self) -> String {
        format!("{}{}", self.prefix, self.tail)
    }
}

/// Build the brief for ticket `t` in `room`. Fails if the hard rules don't fit their budget.
pub fn build(vault: &Vault, t: &Value, room: &Value, allow_edits: bool) -> Result<Brief> {
    let to = t["to"].as_str().unwrap_or("");
    let ws = room["workspacePath"].as_str().unwrap_or("");
    let session = t["sessionId"].as_str().unwrap_or("");
    let thread = vault.session_title(session)?.unwrap_or_default();

    // ── stable prefix ──
    let mut prefix = clip(
        &format!(
            "You are @{to}, woken by AgentMux in room \"{}\" (workspace {ws}), thread \"{thread}\".{}",
            room["title"].as_str().unwrap_or(""),
            if allow_edits {
                " Leave all edits unstaged for user review: NEVER run git commit or git push."
            } else {
                " This run is read-only: do not modify files."
            }
        ),
        IDENTITY,
    );
    prefix.push('\n');
    if let Some(rules) = hard_rules(ws) {
        if rules.len() > RULES {
            bail!("the project's hard rules are {} bytes, over the {RULES}-byte budget, so no agent is started (they are never cut). Shorten .knowledge/HARD_RULES.md", rules.len());
        }
        prefix.push_str(&format!("\n## Hard rules (always apply)\n{rules}\n"));
    }
    if let Ok(Some(bot)) = vault.resolve_bot(to) {
        let persona = crate::bots::prompt_section(&bot);
        if !persona.is_empty() {
            prefix.push('\n');
            prefix.push_str(&clip(&persona, 768));
            prefix.push('\n');
        }
    }
    if let Some(goal) = crate::memory::summary_of(vault, session)?.map(|s| goal_of(&s)).filter(|g| !g.is_empty()) {
        prefix.push_str(&format!("\n## Goal of this thread\n{}\n", clip(&goal, GOAL)));
    }
    let inject_mem = vault.setting("memory.inject_agent_memory").ok().flatten().as_deref() != Some("off");
    if inject_mem {
        if let Ok(mems) = vault.list_agent_memory(Some(to), None, room["id"].as_str()) {
            let relevant: Vec<String> = mems
                .into_iter()
                .filter(|m| {
                    let sc = m["scope"].as_str().unwrap_or("");
                    sc == "global"
                        || (sc == "room" && m["roomId"].as_str() == room["id"].as_str())
                        || (sc == "thread" && m["sessionId"].as_str() == Some(session))
                })
                .take(5)
                .map(|m| {
                    format!(
                        "- [{}] {}: {}",
                        m["kind"].as_str().unwrap_or("note"),
                        m["key"].as_str().unwrap_or(""),
                        m["content"].as_str().unwrap_or("")
                    )
                })
                .collect();
            if !relevant.is_empty() {
                prefix.push_str(&format!(
                    "\n## Agent memory (your saved rules & notes)\n{}\n",
                    clip(&relevant.join("\n"), AGENT_MEMORY)
                ));
            }
        }
    }
    prefix.push_str(&clip(
        "\n## How to answer\nAnswer directly and concisely; your final message is delivered to the asker as the reply. \
         If you changed, ran or tested something, end with one line:\n\
         AGENTMUX-RESULT {\"outcome\": \"fixed|passed|failed|partial|info\", \"verification\": \"tested|reported\", \"summary\": \"…\", \
         \"evidence\": {\"commands\": [\"…\"], \"passed\": [\"…\"], \"failed\": [\"…\"], \"files_changed\": [\"…\"]}}\n\
         (\"tested\" only if you ran the commands listed.) Later \"is it fixed?\" questions use that record. Call `mux_ui_guide` for interactive OpenUI cards.\n",
        CONTRACT,
    ));
    prefix.push('\n');

    // ── volatile tail ──
    let mut tail = String::new();
    let mut state_lines = vec![];
    if let Some(r) = vault.latest_result(session)? {
        state_lines.push(format!(
            "{} ({}): {}",
            r["outcome"].as_str().unwrap_or(""),
            r["verification"].as_str().unwrap_or(""),
            r["summary"].as_str().unwrap_or("")
        ));
    }
    let approval = vault.approval(session)?;
    let wt_dir = approval.as_ref().and_then(|a| a["worktreePath"].as_str().map(String::from));
    if let Some(a) = &approval {
        let st = a["state"].as_str().unwrap_or("");
        if let Some(wp) = a["worktreePath"].as_str() {
            state_lines.push(format!("approval={st} worktree={wp}"));
        } else if !st.is_empty() {
            state_lines.push(format!("approval={st}"));
        }
    }
    if let Ok(members) = vault.session_members(session) {
        let peers: Vec<String> = members
            .into_iter()
            .filter(|m| m != to)
            .map(|m| {
                let n = vault.agent_name(&m);
                if n == m { format!("@{m}") } else { format!("@{m} ({n})") }
            })
            .collect();
        if !peers.is_empty() {
            state_lines.push(format!("participants={}", peers.join(", ")));
        }
    }
    if let Ok(natives) = vault.native_threads_for_session(session) {
        if !natives.is_empty() {
            let ids: Vec<String> = natives
                .iter()
                .take(4)
                .map(|n| format!("{}:{}", n["agent"].as_str().unwrap_or(""), n["threadKey"].as_str().unwrap_or("")))
                .collect();
            state_lines.push(format!("native={}", ids.join(", ")));
        }
    }
    if let Ok(facts) = vault.thread_facts(session, 4) {
        for f in facts {
            let kind = f["kind"].as_str().unwrap_or("fact");
            let content = f["content"].as_str().unwrap_or("");
            if !content.is_empty() {
                state_lines.push(format!("[{kind}] {content}"));
            }
        }
    }
    if !state_lines.is_empty() {
        tail.push_str(&format!("## Where it stands\n{}\n\n", clip(&state_lines.join("\n"), STATE)));
    }
    let msgs = vault.messages(session)?;
    let recent: Vec<String> = msgs
        .iter()
        .filter(|m| m["ticketId"] != t["id"])
        .rev()
        .take(5)
        .map(|m| format!("@{}: {}", m["sender"].as_str().unwrap_or(""), crate::memory::clip(m["text"].as_str().unwrap_or(""), 200)))
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if !recent.is_empty() {
        tail.push_str(&format!("## Latest in this thread\n{}\n\n", clip(&recent.join("\n"), RECENT)));
    }
    let stat = diff_stat(wt_dir.as_deref().unwrap_or(ws));
    if !stat.is_empty() {
        tail.push_str(&format!("## Uncommitted changes (git diff --stat; read the files you need)\n{}\n\n", clip(&stat, DIFFSTAT)));
    }
    let atts = crate::media::for_ticket_request(vault, t["id"].as_str().unwrap_or("")).unwrap_or_default();
    if !atts.is_empty() {
        let list: Vec<String> = atts.iter().map(|a| format!("- {} ({})", a["path"].as_str().unwrap_or(""), a["mime"].as_str().unwrap_or(""))).collect();
        tail.push_str(&format!("## Attached files (open them from disk)\n{}\n\n", clip(&list.join("\n"), FILES)));
    }
    // Whatever the sections came to, the context stays within budget (the prefix is kept whole).
    let ctx_max = vault
        .setting("brief.context_max_bytes")
        .ok()
        .flatten()
        .and_then(|v| v.parse::<usize>().ok())
        .map(|n| n.clamp(1024, 16384))
        .unwrap_or(CONTEXT_MAX);
    if prefix.len() + tail.len() > ctx_max {
        tail = clip(&tail, ctx_max.saturating_sub(prefix.len()));
        tail.push_str("\n\n");
    }
    if t["planMode"] == true {
        tail.push_str(
            "## Plan Mode Contract\n\
             Do NOT edit files. Author a structured `.plan.md` using `mux_create_plan` (with `title`, `overview`, `body_md`, `goals`, `todos`, and `questions`) \
             or include a fenced ```plan YAML-frontmatter block. Include: Goal, Global Constraints, Review Focus, and Tasks with exact Files, Interfaces, and bite-sized steps.\n\
             CRITICAL — Ambiguity Gate: If ANY decision, scope boundary, or trade-off is unclear before locking the plan, do NOT guess silently: \
             attach structured `questions` in `mux_create_plan` (or `questions:` in ```plan YAML). For EACH question provide: `id`, `prompt`, `context` (line numbers/trade-offs for the user), \
             and 3 concrete `options` (`id`, `label`, `description`, `recommended`) with the best option FIRST (`recommended: true` + `\"(Recommended)\"` in label); the UI automatically provides a 4th custom text option + Skip. \
             Optionally also render a ```openui-lang `PlanClarify(planId, title, questions)` card inline in chat (see `mux_ui_guide`). While any question is pending, the plan stays in `needs_clarification` until resolved.\n\n",
        );
    }
    tail.push_str(&format!("## Question from @{}\n{}\n", t["from"].as_str().unwrap_or(""), t["question"].as_str().unwrap_or("")));
    Ok(Brief { prefix, tail })
}

/// Build a compact delta (`<= DELTA_MAX` bytes) for a warm-resumed agent containing only what
/// changed in the thread *since that agent's last turn* (new facts, turns by other participants,
/// and current worktree diff stat). Returns `None` when nothing happened while the agent was away,
/// keeping consecutive single-agent turns token-free.
pub fn build_delta(vault: &Vault, t: &Value, room: &Value) -> Result<Option<String>> {
    let to = t["to"].as_str().unwrap_or("");
    let session = t["sessionId"].as_str().unwrap_or("");
    let ticket_id = t["id"].as_str();
    let ws = room["workspacePath"].as_str().unwrap_or("");
    if session.is_empty() || to.is_empty() {
        return Ok(None);
    }
    let (after_msg, after_fact) = vault.participant_cursor(session, to)?.unwrap_or((0, 0));
    let new_facts = vault.facts_since(session, after_fact, 6)?;
    let new_msgs: Vec<Value> = vault
        .messages_since(session, after_msg, ticket_id, 6)?
        .into_iter()
        .filter(|m| m["sender"].as_str() != Some(to) && m["type"].as_str() != Some("system"))
        .collect();

    if new_facts.is_empty() && new_msgs.is_empty() {
        return Ok(None);
    }

    let mut out = String::from("## While you were away in this thread\n");
    if !new_facts.is_empty() {
        let fact_lines: Vec<String> = new_facts
            .iter()
            .filter_map(|f| {
                let kind = f["kind"].as_str().unwrap_or("fact");
                let content = f["content"].as_str().unwrap_or("").trim();
                (!content.is_empty()).then(|| format!("- [{kind}] {}", clip(content, 180)))
            })
            .collect();
        if !fact_lines.is_empty() {
            out.push_str(&fact_lines.join("\n"));
            out.push('\n');
        }
    }
    if !new_msgs.is_empty() {
        let msg_lines: Vec<String> = new_msgs
            .iter()
            .map(|m| {
                let from = m["sender"].as_str().unwrap_or("");
                let to_m = m["recipient"]
                    .as_str()
                    .filter(|r| !r.is_empty() && *r != "all")
                    .map(|r| format!(" → @{r}"))
                    .unwrap_or_default();
                format!("- @{from}{to_m}: {}", clip(m["text"].as_str().unwrap_or(""), 220))
            })
            .collect();
        out.push_str(&msg_lines.join("\n"));
        out.push('\n');
    }

    let wt_dir = vault
        .approval(session)?
        .and_then(|a| a["worktreePath"].as_str().map(String::from));
    let stat = diff_stat(wt_dir.as_deref().unwrap_or(ws));
    if !stat.is_empty() {
        out.push_str(&format!("\nWorktree/repo diff --stat:\n{}\n", clip(&stat, 360)));
    }
    let delta_max = vault
        .setting("brief.delta_max_bytes")
        .ok()
        .flatten()
        .and_then(|v| v.parse::<usize>().ok())
        .map(|n| n.clamp(512, 8192))
        .unwrap_or(DELTA_MAX);
    Ok(Some(clip(&out, delta_max)))
}

/// Self-contained `<= CONTEXT_MAX` markdown handoff brief for pasting into non-wakeable / web-only
/// agents (ChatGPT web, Claude Desktop) or cold-joining a new CLI agent into an existing thread.
pub fn handoff_brief(vault: &Vault, session: &str, target_agent: Option<&str>) -> Result<String> {
    let room_id = vault
        .session_room(session)?
        .ok_or_else(|| anyhow::anyhow!("unknown session '{session}'"))?;
    let room = vault
        .room(&room_id)?
        .ok_or_else(|| anyhow::anyhow!("unknown room '{room_id}'"))?;
    let to = target_agent.filter(|s| !s.trim().is_empty()).unwrap_or("agent");
    let synthetic = serde_json::json!({
        "id": "",
        "to": to,
        "from": "user",
        "sessionId": session,
        "question": "Pick up this thread seamlessly as a participant. Follow the hard rules and current state above, and wait for my next instruction (or respond to the latest open item)."
    });
    Ok(build(vault, &synthetic, &room, false)?.text())
}

/// Split an agent's answer into its text and the optional `AGENTMUX-RESULT {…}` line (a typed
/// result). A malformed line is left in the text and ignored.
pub fn parse_result(answer: &str) -> (String, Option<Value>) {
    let Some(pos) = answer.rfind("AGENTMUX-RESULT ") else { return (answer.to_string(), None) };
    let line = answer[pos + "AGENTMUX-RESULT ".len()..].lines().next().unwrap_or("").trim();
    match serde_json::from_str::<Value>(line) {
        Ok(v) if v["outcome"].is_string() => {
            let mut r = v;
            // "tested" needs evidence; otherwise it's only reported.
            if r["verification"] == "tested" && r["evidence"]["commands"].as_array().is_none_or(|c| c.is_empty()) {
                r["verification"] = Value::String("reported".into());
            }
            (answer[..pos].trim_end().to_string(), Some(r))
        }
        _ => (answer.to_string(), None),
    }
}
