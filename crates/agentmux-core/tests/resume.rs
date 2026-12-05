//! Milestone 4, core principle: a question for an agent goes into that agent's own conversation on
//! the thread (resumed), not to a fresh agent that knows nothing and not via a paste. Fake `codex`
//! and `claude` binaries; no real CLI, no network.

mod common;
use common::*;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

/// Fake CLIs and their homes, shared by this binary's tests (the environment is process-wide).
fn fakes() -> &'static PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let d = std::env::temp_dir().join(format!("agentmux-resume-fakes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("bin")).unwrap();
        let script = |name: &str, body: String| {
            let p = d.join("bin").join(name);
            std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };
        let codex = script("codex", format!(
            r#"printf '%s\n' "$*" >> {log}
if [ -f {open} ]; then echo "Error: thread/resume failed: thread x already has an active writer (code -32600)" >&2; exit 1; fi
printf '%s\n' '{{"type":"thread.started","thread_id":"x"}}' '{{"type":"item.completed","item":{{"id":"i","type":"agent_message","text":"Reviewed in the linked conversation: hold, one P2."}}}}' '{{"type":"turn.completed","usage":{{"input_tokens":1000,"cached_input_tokens":800,"output_tokens":12}}}}'"#,
            log = d.join("codex.log").display(),
            open = d.join("codex-app-has-it-open").display()
        ));
        script("claude", format!(
            r#"printf '%s\n' "$*" >> {log}
printf '%s' '{{"result":"Answer from the linked Claude chat.","usage":{{"input_tokens":50,"cache_read_input_tokens":40,"output_tokens":5}},"total_cost_usd":0.001}}'"#,
            log = d.join("claude.log").display()
        ));
        // Gemini: a fresh run (`-p … --session-id ID`) answers plainly; a resume (`--resume ID -p …`)
        // answers in JSON with token stats.
        script("gemini", format!(
            r#"printf '%s\n' "$*" >> {log}
if [ "$1" = "--resume" ]; then printf '%s' '{{"session_id":"x","response":"Resumed Gemini session.","stats":{{"models":{{"gemini-3.6-flash":{{"tokens":{{"prompt":9000,"cached":8500,"candidates":20}}}}}}}}}}'; else echo "Fresh Gemini answer."; fi"#,
            log = d.join("gemini.log").display()
        ));
        let cursor = script("cursor-agent", format!(
            r#"printf '%s\n' "$*" >> {log}
if [ "$1" = "status" ]; then
  if [ -f {logged_out} ]; then echo "Not logged in"; exit 0; fi
  echo "Logged in as test@example.com"; exit 0
fi
if [ "$3" = "create-chat" ]; then echo "cur-chat-999"; sleep 5; exit 0; fi
printf '%s' '{{"type":"result","subtype":"success","session_id":"cur-chat-999","result":"Answer from Cursor session.","usage":{{"input_tokens":120,"cache_read_input_tokens":90,"output_tokens":15}},"duration_ms":350}}'"#,
            log = d.join("cursor.log").display(),
            logged_out = d.join("cursor-logged-out").display()
        ));
        // SAFETY: set once, before any CLI lookup in this binary.
        unsafe {
            std::env::set_var("AGENTMUX_SKIP_PREFLIGHT_PING", "1");
            std::env::set_var("AGENTMUX_CODEX_BIN", &codex);
            std::env::set_var("AGENTMUX_CURSOR_BIN", &cursor);
            std::env::set_var("CODEX_HOME", d.join("codex"));
            std::env::set_var("CLAUDE_CONFIG_DIR", d.join("claude"));
            std::env::set_var("PATH", format!("{}:/usr/bin:/bin", d.join("bin").display()));
        }
        d
    })
}

fn age(path: &Path, secs: u64) {
    let f = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(secs)).unwrap();
}

async fn wait_until(mut f: impl FnMut() -> bool) {
    for _ in 0..100 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out");
}

