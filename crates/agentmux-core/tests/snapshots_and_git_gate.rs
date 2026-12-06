mod common;

use agentmux_core::{checkout, daemon, plans, snapshot, worktree};
use common::setup;
use serde_json::json;
use std::path::Path;
use std::process::Command;
use tokio::sync::Mutex;

static HOME_LOCK: Mutex<()> = Mutex::const_new(());

fn git_in(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "git {:?} in {} failed: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn worker_git_env_blocks_commit_and_push_everywhere() {
    let _g = HOME_LOCK.blocking_lock();
    let (_core, ws) = setup("git-guard");
    let home = ws.parent().unwrap().join("home");
    std::fs::create_dir_all(&home).unwrap();
    unsafe {
        std::env::set_var("AGENTMUX_HOME", &home);
    }

    let env = checkout::worker_git_env().unwrap();

    git_in(&ws, &["init"]);
    git_in(&ws, &["config", "user.email", "test@example.com"]);
    git_in(&ws, &["config", "user.name", "Test"]);
    std::fs::write(ws.join("README.md"), "# Init\n").unwrap();
    git_in(&ws, &["add", "."]);
    git_in(&ws, &["commit", "-m", "init"]);
    std::fs::write(ws.join("README.md"), "# Edited\n").unwrap();

    // git status works through wrapper
    let mut st = Command::new("git");
    st.arg("-C").arg(&ws).arg("status").env_clear();
    for (k, v) in &env {
        st.env(k, v);
    }
    let st_out = st.output().unwrap();
    assert!(st_out.status.success(), "status must succeed: {}", String::from_utf8_lossy(&st_out.stderr));

    // git commit --no-verify is blocked
    let mut cm = Command::new("git");
    cm.arg("-C").arg(&ws).args(["commit", "-am", "sneaky", "--no-verify"]).env_clear();
    for (k, v) in &env {
        cm.env(k, v);
    }
    let cm_out = cm.output().unwrap();
    assert!(!cm_out.status.success(), "worker git commit --no-verify must be blocked");
    assert!(
        String::from_utf8_lossy(&cm_out.stderr).contains("must NOT commit or push"),
        "stderr: {}",
        String::from_utf8_lossy(&cm_out.stderr)
    );

    // git push is blocked
    let mut ps = Command::new("git");
    ps.arg("-C").arg(&ws).args(["push", "origin", "main"]).env_clear();
    for (k, v) in &env {
        ps.env(k, v);
    }
    let ps_out = ps.output().unwrap();
    assert!(!ps_out.status.success(), "worker git push must be blocked");

    unsafe {
        std::env::remove_var("AGENTMUX_HOME");
    }
}

