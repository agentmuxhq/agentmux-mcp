mod common;
use agentmux_core::{brief, checkout, resume, worktree};
use common::*;
use serde_json::json;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_repo_with_lines(dir: &Path) {
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "user.name", "Test"]);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let lines: Vec<String> = (1..=14).map(|i| format!("line {i}")).collect();
    std::fs::write(dir.join("src/app.txt"), format!("{}\n", lines.join("\n"))).unwrap();
    std::fs::write(dir.join("README.md"), "header\noriginal readme\nfooter\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", "init"]);
}

#[tokio::test]
async fn warm_delta_injects_only_cross_agent_changes_and_handoff_brief_is_bounded() {
    let (core, ws) = setup("delta-handoff");
    let base = ws.parent().unwrap().to_path_buf();
    unsafe {
        std::env::set_var("AGENTMUX_HOME", base.join("home"));
    }
    init_repo_with_lines(&ws);
    std::fs::create_dir_all(ws.join(".knowledge")).unwrap();
    std::fs::write(ws.join(".knowledge/HARD_RULES.md"), "Never commit directly to main.\n").unwrap();

    let (room_res, _) = tool(&core, "claude", &ws, "mux_use_room", json!({"name": "DeltaTest"}))
        .await
        .unwrap();
    let room_id = room_res["room"].as_str().unwrap().to_string();
    let room_v = core.vault.room(&room_id).unwrap().unwrap();

    // Turn 1: user -> claude.
    let t1 = core
        .start_ticket_in(
            &ctx("user", &ws),
            Some(&room_id),
            None,
            "claude",
            "Plan the auth fix.",
            None,
        )
        .unwrap();
    let sess = session_of(&core, &t1);
    core.finish(&t1, "answered", "CLAUDE_PLAN_ALPHA: use token rotation.", None)
        .unwrap();

    // Immediately checking delta for @claude (no other agent spoke since) -> None (0 extra tokens).
    let probe_same = json!({
        "id": "T-next-claude",
        "from": "user",
        "to": "claude",
        "sessionId": sess,
        "question": "Any more details?"
    });
    assert!(
        brief::build_delta(&core.vault, &probe_same, &room_v)
            .unwrap()
            .is_none(),
        "consecutive same-agent turn should not inject a delta"
    );

    // Meanwhile @cursor executes a turn and writes a result fact.
    let t2 = core
        .start_ticket_in(
            &ctx("user", &ws),
            Some(&room_id),
            Some(&sess),
            "cursor",
            "Implement token rotation.",
            None,
        )
        .unwrap();
    core.finish_with_result(
        &t2,
        "answered",
        "CURSOR_EXEC_BETA: rotated tokens in auth.ts",
        None,
        &[],
        Some(json!({
            "outcome": "fixed",
            "verification": "tested",
            "summary": "Rotated JWT tokens in auth.ts",
            "evidence": {"commands": ["cargo test"], "files_changed": ["src/auth.ts"]}
        })),
    )
    .unwrap();

    // Now @claude returns -> delta must contain @cursor's work and NOT @claude's old reply.
    let delta = brief::build_delta(&core.vault, &probe_same, &room_v)
        .unwrap()
        .expect("expected delta after @cursor worked");
    assert!(delta.len() <= brief::DELTA_MAX, "delta too large: {}", delta.len());
    assert!(delta.contains("CURSOR_EXEC_BETA"), "delta missing cursor message: {delta}");
    assert!(delta.contains("Rotated JWT tokens"), "delta missing result fact: {delta}");
    assert!(!delta.contains("CLAUDE_PLAN_ALPHA"), "delta should not replay claude's own old turn: {delta}");

    let resumed = resume::prompt_with_delta(&probe_same, "DeltaTest", false, Some(&delta));
    assert!(resumed.starts_with("## While you were away in this thread"), "{resumed}");

    // Self-contained handoff brief for web-only ChatGPT/Claude Desktop.
    let handoff = brief::handoff_brief(&core.vault, &sess, Some("chatgpt")).unwrap();
    assert!(handoff.contains("Never commit directly to main."), "{handoff}");
    assert!(handoff.contains("Rotated JWT tokens"), "{handoff}");
    let marker = "## Question from @user";
    let idx = handoff.find(marker).unwrap();
    assert!(idx <= brief::CONTEXT_MAX + 4, "handoff context exceeded 4KB: {idx}");

    // Inbox-only agent invited into an existing thread receives cold-join context in `mux_inbox`.
    core.vault.set_wake_kind("claude-desktop", "inbox").unwrap();
    let t_cd = core
        .start_ticket_in(
            &ctx("user", &ws),
            Some(&room_id),
            Some(&sess),
            "claude-desktop",
            "Can you contribute as well?",
            None,
        )
        .unwrap();
    let (inbox, _) = tool(&core, "claude-desktop", &ws, "mux_inbox", json!({}))
        .await
        .unwrap();
    let item = inbox
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["ticket"] == t_cd)
        .expect("pending ticket in claude-desktop inbox");
    let ctx_str = item["context"].as_str().expect("mux_inbox should include context");
    assert!(ctx_str.contains("Never commit directly to main."), "{ctx_str}");
    assert!(ctx_str.contains("Rotated JWT tokens"), "{ctx_str}");

    // Stale `wake_kind = 'inbox'` on a CLI provider (e.g. upgraded ChatGPT/Codex) heals to 'cli'.
    core.vault.set_wake_kind("chatgpt", "inbox").unwrap();
    core.vault.seed_providers().unwrap();
    let cg = core
        .vault
        .providers()
        .unwrap()
        .into_iter()
        .find(|p| p["id"] == "chatgpt")
        .unwrap();
    assert_eq!(cg["wakeKind"], "cli", "{cg}");
}