#[tokio::test]
async fn a_codex_conversation_is_resumed_instead_of_waiting_for_a_paste() {
    let d = fakes().clone();
    let (core, ws) = setup("resume-codex");
    let v = &core.vault;
    v.set_wake_kind("chatgpt", "inbox").unwrap();

    // Claude asks ChatGPT for a review. Nothing links the thread to a ChatGPT conversation yet,
    // so it waits in ChatGPT's inbox (today: the user pastes a nudge into the Codex app).
    let (r, _) = tool(&core, "claude", &ws, "mux_ask_peer", json!({"to": "chatgpt", "question": "Review round 7", "topic": "M1 review", "wait_s": 0})).await.unwrap();
    let t1 = r["ticket"].as_str().unwrap().to_string();
    assert!(r["waiting_on_user"].is_string(), "{r}");
    let session = session_of(&core, &t1);

    // The Codex app conversation reads it and answers. Its session file now mentions the ticket.
    let id = "01a2267c-0000-7000-8000-00000000abcd";
    let file = d.join("codex/sessions/2026/11/29").join(format!("rollout-2026-11-29T14-46-32-{id}.jsonl"));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, format!(
        "{}\n{}\n",
        json!({"type": "session_meta", "payload": {"id": id, "cwd": ws, "originator": "Codex Desktop"}}),
        json!({"type": "response_item", "payload": {"type": "function_call", "name": "mux_reply", "arguments": format!("{{\"ticket\":\"{t1}\"}}")}})
    )).unwrap();
    age(&file, 3600);
    tool(&core, "chatgpt", &PathBuf::from("/"), "mux_reply", json!({"ticket": t1, "text": "Hold: two P1s."})).await.unwrap();
    wait_until(|| v.native_for("chatgpt", &session).unwrap().is_some()).await;
    assert_eq!(v.native_for("chatgpt", &session).unwrap().unwrap().native_id, id, "the thread is linked to that conversation");

    // The Codex app has that conversation open: Codex refuses a second writer, so the question
    // waits in the inbox (the user is at the app), and the run says why.
    std::fs::write(d.join("codex-app-has-it-open"), "").unwrap();
    let (r, _) = tool(&core, "claude", &ws, "mux_ask_peer", json!({"to": "chatgpt", "question": "Round 8 ready", "topic": "M1 review", "wait_s": 0})).await.unwrap();
    let t2 = r["ticket"].as_str().unwrap().to_string();
    wait_until(|| v.runs(&t2).unwrap().iter().any(|x| x["endedAt"].is_string())).await;
    let run = &v.runs(&t2).unwrap()[0];
    assert_eq!(run["mode"], "skipped-resume", "{run}");
    assert!(run["reason"].as_str().unwrap().contains("Codex app has this conversation open"), "{run}");
    assert_eq!(v.ticket(&t2).unwrap().unwrap()["status"], "pending");
    tool(&core, "chatgpt", &PathBuf::from("/"), "mux_reply", json!({"ticket": t2, "text": "ok"})).await.unwrap();
    std::fs::remove_file(d.join("codex-app-has-it-open")).unwrap();
    age(&file, 3600);

    // Switched off explicitly: not even tried.
    v.set_setting("resume.codex_desktop", "off").unwrap();
    let (r, _) = tool(&core, "claude", &ws, "mux_ask_peer", json!({"to": "chatgpt", "question": "Round 8b", "topic": "M1 review", "wait_s": 0})).await.unwrap();
    let t2b = r["ticket"].as_str().unwrap().to_string();
    wait_until(|| !v.runs(&t2b).unwrap().is_empty()).await;
    assert!(v.runs(&t2b).unwrap()[0]["reason"].as_str().unwrap().contains("switched off"), "{:?}", v.runs(&t2b));
    tool(&core, "chatgpt", &PathBuf::from("/"), "mux_reply", json!({"ticket": t2b, "text": "ok"})).await.unwrap();
    v.del_setting("resume.codex_desktop").unwrap();
    age(&file, 3600);

    // The app is closed (default: on): the next question goes straight into that conversation,
    // read-only, and its answer comes back. Nobody pastes anything.
    let starts = v.counter("worker_start").unwrap();
    let (r, _) = tool(&core, "claude", &ws, "mux_ask_peer", json!({"to": "chatgpt", "question": "Round 9 ready", "topic": "M1 review", "wait_s": 20})).await.unwrap();
    assert_eq!(r["status"], "answered", "{r}");
    assert!(r["answer"].as_str().unwrap().contains("linked conversation"), "{r}");
    let t3 = r["ticket"].as_str().unwrap().to_string();
    let run = v.runs(&t3).unwrap().into_iter().find(|x| x["mode"] == "resumed").expect("resumed run");
    assert_eq!(v.runs(&t3).unwrap().len(), 1, "resumed straight away");
    assert_eq!((run["nativeId"].as_str(), run["ok"].as_bool()), (Some(id), Some(true)));
    assert_eq!(run["usage"]["cached"], 800, "token usage is recorded");
    let log = std::fs::read_to_string(d.join("codex.log")).unwrap();
    assert!(log.contains("exec resume") && log.contains(id) && log.contains("sandbox_mode=\"read-only\"") && log.contains(t3.as_str()), "{log}");
    assert_eq!(v.counter("worker_start").unwrap(), starts + 1);

    // The user is in that conversation right now (it changed seconds ago): leave it alone; the
    // question waits in the inbox, and the run says why.
    age(&file, 0);
    let (r, _) = tool(&core, "claude", &ws, "mux_ask_peer", json!({"to": "chatgpt", "question": "Round 10", "topic": "M1 review", "wait_s": 0})).await.unwrap();
    let t4 = r["ticket"].as_str().unwrap().to_string();
    wait_until(|| !v.runs(&t4).unwrap().is_empty()).await;
    assert!(v.runs(&t4).unwrap()[0]["reason"].as_str().unwrap().contains("used"), "{:?}", v.runs(&t4));
    assert_eq!(v.ticket(&t4).unwrap().unwrap()["status"], "pending");
}

