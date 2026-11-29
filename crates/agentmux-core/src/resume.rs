//! Milestone 4, core principle: deliver a new message into the conversation that already has the
//! context, by resuming that agent's own session, instead of a fresh agent that knows nothing or
//! a paste the user has to make.
//!
//! - **Link** an AgentMux thread to an agent's native session (`agent_threads`: agent, native id,
//!   folder → AgentMux session). Claude Code chats are linked by its hook; a Codex conversation is
//!   found by the ticket id it just answered (or asked), in Codex's own session files.
//! - **Deliver** the next question on that thread by resuming the session:
//!   `codex exec resume <id>` / `claude -p --resume <id>`, read-only unless the room allows edits.
//! - **Guards:** a session used in the last `BUSY_SECS` is left alone (the user is in it; the
//!   question waits in the inbox). A Codex desktop-app conversation is resumed by default
//!   (`resume.codex_desktop`, on): Codex allows one writer per conversation, so while the app has it
//!   loaded the resume is refused at once and safely ("active writer") and the question waits in the
//!   inbox; with the app closed it resumes, and the app shows the turn when reopened (checked by
//!   Fahim, 2026-11-29: "BANANA-7 RESUMED"). A Claude Code chat (usually open in an IDE, no such
//!   lock known) only once switched on (`resume.claude_code`). When a resume isn't allowed or fails,
//!   the normal path runs and the run record says why.
use crate::providers::WakeSpec;
use crate::vault::Vault;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// A session touched more recently than this is in use by its user: don't write into it.
pub const BUSY_SECS: u64 = 90;

/// Agents whose sessions AgentMux can resume.
pub fn supports(agent: &str) -> bool {
    matches!(agent, "chatgpt" | "claude" | "gemini")
}

/// Agents whose fresh runs AgentMux gives a session id of its own, kept per thread and resumed for
/// the thread's next question (cheaper than a fresh run while the vendor's cache is warm).
pub fn owns_fresh_sessions(agent: &str) -> bool {
    agent == "gemini"
}

/// A session AgentMux started itself (its id carries AgentMux's marker): nobody types in it.
pub fn is_owned(native_id: &str) -> bool {
    native_id.starts_with(crate::providers::chat_hook::WAKE_SESSION_PREFIX)
}

/// How long an AgentMux-owned session is worth resuming (afterwards: a fresh run with the brief).
pub const OWNED_MAX_AGE_HOURS: i64 = 24;

#[derive(Clone, Debug)]
pub struct Link {
    pub agent: String,
    pub native_id: String,
    pub cwd: String,
    /// When the link was last used or made (RFC 3339).
    pub last_seen: String,
}

/// A Codex conversation, from the first line (`session_meta`) of its session file.
#[derive(Clone, Debug, PartialEq)]
pub struct CodexSession {
    pub id: String,
    pub cwd: String,
    pub originator: String,
    pub path: PathBuf,
}

fn codex_home() -> PathBuf {
    std::env::var_os("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".codex"))
}

/// Codex session files, newest first, modified within `within`.
fn codex_files(within: Duration) -> Vec<(SystemTime, PathBuf)> {
    let mut out = vec![];
    let mut stack = vec![codex_home().join("sessions")];
    let cutoff = SystemTime::now().checked_sub(within).unwrap_or(SystemTime::UNIX_EPOCH);
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "jsonl") {
                if let Ok(m) = e.metadata().and_then(|m| m.modified()) {
                    if m >= cutoff {
                        out.push((m, p));
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out
}

fn codex_meta(path: &Path) -> Option<CodexSession> {
    let text = std::fs::read_to_string(path).ok()?;
    let first: Value = serde_json::from_str(text.lines().next()?).ok()?;
    let p = if first["type"] == "session_meta" { &first["payload"] } else { return None };
    Some(CodexSession {
        id: p["id"].as_str().or(p["session_id"].as_str())?.to_string(),
        cwd: p["cwd"].as_str().unwrap_or("").to_string(),
        originator: p["originator"].as_str().unwrap_or("").to_string(),
        path: path.to_path_buf(),
    })
}

/// The Codex conversation whose session file mentions `needle` (a ticket id it just answered or
/// asked), among files changed within `within`. The newest wins.
pub fn find_codex_session(needle: &str, within: Duration) -> Option<CodexSession> {
    codex_files(within).into_iter().find_map(|(_, p)| {
        let text = std::fs::read_to_string(&p).ok()?;
        text.contains(needle).then(|| codex_meta(&p)).flatten()
    })
}

fn codex_session_file(id: &str) -> Option<PathBuf> {
    codex_files(Duration::from_secs(60 * 24 * 3600)).into_iter().map(|(_, p)| p).find(|p| p.file_stem().is_some_and(|s| s.to_string_lossy().ends_with(id)))
}

/// Claude Code keeps a chat at `~/.claude/projects/<folder with / and . as ->/<id>.jsonl`.
fn claude_session_file(cwd: &str, id: &str) -> PathBuf {
    let home = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".claude"));
    home.join("projects").join(cwd.replace(['/', '.'], "-")).join(format!("{id}.jsonl"))
}

/// Gemini CLI keeps a chat at `~/.gemini/tmp/<project>/chats/session-<date>-<first 8 of id>.jsonl`.
fn gemini_session_file(id: &str) -> Option<PathBuf> {
    let home = std::env::var_os("AGENTMUX_GEMINI_HOME").map(PathBuf::from).unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".gemini"));
    let tail = format!("-{}.jsonl", id.get(..8)?);
    std::fs::read_dir(home.join("tmp")).ok()?.flatten().find_map(|p| {
        std::fs::read_dir(p.path().join("chats")).ok()?.flatten().map(|e| e.path()).find(|f| f.to_string_lossy().ends_with(&tail))
    })
}