#[tokio::test]
async fn worktree_diff_hunk_and_file_review_with_conflict_guard() {
    let (core, ws) = setup("diff-review");
    let base = ws.parent().unwrap().to_path_buf();
    unsafe {
        std::env::set_var("AGENTMUX_HOME", base.join("home"));
    }
    init_repo_with_lines(&ws);

    let (room_res, _) = tool(&core, "claude", &ws, "mux_use_room", json!({"name": "DiffTest"}))
        .await
        .unwrap();
    let room_id = room_res["room"].as_str().unwrap().to_string();

    let t1 = core
        .start_ticket_in(&ctx("user", &ws), Some(&room_id), None, "cursor", "Start thread", None)
        .unwrap();
    let sess = session_of(&core, &t1);
    core.finish(&t1, "answered", "Ready", None).unwrap();

    // Provision isolated worktree, simulate agent edits, then release lease.
    let co = checkout::prepare(&core.vault, &sess, &ws.to_string_lossy(), "T-edit-1", 60)
        .unwrap()
        .unwrap();
    let mut lines: Vec<String> = (1..=14).map(|i| format!("line {i}")).collect();
    lines[1] = "line 2 EDIT_HUNK_0".into();
    lines[12] = "line 13 EDIT_HUNK_1".into();
    std::fs::write(co.path.join("src/app.txt"), format!("{}\n", lines.join("\n"))).unwrap();
    std::fs::write(co.path.join("src/new_helper.ts"), "export const ok = true;\n").unwrap();
    std::fs::write(co.path.join("README.md"), "header\nupdated readme\nfooter\n").unwrap();
    let _ = checkout::finish(&core.vault, &co, "T-edit-1");

    // 1. Inspect parsed diff.
    let diff = worktree::worktree_diff(&core.vault, &sess).unwrap();
    assert_eq!(diff["totalFiles"], 3, "{diff}");
    let repo_str = diff["repos"][0]["repo"].as_str().unwrap().to_string();
    let app_file = diff["repos"][0]["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == "src/app.txt")
        .unwrap();
    assert_eq!(app_file["status"], "M");
    assert_eq!(app_file["hunks"].as_array().unwrap().len(), 2, "{app_file}");

    // 2. Accept Hunk 0 of src/app.txt -> lands UNSTAGED in main checkout; Hunk 1 stays pending.
    let after_h0 = worktree::review_hunk(&core.vault, &sess, &repo_str, "src/app.txt", 0, "accept").unwrap();
    let main_app = std::fs::read_to_string(ws.join("src/app.txt")).unwrap();
    assert!(main_app.contains("EDIT_HUNK_0"), "{main_app}");
    assert!(!main_app.contains("EDIT_HUNK_1"), "{main_app}");
    // Must be unstaged in main checkout (` M src/app.txt`).
    let main_st = Command::new("git")
        .arg("-C")
        .arg(&ws)
        .args(["status", "--porcelain"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&main_st.stdout).contains(" M src/app.txt"));
    let remaining_app = after_h0["repos"][0]["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == "src/app.txt")
        .unwrap();
    assert_eq!(remaining_app["hunks"].as_array().unwrap().len(), 1, "{remaining_app}");

    // 3. Reject remaining hunk (index 0 now) of src/app.txt -> disappears from pending diff & records fact.
    let after_rej = worktree::review_hunk(&core.vault, &sess, &repo_str, "src/app.txt", 0, "reject").unwrap();
    assert!(
        !after_rej["repos"][0]["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == "src/app.txt"),
        "{after_rej}"
    );
    let facts = core.vault.thread_facts(&sess, 10).unwrap();
    assert!(
        facts.iter().any(|f| f["content"].as_str().unwrap_or("").contains("rejected hunk #1 of src/app.txt")),
        "{facts:?}"
    );

    // 4. Conflict guard: dirty conflicting line in main checkout refuses File Accept cleanly.
    std::fs::write(ws.join("README.md"), "header\ndirty local conflict\nfooter\n").unwrap();
    let conflict = worktree::review_file(&core.vault, &sess, &repo_str, "README.md", "accept");
    assert!(conflict.is_err(), "expected conflict error");
    assert!(
        conflict.unwrap_err().to_string().contains("conflict"),
        "expected conflict message"
    );
    assert!(std::fs::read_to_string(ws.join("README.md"))
        .unwrap()
        .contains("dirty local conflict"));

    // Restore main README.md and Approve All remaining files (README.md + untracked src/new_helper.ts).
    git(&ws, &["checkout", "--", "README.md"]);
    let after_all = worktree::review_all(&core.vault, &sess, &repo_str, "accept").unwrap();
    assert_eq!(after_all["totalFiles"], 0, "{after_all}");
    assert!(std::fs::read_to_string(ws.join("README.md")).unwrap().contains("updated readme"));
    assert_eq!(
        std::fs::read_to_string(ws.join("src/new_helper.ts")).unwrap(),
        "export const ok = true;\n"
    );

    // 5. Reject All discards a newly created worktree edit without touching main.
    std::fs::write(co.path.join("junk.txt"), "discard me\n").unwrap();
    let before_rej_all = worktree::worktree_diff(&core.vault, &sess).unwrap();
    assert_eq!(before_rej_all["totalFiles"], 1);
    let after_rej_all = worktree::review_all(&core.vault, &sess, &repo_str, "reject").unwrap();
    assert_eq!(after_rej_all["totalFiles"], 0);
    assert!(!co.path.join("junk.txt").exists());
    assert!(!ws.join("junk.txt").exists());
}
