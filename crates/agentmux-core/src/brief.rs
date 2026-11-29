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
const IDENTITY: usize = 320;
const RULES: usize = 896;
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
            if allow_edits { "" } else { " This run is read-only: do not modify files." }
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
    if let Some(goal) = crate::memory::summary_of(vault, session)?.map(|s| goal_of(&s)).filter(|g| !g.is_empty()) {
        prefix.push_str(&format!("\n## Goal of this thread\n{}\n", clip(&goal, GOAL)));
    }
    prefix.push_str(&clip(
        "\n## How to answer\nAnswer directly and concisely; your final message is delivered to the asker as the reply. \
         If you changed, ran or tested something, end with one line:\n\
         AGENTMUX-RESULT {\"outcome\": \"fixed|passed|failed|partial|info\", \"verification\": \"tested|reported\", \"summary\": \"…\", \
         \"evidence\": {\"commands\": [\"…\"], \"passed\": [\"…\"], \"failed\": [\"…\"], \"files_changed\": [\"…\"]}}\n\
         (\"tested\" only if you ran the commands listed.) Later \"is it fixed?\" questions are answered from that record without waking you.\n",
        CONTRACT,
    ));
    prefix.push('\n');

    // ── volatile tail ──
    let mut tail = String::new();
    if let Some(r) = vault.latest_result(session)? {
        let line = format!(
            "{} ({}): {}",
            r["outcome"].as_str().unwrap_or(""),
            r["verification"].as_str().unwrap_or(""),
            r["summary"].as_str().unwrap_or("")
        );
        tail.push_str(&format!("## Where it stands\n{}\n\n", clip(&line, STATE)));
    }
    let msgs = vault.messages(session)?;
    let recent: Vec<String> = msgs
        .iter()
        .filter(|m| m["ticketId"] != t["id"])
        .rev()
        .take(4)
        .map(|m| format!("@{}: {}", m["sender"].as_str().unwrap_or(""), crate::memory::clip(m["text"].as_str().unwrap_or(""), 200)))
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if !recent.is_empty() {
        tail.push_str(&format!("## Latest in this thread\n{}\n\n", clip(&recent.join("\n"), RECENT)));
    }
    let stat = diff_stat(ws);
    if !stat.is_empty() {
        tail.push_str(&format!("## Uncommitted changes (git diff --stat; read the files you need)\n{}\n\n", clip(&stat, DIFFSTAT)));
    }
    let atts = crate::media::for_ticket_request(vault, t["id"].as_str().unwrap_or("")).unwrap_or_default();
    if !atts.is_empty() {
        let list: Vec<String> = atts.iter().map(|a| format!("- {} ({})", a["path"].as_str().unwrap_or(""), a["mime"].as_str().unwrap_or(""))).collect();
        tail.push_str(&format!("## Attached files (open them from disk)\n{}\n\n", clip(&list.join("\n"), FILES)));
    }
    // Whatever the sections came to, the context stays within budget (the prefix is kept whole).
    if prefix.len() + tail.len() > CONTEXT_MAX {
        tail = clip(&tail, CONTEXT_MAX.saturating_sub(prefix.len()));
        tail.push_str("\n\n");
    }
    tail.push_str(&format!("## Question from @{}\n{}\n", t["from"].as_str().unwrap_or(""), t["question"].as_str().unwrap_or("")));
    Ok(Brief { prefix, tail })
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