fn native_file(link: &Link) -> Option<PathBuf> {
    match link.agent.as_str() {
        "gemini" => gemini_session_file(&link.native_id),
        "chatgpt" => codex_session_file(&link.native_id),
        "claude" => Some(claude_session_file(&link.cwd, &link.native_id)).filter(|p| p.is_file()),
        _ => None,
    }
}

/// May AgentMux resume this session now? `Err` says why not (recorded on the run).
pub fn check(vault: &Vault, link: &Link) -> Result<(), String> {
    if !supports(&link.agent) {
        return Err("this agent's sessions can't be resumed".into());
    }
    if vault.setting("resume.enabled").ok().flatten().as_deref() == Some("off") {
        return Err("resuming is switched off (resume.enabled)".into());
    }
    // A session AgentMux started for this thread: resumed while fresh enough for the cache to pay.
    if is_owned(&link.native_id) {
        if vault.setting("resume.agent_sessions").ok().flatten().as_deref() == Some("off") {
            return Err("resuming AgentMux's own agent sessions is switched off (resume.agent_sessions)".into());
        }
        let age = chrono::DateTime::parse_from_rfc3339(&link.last_seen).map(|t| chrono::Utc::now() - t.with_timezone(&chrono::Utc)).unwrap_or(chrono::Duration::MAX);
        if age > chrono::Duration::hours(OWNED_MAX_AGE_HOURS) {
            return Err(format!("its session was last used over {OWNED_MAX_AGE_HOURS} h ago; a fresh run with the brief is cheaper"));
        }
        return Ok(());
    }
    if link.agent == "gemini" && vault.setting("resume.gemini_cli").ok().flatten().as_deref() != Some("on") {
        return Err("it's a Gemini CLI chat; resuming those is off until switched on (resume.gemini_cli)".into());
    }
    let file = native_file(link);
    if let Some(f) = &file {
        let age = f.metadata().and_then(|m| m.modified()).ok().and_then(|m| m.elapsed().ok()).unwrap_or(Duration::MAX);
        if age < Duration::from_secs(BUSY_SECS) {
            return Err(format!("the conversation was used {}s ago; not writing into it while its user may be there", age.as_secs()));
        }
    }
    if link.agent == "claude" && vault.setting("resume.claude_code").ok().flatten().as_deref() != Some("on") {
        return Err("it's a Claude Code chat; resuming those is off until switched on (resume.claude_code)".into());
    }
    if link.agent == "chatgpt" {
        let desktop = file.as_deref().and_then(codex_meta).is_some_and(|m| m.originator.to_lowercase().contains("desktop"));
        if desktop && vault.setting("resume.codex_desktop").ok().flatten().as_deref() == Some("off") {
            return Err("it's a Codex desktop app conversation, and resuming those is switched off (resume.codex_desktop)".into());
        }
    }
    Ok(())
}

