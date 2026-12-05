//! Phase 3: Multi-Task Chore Orchestration (`am_job` fan-out / fan-in & single Grok wake).

mod common;
use common::*;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[tokio::test]
async fn multi_task_job_fans_out_suppresses_intermediate_wakes_and_wakes_grok_once() {
    let (core, ws) = setup("jobs");
    let base = ws.parent().unwrap().to_path_buf();
    let bin = base.join("bin");
    std::fs::create_dir_all(&bin).unwrap();

    // Local HTTP webhook server to count exact wakes delivered to Grok.
    let (url, wakes) = fake_server(Arc::new(|_p: &str, _b: &Value| (200, json!({})))).await;

    let cursor_log = base.join("cursor.log");
    let fake_cursor = bin.join("cursor-agent");
    std::fs::write(
        &fake_cursor,
        format!(
            r#"#!/bin/sh
if [ "$1" = "status" ]; then echo "Logged in as test@example.com"; exit 0; fi
case " $* " in *" create-chat "*) echo "cur-job-1"; exit 0 ;; esac
echo "ARGS=$*" >> {log}
is_plan=0; ws_dir="."; prev=""
for a in "$@"; do
  if [ "$a" = "--plan" ]; then is_plan=1; fi
  if [ "$prev" = "--workspace" ]; then ws_dir="$a"; fi
  prev="$a"
done
if [ "$is_plan" = "1" ]; then
  printf '{{"type":"result","session_id":"cur-job-1","result":"Cursor plan ready for engine.txt"}}\n'
else
  cd "$ws_dir" || exit 1
  echo "engine-done" > engine.txt
  printf '{{"type":"result","session_id":"cur-job-1","result":"Cursor implemented engine.txt"}}\n'
fi
"#,
            log = cursor_log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_cursor, std::fs::Permissions::from_mode(0o755)).unwrap();

    let claude_log = base.join("claude.log");
    let fake_claude = bin.join("claude");
    std::fs::write(
        &fake_claude,
        format!(
            r#"#!/bin/sh
echo "ARGS=$*" >> {log}
is_plan=0; prev=""
for a in "$@"; do
  if [ "$a" = "plan" ] && [ "$prev" = "--permission-mode" ]; then is_plan=1; fi
  prev="$a"
done
if [ "$is_plan" = "1" ]; then
  sleep 1
  printf '{{"type":"result","session_id":"cla-job-1","result":"Claude plan ready for docs.txt"}}\n'
else
  echo "docs-done" > docs.txt
  printf '{{"type":"result","session_id":"cla-job-1","result":"Claude wrote docs.txt"}}\n'
fi
"#,
            log = claude_log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();

    // SAFETY: single test per process in this integration test binary.
    unsafe {
        std::env::set_var("AGENTMUX_HOME", base.join("home"));
        std::env::set_var("AGENTMUX_CURSOR_BIN", &fake_cursor);
        std::env::set_var("AGENTMUX_SECRET_GROK_WEBHOOK_KEY_GROK", "secret-k");
        std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin.display()));
    }

    git(&ws, &["init", "-q", "-b", "main"]);
    std::fs::write(ws.join("engine.txt"), "init\n").unwrap();
    std::fs::write(ws.join("docs.txt"), "init\n").unwrap();
    std::fs::create_dir_all(ws.join(".agentmux")).unwrap();
    std::fs::write(ws.join(".agentmux/check"), "#!/bin/sh\necho \"checked:$AGENTMUX_FILES_CHANGED\"\n").unwrap();
    std::fs::set_permissions(ws.join(".agentmux/check"), std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&ws, &["add", "."]);
    git(&ws, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "init"]);

    let bot = core.vault.add_bot("Grok").unwrap();
    core.vault.set_can_ask(&bot, true).unwrap();
    agentmux_core::webhook::save(&core.vault, &bot, &format!("{url}/automations/webhook/r1"), "secret-k").unwrap();
    let _ = tool(&core, "claude", &ws, "mux_use_room", json!({"name": "JobRoom"})).await.unwrap();

    // 1. Grok dispatches a 2-task plan job with wait_s=0 so webhook aggregation is exercised.
    let (r1, _) = tool(
        &core,
        &bot,
        &ws,
        "mux_dispatch_job",
        json!({
            "room": "JobRoom",
            "topic": "dual chore",
            "title": "Engine + Docs Chore",
            "mode": "plan",
            "wait_s": 0,
            "tasks": [
                {"to": "cursor", "title": "Engine Plan", "question": "Plan engine.txt change"},
                {"to": "claude", "title": "Docs Plan", "question": "Plan docs.txt change"}
            ]
        }),
    )
    .await
    .unwrap();
    assert_eq!(r1["status"], "job_running", "{r1}");
    let job_id = r1["jobId"].as_str().unwrap().to_string();
    let handle = r1["threadHandle"].as_str().unwrap().to_string();
    let sess = core.resolve_thread_ref(&bot, &handle).unwrap();

    // Wait briefly so cursor finishes first while claude is still sleeping 1s: Grok must NOT be woken yet.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(wakes.lock().unwrap().len(), 0, "intermediate task completion must NOT wake Grok");

    // Wait for both tasks + the 2s job_notify delay to deliver the single consolidated wake.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if !wakes.lock().unwrap().is_empty() {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "timed out waiting for single Grok job wake");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    let captured = wakes.lock().unwrap().clone();
    assert_eq!(captured.len(), 1, "expected exactly ONE Grok wake for the whole job, got: {captured:?}");
    let msg = captured[0].1.to_string();
    assert!(msg.contains("Cursor plan ready") && msg.contains("Claude plan ready"), "{msg}");
    assert!(msg.contains("cur-job-1") && msg.contains("cla-job-1"), "{msg}");
    assert_eq!(core.vault.job(&job_id).unwrap().unwrap()["status"], "awaiting_approval");
    assert_eq!(core.vault.approval(&sess).unwrap().unwrap()["state"], "awaiting_approval");

    // 2. Grok calls mux_approve on the thread -> executes BOTH tasks sequentially in the same worktree!
    let (r2, _) = tool(
        &core,
        &bot,
        &ws,
        "mux_approve",
        json!({
            "thread": handle,
            "action": "approve",
            "use_worktree": true,
            "wait_s": 25
        }),
    )
    .await
    .unwrap();
    assert_eq!(r2["status"], "done", "{r2}");
    assert_eq!(r2["mode"], "execute", "{r2}");
    assert_eq!(r2["approvalState"], "plan_only", "reverts to plan_only after execution job settles");

    // Both edits landed in the isolated worktree while main checkout stayed clean.
    let wt_path = Path::new(r2["worktree"]["worktree"].as_str().unwrap());
    assert_eq!(std::fs::read_to_string(wt_path.join("engine.txt")).unwrap().trim(), "engine-done");
    assert_eq!(std::fs::read_to_string(wt_path.join("docs.txt")).unwrap().trim(), "docs-done");
    assert_eq!(std::fs::read_to_string(ws.join("engine.txt")).unwrap().trim(), "init");
    assert_eq!(std::fs::read_to_string(ws.join("docs.txt")).unwrap().trim(), "init");

    // Wait past the 2s notify delay to verify synchronous mux_approve suppressed duplicate webhook wake.
    tokio::time::sleep(std::time::Duration::from_millis(2300)).await;
    assert_eq!(wakes.lock().unwrap().len(), 1, "synchronous mux_approve should not trigger an extra webhook wake");
}