#[tokio::test]
async fn inplace_snapshot_isolates_edits_supports_hunk_reject_commit_push_and_rewind() {
    let _g = HOME_LOCK.lock().await;
    let (core, ws) = setup("snap-gate");
    let root = ws.parent().unwrap().to_path_buf();
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    unsafe {
        std::env::set_var("AGENTMUX_HOME", &home);
    }

    // Create bare remote for submodule + superproject
    let sub_bare = root.join("sub-remote.git");
    let sub_seed = root.join("sub-seed");
    std::fs::create_dir_all(&sub_bare).unwrap();
    std::fs::create_dir_all(&sub_seed).unwrap();
    git_in(&sub_bare, &["init", "--bare", "-b", "main"]);
    git_in(&sub_seed, &["init", "-b", "main"]);
    git_in(&sub_seed, &["config", "user.email", "dev@example.com"]);
    git_in(&sub_seed, &["config", "user.name", "Dev"]);
    std::fs::write(sub_seed.join("README.md"), "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8\nline9\nline10\n").unwrap();
    git_in(&sub_seed, &["add", "."]);
    git_in(&sub_seed, &["commit", "-m", "sub init"]);
    git_in(&sub_seed, &["remote", "add", "origin", sub_bare.to_str().unwrap()]);
    git_in(&sub_seed, &["push", "-u", "origin", "main"]);

    // Init superproject with submodule + 50 pre-existing untracked files + pre-existing dirty tracked file
    git_in(&ws, &["init", "-b", "main"]);
    git_in(&ws, &["config", "user.email", "dev@example.com"]);
    git_in(&ws, &["config", "user.name", "Dev"]);
    std::fs::write(ws.join("DIRTY_PRE.txt"), "before run\n").unwrap();
    git_in(&ws, &["add", "."]);
    git_in(&ws, &["commit", "-m", "super init"]);

    let add_sub = Command::new("git")
        .arg("-C")
        .arg(&ws)
        .args(["-c", "protocol.file.allow=always", "submodule", "add", "-b", "main", sub_bare.to_str().unwrap(), "pkg/cli"])
        .output()
        .unwrap();
    assert!(add_sub.status.success(), "{}", String::from_utf8_lossy(&add_sub.stderr));
    git_in(&ws, &["commit", "-m", "add submodule"]);
    let sub_dir = ws.join("pkg/cli");
    git_in(&sub_dir, &["config", "user.email", "dev@example.com"]);
    git_in(&sub_dir, &["config", "user.name", "Dev"]);

    // Pre-existing dirty tracked edit + pre-existing 50-file untracked folder (must NEVER appear in agent diff)
    std::fs::write(ws.join("DIRTY_PRE.txt"), "user pre-existing edit\n").unwrap();
    let noise_dir = ws.join("side-project-noise");
    std::fs::create_dir_all(&noise_dir).unwrap();
    for i in 0..50 {
        std::fs::write(noise_dir.join(format!("f{i}.txt")), format!("noise {i}\n")).unwrap();
    }

    let v = &core.vault;
    let room_id = v.ensure_room_only(ws.to_str().unwrap(), "main").unwrap();
    v.set_allow_edits(&room_id, true).unwrap();
    let sess = v.new_session(&room_id, "Snapshot Gate Test").unwrap();

    let plan = v
        .save_plan(
            &sess,
            "Fix READMEs",
            "Edit submodule and root",
            "## Tasks\n- Edit sub README",
            Some("gemini"),
            None,
            None,
            None,
            &[],
            &[plans::PlanTodo {
                id: "t1".into(),
                content: "Edit README".into(),
                status: "completed".into(),
            }],
            &[],
            "user",
            None,
        )
        .unwrap();
    let plan_id = plan["id"].as_str().unwrap().to_string();
    let ticket = v.create_ticket(&sess, &room_id, "user", "gemini", "Edit README", 1, None, false).unwrap();
    v.set_ticket_approved(&ticket, true).unwrap();
    let _ = v.update_plan(&plan_id, &json!({"status": "executing", "activeTicketId": ticket}));

    // 1. Capture pre-run snapshot
    let snap_id = snapshot::capture_pre(v, &sess, &ticket, "gemini", "inplace", &ws.to_string_lossy(), None)
        .unwrap()
        .expect("snapshot id");

    // 2. Simulate agent edits: 2 hunks in pkg/cli/README.md + 1 new file in root
    std::fs::write(
        sub_dir.join("README.md"),
        "line1-EDITED\nline2\nline3\nline4\nline5\nline6\nline7\nline8\nline9\nline10-EDITED\n",
    )
    .unwrap();
    std::fs::write(ws.join("AGENT_NEW.txt"), "new file from agent\n").unwrap();

    // 3. Finalize post-run snapshot
    let count = snapshot::finalize_post(v, &snap_id).unwrap();
    assert_eq!(count, 2, "only the 2 agent-touched files should be recorded (not 50 noise files or DIRTY_PRE.txt)");

    let diff = worktree::worktree_diff(v, &sess).unwrap();
    assert_eq!(diff["totalFiles"], 2);
    let repos = diff["repos"].as_array().unwrap();
    assert_eq!(repos.len(), 2, "superproject + submodule should both appear: {diff}");
    let sub_entry = repos.iter().find(|r| r["repoName"] == "cli").unwrap();
    assert_eq!(sub_entry["mode"], "inplace");
    assert_eq!(sub_entry["files"][0]["hunks"].as_array().unwrap().len(), 2);

    // 3b. Verify read_file_pair returns full beforeText + afterText for the two-column Split Diff editor
    let pair = worktree::read_file_pair(v, &sess, sub_entry["repo"].as_str().unwrap(), "README.md").unwrap();
    assert_eq!(pair["binary"], false);
    assert!(pair["beforeText"].as_str().unwrap().contains("line1\n"));
    assert!(pair["afterText"].as_str().unwrap().contains("line1-EDITED\n"));

    // 4. Reject hunk #0 (top line) on pkg/cli/README.md; line10-EDITED remains
    let after_hunk_reject = worktree::review_hunk(v, &sess, sub_entry["repo"].as_str().unwrap(), "README.md", 0, "reject").unwrap();
    let readme_after = std::fs::read_to_string(sub_dir.join("README.md")).unwrap();
    assert!(readme_after.starts_with("line1\n"), "hunk 0 reverted: {readme_after}");
    assert!(readme_after.contains("line10-EDITED"), "hunk 1 kept: {readme_after}");
    let sub_after = after_hunk_reject["repos"].as_array().unwrap().iter().find(|r| r["repoName"] == "cli").unwrap();
    assert_eq!(sub_after["files"][0]["hunks"].as_array().unwrap().len(), 1);

    // 5. Approve submodule README.md, verify approvedFiles & Commit Approved -> Push gate
    let approved_diff = worktree::review_file(v, &sess, sub_entry["repo"].as_str().unwrap(), "README.md", "accept").unwrap();
    let sub_approved = approved_diff["repos"].as_array().unwrap().iter().find(|r| r["repoName"] == "cli").unwrap();
    assert_eq!(sub_approved["approvedFiles"], json!(["README.md"]));
    assert_eq!(sub_approved["aheadCount"], 0);

    let committed_diff = worktree::commit_repo(v, &sess, sub_entry["repo"].as_str().unwrap(), "docs: update cli readme", None).unwrap();
    let sub_committed = committed_diff["repos"].as_array().unwrap().iter().find(|r| r["repoName"] == "cli").unwrap();
    assert_eq!(sub_committed["aheadCount"], 1, "local commit should put repo 1 ahead before user pushes");
    assert_eq!(sub_committed["approvedFiles"], json!([]));

    // Verify bare remote has NOT received the commit yet until explicit user push
    let remote_log_before = git_in(&sub_bare, &["log", "--oneline"]);
    assert!(!remote_log_before.contains("docs: update cli readme"), "must NOT auto-push before user clicks Push");

    let pushed_diff = worktree::push_repo(v, &sess, sub_entry["repo"].as_str().unwrap()).unwrap();
    let remote_log_after = git_in(&sub_bare, &["log", "--oneline"]);
    assert!(remote_log_after.contains("docs: update cli readme"));
    assert!(
        pushed_diff["repos"].as_array().unwrap().iter().all(|r| r["repoName"] != "cli" || r["aheadCount"] == 0),
        "aheadCount should be 0 after push: {pushed_diff}"
    );

    // 6. Test Rewind Run on a fresh run: restores edited + newly created file, leaves DIRTY_PRE.txt untouched, resets plan
    let ticket2 = v.create_ticket(&sess, &room_id, "user", "gemini", "Edit again", 1, None, false).unwrap();
    let _ = v.update_plan(&plan_id, &json!({"status": "executing", "activeTicketId": ticket2}));
    let snap2 = snapshot::capture_pre(v, &sess, &ticket2, "gemini", "inplace", &ws.to_string_lossy(), None)
        .unwrap()
        .unwrap();
    std::fs::write(ws.join("DIRTY_PRE.txt"), "agent overwrote pre-dirty file\n").unwrap();
    std::fs::write(ws.join("TEMP_CREATED.txt"), "delete me on rewind\n").unwrap();
    assert_eq!(snapshot::finalize_post(v, &snap2).unwrap(), 2);

    let after_rewind = worktree::rewind_snapshot(v, &sess, &snap2).unwrap();
    assert_eq!(std::fs::read_to_string(ws.join("DIRTY_PRE.txt")).unwrap(), "user pre-existing edit\n");
    assert!(!ws.join("TEMP_CREATED.txt").exists(), "agent-created file must be deleted on rewind");
    assert!(after_rewind["snapshots"].as_array().unwrap().iter().any(|s| s["id"] == snap2 && s["status"] == "rewound"));
    let plan_after_rewind = v.get_plan(&plan_id).unwrap().unwrap();
    assert_eq!(plan_after_rewind["status"], "ready");

    unsafe {
        std::env::remove_var("AGENTMUX_HOME");
    }
}

#[tokio::test]
async fn daemon_ping_reports_tool_count_and_shutdown_stops_cleanly() {
    let _g = HOME_LOCK.lock().await;
    let (core, ws) = setup("daemon-ping");
    let home = ws.parent().unwrap().join("home");
    std::fs::create_dir_all(&home).unwrap();
    unsafe {
        std::env::set_var("AGENTMUX_HOME", &home);
    }

    let sw = daemon::Switch::new(core);
    sw.start().await.unwrap();

    let ping = daemon::control_request("ping").await.unwrap();
    let expected_tools = agentmux_core::mcp::tools().len() as u64;
    assert_eq!(ping["toolCount"].as_u64(), Some(expected_tools));
    assert!(ping["version"].as_str().is_some());
    assert!(ping["pid"].as_u64().is_some());

    let shut = daemon::control_request("daemon.shutdown").await.unwrap();
    assert_eq!(shut, json!(true));
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert!(daemon::control_request("ping").await.is_err());

    unsafe {
        std::env::remove_var("AGENTMUX_HOME");
    }
}