#[tokio::test]
async fn a_claude_code_chat_is_resumed_only_when_switched_on() {
    let d = fakes().clone();
    let (core, ws) = setup("resume-claude");
    let v = &core.vault;
    // Cursor and Claude Code have a thread; Claude Code's chat on it is linked (by its hook).
    let t = exchange(&core, "cursor", &ws, "claude", Some("Billing bug"), "Why double charge?", "Webhook retry");
    let session = session_of(&core, &t);
    let chat = "chat-7f3a";
    v.link_native("claude", chat, &ws.to_string_lossy(), &session).unwrap();
    let file = d.join("claude/projects").join(ws.to_string_lossy().replace(['/', '.'], "-")).join(format!("{chat}.jsonl"));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "{}\n").unwrap();
    age(&file, 3600);

    // Off by default: a fresh run, and the record says why it wasn't resumed.
    let (r, _) = tool(&core, "cursor", &ws, "mux_ask_peer", json!({"to": "claude", "question": "Is the retry idempotent?", "topic": "Billing bug", "wait_s": 20})).await.unwrap();
    let t2 = r["ticket"].as_str().unwrap().to_string();
    assert_eq!(r["status"], "answered", "{r}");
    assert!(v.runs(&t2).unwrap().iter().any(|x| x["mode"] == "skipped-resume" && x["reason"].as_str().unwrap().contains("Claude Code chat")), "{:?}", v.runs(&t2));

    // Switched on: resumed in that chat, in plan mode (read-only).
    v.set_setting("resume.claude_code", "on").unwrap();
    let (r, _) = tool(&core, "cursor", &ws, "mux_ask_peer", json!({"to": "claude", "question": "And the refund path?", "topic": "Billing bug", "wait_s": 20})).await.unwrap();
    assert_eq!(r["answer"], "Answer from the linked Claude chat.", "{r}");
    let t3 = r["ticket"].as_str().unwrap().to_string();
    let run = v.runs(&t3).unwrap().into_iter().find(|x| x["mode"] == "resumed").expect("resumed");
    assert_eq!(run["usage"]["cached"], 40);
    let log = std::fs::read_to_string(d.join("claude.log")).unwrap();
    assert!(log.contains(&format!("--resume {chat}")) && log.contains("--permission-mode plan"), "{log}");
}

#[tokio::test]
async fn gemini_keeps_one_session_per_thread_and_resumes_it() {
    let d = fakes().clone();
    let (core, ws) = setup("resume-gemini");
    let v = &core.vault;
    // First question to Gemini on a thread: a fresh run, with a session id AgentMux chose and keeps.
    let (r, _) = tool(&core, "cursor", &ws, "mux_ask_peer", json!({"to": "gemini", "question": "Review the routing spec", "topic": "Routing review", "wait_s": 20})).await.unwrap();
    assert_eq!(r["answer"], "Fresh Gemini answer.", "{r}");
    let t1 = r["ticket"].as_str().unwrap().to_string();
    let session = session_of(&core, &t1);
    let id = v.runs(&t1).unwrap()[0]["nativeId"].as_str().expect("the run's session id").to_string();
    assert!(id.starts_with("a6e7c0de-"), "{id}");
    assert_eq!(v.native_for("gemini", &session).unwrap().unwrap().native_id, id);
    // The next question on the thread resumes that session (cheaper: its history is cached).
    let (r, _) = tool(&core, "cursor", &ws, "mux_ask_peer", json!({"to": "gemini", "question": "And the stacker?", "topic": "Routing review", "wait_s": 20})).await.unwrap();
    assert_eq!(r["answer"], "Resumed Gemini session.", "{r}");
    let t2 = r["ticket"].as_str().unwrap().to_string();
    let run = v.runs(&t2).unwrap().into_iter().find(|x| x["mode"] == "resumed").expect("resumed");
    assert_eq!((run["nativeId"].as_str(), run["usage"]["cached"].as_i64()), (Some(id.as_str()), Some(8500)));
    let log = std::fs::read_to_string(d.join("gemini.log")).unwrap();
    assert!(log.contains(&format!("--session-id {id}")) && log.contains(&format!("--resume {id}")) && log.contains("gemini-readonly.toml") && log.contains("--allowed-mcp-server-names agentmux"), "{log}");
    // A day later the cache is long cold: a fresh run with the brief instead, and the record says why.
    {
        let c = rusqlite::Connection::open(ws.parent().unwrap().join("vault.db")).unwrap();
        c.execute("UPDATE agent_threads SET last_seen = '2020-01-01T00:00:00+00:00' WHERE agent = 'gemini'", []).unwrap();
    }
    let (r, _) = tool(&core, "cursor", &ws, "mux_ask_peer", json!({"to": "gemini", "question": "Anything else?", "topic": "Routing review", "wait_s": 20})).await.unwrap();
    assert_eq!(r["answer"], "Fresh Gemini answer.", "{r}");
    let t3 = r["ticket"].as_str().unwrap().to_string();
    assert!(v.runs(&t3).unwrap().iter().any(|x| x["mode"] == "skipped-resume" && x["reason"].as_str().unwrap().contains("24 h")), "{:?}", v.runs(&t3));
    // A Gemini CLI chat of the user's (linked by its hook) is not resumed until switched on.
    v.link_native("gemini", "5f0c1a2b-user-chat", &ws.to_string_lossy(), &session).unwrap();
    let (r, _) = tool(&core, "cursor", &ws, "mux_ask_peer", json!({"to": "gemini", "question": "One more", "topic": "Routing review", "wait_s": 20})).await.unwrap();
    let t4 = r["ticket"].as_str().unwrap().to_string();
    assert!(v.runs(&t4).unwrap().iter().any(|x| x["reason"].as_str().unwrap_or("").contains("Gemini CLI chat")), "{:?}", v.runs(&t4));
}

