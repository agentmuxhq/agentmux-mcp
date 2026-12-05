//! Phase 2: Plan -> Approve -> Worktree Execution Gate.
//!
//! Verifies that:
//! 1. A cloud bot (Grok) asking `@cursor` runs in `--plan` mode (`read_only = true`) and
//!    transitions `am_approval.state` to `awaiting_approval`.
//! 2. `mux_approve(action: "revise")` sends a read-only `--plan` revision resuming the same chat.
//! 3. `mux_approve(action: "approve")` creates an isolated git worktree, resumes `@cursor`'s
//!    native chat WITHOUT `--plan` inside the worktree, runs `.agentmux/check`, returns diff
//!    stats, and automatically reverts `am_approval.state` back to `plan_only`.
//! 4. A subsequent bot prompt in the same thread stays `--plan` (read-only).
//! 5. `mux_approve(action: "reject")` transitions `am_approval.state` to `rejected`.

mod common;
use common::*;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[tokio::test]
async fn bot_plan_approve_executes_in_worktree_and_reverts_to_plan_only() {
    let (core, ws) = setup("approve-wt");
    let base = ws.parent().unwrap().to_path_buf();
    let bin = base.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = base.join("cursor.log");
    let fake_cursor = bin.join("cursor-agent");
    std::fs::write(
        &fake_cursor,
        format!(
            r#"#!/bin/sh
if [ "$1" = "status" ]; then
  echo "Logged in as test@example.com"
  exit 0
fi
case " $* " in
  *" create-chat "*)
    echo "cur-chat-plan-1"
    exit 0
    ;;
esac
echo "ARGS=$*" >> {log}
is_plan=0
ws_dir="."
prev=""
for a in "$@"; do
  if [ "$a" = "--plan" ]; then is_plan=1; fi
  if [ "$prev" = "--workspace" ]; then ws_dir="$a"; fi
  prev="$a"
done
echo "PWD=$(pwd) WS=$ws_dir PLAN=$is_plan" >> {log}
if [ "$is_plan" = "1" ]; then
  printf '{{"type":"result","session_id":"cur-chat-plan-1","result":"Plan: edit app.txt to say approved-v2"}}\n'
else
  cd "$ws_dir" || exit 1
  echo "approved-v2" > app.txt
  printf '{{"type":"result","session_id":"cur-chat-plan-1","result":"Executed plan in worktree"}}\n'
fi
"#,
            log = log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_cursor, std::fs::Permissions::from_mode(0o755)).unwrap();

    // SAFETY: single test per process in this integration test binary.
    unsafe {
        std::env::set_var("AGENTMUX_HOME", base.join("home"));
        std::env::set_var("AGENTMUX_CURSOR_BIN", &fake_cursor);
    }

    // Initialize a git repo with `.agentmux/check` in the developer checkout.
    git(&ws, &["init", "-q", "-b", "main"]);
    std::fs::write(ws.join("app.txt"), "original\n").unwrap();
    std::fs::create_dir_all(ws.join(".agentmux")).unwrap();
    std::fs::write(
        ws.join(".agentmux/check"),
        "#!/bin/sh\necho \"check-files:$AGENTMUX_FILES_CHANGED\"\ngrep -q approved-v2 app.txt\n",
    )
    .unwrap();
    std::fs::set_permissions(ws.join(".agentmux/check"), std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&ws, &["add", "."]);
    git(&ws, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "init"]);

    // Register Grok with can_ask=true and create the product room.
    let bot = core.vault.add_bot("Grok").unwrap();
    core.vault.set_can_ask(&bot, true).unwrap();
    let (use_res, _) = tool(&core, "claude", &ws, "mux_use_room", json!({"name": "ApproveTest"})).await.unwrap();
    let room = use_res["room"].as_str().unwrap().to_string();
    assert_eq!(core.vault.room(&room).unwrap().unwrap()["allowEdits"], false, "room starts read-only by default");

    // 1. Grok asks @cursor -> must run in --plan mode and land in awaiting_approval.
    let (r1, _) = tool(
        &core,
        &bot,
        &ws,
        "mux_ask_peer",
        json!({
            "to": "cursor",
            "room": "ApproveTest",
            "topic": "update app",
            "new_session": true,
            "question": "Propose a plan to update app.txt",
            "wait_s": 20
        }),
    )
    .await
    .unwrap();
    assert_eq!(r1["status"], "answered", "{r1}");
    assert!(r1["answer"].as_str().unwrap().contains("Plan:"), "{r1}");
    let handle = r1["threadHandle"].as_str().unwrap().to_string();
    let sess = core.resolve_thread_ref(&bot, &handle).unwrap();
    assert_eq!(core.vault.approval(&sess).unwrap().unwrap()["state"], "awaiting_approval");
    assert_eq!(std::fs::read_to_string(ws.join("app.txt")).unwrap().trim(), "original");

    // 2. Grok calls mux_approve(action="revise") -> stays --plan, resumes cur-chat-plan-1.
    let (r2, _) = tool(
        &core,
        &bot,
        &ws,
        "mux_approve",
        json!({
            "thread": handle,
            "action": "revise",
            "instruction": "Also include check verification in plan",
            "wait_s": 20
        }),
    )
    .await
    .unwrap();
    assert_eq!(r2["status"], "answered", "{r2}");
    assert_eq!(core.vault.approval(&sess).unwrap().unwrap()["state"], "awaiting_approval");

    // 3. Grok calls mux_approve(action="approve") -> creates worktree, edits inside worktree, runs check, reverts to plan_only.
    let (r3, _) = tool(
        &core,
        &bot,
        &ws,
        "mux_approve",
        json!({
            "thread": handle,
            "action": "approve",
            "use_worktree": true,
            "wait_s": 20
        }),
    )
    .await
    .unwrap();
    assert_eq!(r3["status"], "answered", "{r3}");
    assert!(r3["answer"].as_str().unwrap().contains("Executed plan in worktree"), "{r3}");
    assert_eq!(r3["worktree"]["filesChanged"], json!(["app.txt"]), "{r3}");
    assert_eq!(core.vault.approval(&sess).unwrap().unwrap()["state"], "plan_only", "reverts to plan_only after execution");

    // Developer checkout must remain untouched; worktree has the edit.
    assert_eq!(std::fs::read_to_string(ws.join("app.txt")).unwrap().trim(), "original");
    let wt_path = Path::new(r3["worktree"]["worktree"].as_str().unwrap());
    assert_eq!(std::fs::read_to_string(wt_path.join("app.txt")).unwrap().trim(), "approved-v2");

    // 4. Subsequent unapproved question from Grok on the same thread is back to --plan mode.
    let (r4, _) = tool(
        &core,
        &bot,
        &ws,
        "mux_ask_peer",
        json!({
            "to": "cursor",
            "thread": handle,
            "question": "Check what else is needed",
            "wait_s": 20
        }),
    )
    .await
    .unwrap();
    assert_eq!(r4["status"], "answered", "{r4}");

    // Verify cursor-agent call sequence: PLAN=1, PLAN=1, PLAN=0 (resumed), PLAN=1 (resumed).
    let log_text = std::fs::read_to_string(&log).unwrap();
    let plan_flags: Vec<&str> = log_text
        .lines()
        .filter(|l| l.starts_with("PWD="))
        .filter_map(|l| l.split_whitespace().find(|p| p.starts_with("PLAN=")))
        .collect();
    assert_eq!(plan_flags, vec!["PLAN=1", "PLAN=1", "PLAN=0", "PLAN=1"], "log:\n{log_text}");
    let resume_count = log_text.lines().filter(|l| l.starts_with("ARGS=") && l.contains("--resume cur-chat-plan-1")).count();
    assert_eq!(resume_count, 3, "turns 2, 3, and 4 should all --resume cur-chat-plan-1:\n{log_text}");

    // 5. Reject transitions state to rejected without waking an agent.
    let (r5, _) = tool(
        &core,
        &bot,
        &ws,
        "mux_approve",
        json!({
            "thread": handle,
            "action": "reject",
            "instruction": "Wait until tomorrow"
        }),
    )
    .await
    .unwrap();
    assert_eq!(r5["status"], "rejected", "{r5}");
    assert_eq!(core.vault.approval(&sess).unwrap().unwrap()["state"], "rejected");
}