/// The command that resumes `link` with `prompt`.
pub fn spec(link: &Link, prompt: &str, allow_edits: bool) -> Option<WakeSpec> {
    let s = |x: &str| x.to_string();
    match link.agent.as_str() {
        "chatgpt" => Some(WakeSpec {
            bin: crate::providers::codex::binary()?,
            args: vec![
                s("exec"), s("resume"), s("--skip-git-repo-check"), s("--json"),
                s("-c"), format!("sandbox_mode=\"{}\"", if allow_edits { "workspace-write" } else { "read-only" }),
                link.native_id.clone(), s(prompt),
            ],
        }),
        "gemini" => Some(WakeSpec {
            bin: crate::wakers::find_bin("gemini")?,
            args: vec![s("--resume"), link.native_id.clone(), s("-p"), s(prompt), s("--skip-trust"),
                       s("--approval-mode"), s(if allow_edits { "auto_edit" } else { "plan" }), s("-o"), s("json")],
        }),
        "claude" => Some(WakeSpec {
            bin: crate::wakers::find_bin("claude")?,
            args: vec![s("-p"), s(prompt), s("--resume"), link.native_id.clone(), s("--output-format"), s("json"),
                       s("--permission-mode"), s(if allow_edits { "acceptEdits" } else { "plan" })],
        }),
        _ => None,
    }
}

/// The answer and token usage from a resumed run's JSON output.
pub fn parse(agent: &str, stdout: &str) -> (String, Value) {
    match agent {
        "chatgpt" => {
            let (mut text, mut usage) = (String::new(), Value::Null);
            for l in stdout.lines() {
                let Ok(v) = serde_json::from_str::<Value>(l) else { continue };
                if v["type"] == "item.completed" && v["item"]["type"] == "agent_message" {
                    text = v["item"]["text"].as_str().unwrap_or("").to_string();
                }
                if v["type"] == "turn.completed" {
                    let u = &v["usage"];
                    usage = json!({"input": u["input_tokens"], "cached": u["cached_input_tokens"], "output": u["output_tokens"]});
                }
            }
            (text, usage)
        }
        // Gemini: {"response", "session_id", "stats": {"models": {<model>: {"tokens": {prompt, cached, candidates, …}}}}}
        "gemini" => match serde_json::from_str::<Value>(stdout.trim()) {
            Ok(v) => {
                let (mut input, mut cached, mut output) = (0i64, 0i64, 0i64);
                for m in v["stats"]["models"].as_object().map(|o| o.values().cloned().collect::<Vec<_>>()).unwrap_or_default() {
                    input += m["tokens"]["prompt"].as_i64().unwrap_or(0);
                    cached += m["tokens"]["cached"].as_i64().unwrap_or(0);
                    output += m["tokens"]["candidates"].as_i64().unwrap_or(0);
                }
                (v["response"].as_str().unwrap_or("").to_string(), json!({"input": input, "cached": cached, "output": output}))
            }
            Err(_) => (stdout.trim().to_string(), Value::Null),
        },
        "claude" => match serde_json::from_str::<Value>(stdout.trim()) {
            Ok(v) => {
                let u = &v["usage"];
                // `total_cost_usd` is the whole session's running total after a resume (measured:
                // 0.182 → 0.187 → 0.192 → 0.198 over three small turns), not this run's cost. The
                // per-run figures are the token counts; the session total is kept under its own name.
                (v["result"].as_str().unwrap_or("").to_string(),
                 json!({"input": u["input_tokens"], "cached": u["cache_read_input_tokens"], "cacheWrite": u["cache_creation_input_tokens"],
                        "output": u["output_tokens"], "sessionCostUsd": v["total_cost_usd"]}))
            }
            Err(_) => (stdout.trim().to_string(), Value::Null),
        },
        _ => (stdout.trim().to_string(), Value::Null),
    }
}

/// The message put into a resumed conversation: short, because that conversation already knows
/// the work; the thread name and ticket say where it comes from.
pub fn prompt(t: &Value, thread: &str, read_only: bool) -> String {
    format!(
        "[AgentMux] New message from @{from} in the thread \"{thread}\" (ticket {id}):\n\n{q}\n\n\
         Answer here; your final message is delivered back to @{from}. If you changed, ran or tested something, end with one \
         line `AGENTMUX-RESULT {{\"outcome\": …, \"verification\": …, \"summary\": …, \"evidence\": {{…}}}}` as before. {ro}",
        from = t["from"].as_str().unwrap_or(""),
        id = t["id"].as_str().unwrap_or(""),
        q = t["question"].as_str().unwrap_or(""),
        ro = if read_only { "This run is read-only: don't edit files." } else { "" },
    )
}