#[tokio::test]
async fn cursor_keeps_one_session_per_thread_and_resumes_it() {
    let d = fakes().clone();
    let (core, ws) = setup("resume-cursor");
    let v = &core.vault;

    // 1. Pre-flight auth detection catches "Not logged in" cleanly.
    std::fs::write(d.join("cursor-logged-out"), "").unwrap();
    let (r, _) = tool(&core, "claude", &ws, "mux_ask_peer", json!({"to": "cursor", "question": "Check auth?", "topic": "Cursor auth", "wait_s": 20})).await.unwrap();
    assert_eq!(r["status"], "failed", "{r}");
    assert!(r["error"].as_str().unwrap().contains("cursor-agent login"), "{r}");
    std::fs::remove_file(d.join("cursor-logged-out")).unwrap();

    // 2. First question to Cursor on a thread: create-chat gives cur-chat-999, wakes with --plan
    //    and --approve-mcps and --output-format json, and links cur-chat-999 in agent_threads.
    let (r, _) = tool(&core, "claude", &ws, "mux_ask_peer", json!({"to": "cursor", "question": "Plan the billing fix", "topic": "Cursor billing", "new_session": true, "wait_s": 20})).await.unwrap();
    assert_eq!(r["status"], "answered", "{r}");
    assert_eq!(r["answer"], "Answer from Cursor session.", "{r}");
    let t1 = r["ticket"].as_str().unwrap().to_string();
    let session = session_of(&core, &t1);
    assert_eq!(v.native_for("cursor", &session).unwrap().unwrap().native_id, "cur-chat-999");

    // 3. Second question on the same thread resumes cur-chat-999 without calling create-chat again.
    let (r, _) = tool(&core, "claude", &ws, "mux_ask_peer", json!({"to": "cursor", "question": "Also check webhooks", "topic": "Cursor billing", "wait_s": 20})).await.unwrap();
    assert_eq!(r["status"], "answered", "{r}");
    assert_eq!(r["answer"], "Answer from Cursor session.", "{r}");
    let t2 = r["ticket"].as_str().unwrap().to_string();
    let run = v.runs(&t2).unwrap().into_iter().find(|x| x["mode"] == "resumed").expect("resumed cursor run");
    assert_eq!((run["nativeId"].as_str(), run["usage"]["cached"].as_i64()), (Some("cur-chat-999"), Some(90)));
    let log = std::fs::read_to_string(d.join("cursor.log")).unwrap();
    assert!(log.contains("--plan") && log.contains("--approve-mcps") && log.contains("--resume cur-chat-999"), "{log}");

    // 4. Verify resume::spec omits --plan when allow_edits is true.
    let link = v.native_for("cursor", &session).unwrap().unwrap();
    let edit_spec = agentmux_core::resume::spec(&link, "Apply fix", true, None).unwrap();
    assert!(!edit_spec.args.iter().any(|a| a == "--plan"), "{:?}", edit_spec.args);
    assert!(edit_spec.args.windows(2).any(|w| w == ["--resume", "cur-chat-999"]));
}
