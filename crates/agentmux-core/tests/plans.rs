mod common;

use agentmux_core::decision::{AskRequest, AskResult};
use agentmux_core::{brief, plans};
use common::{ctx, setup, tool};
use serde_json::json;
use tokio::sync::Mutex;

static ENV_LOCK: Mutex<()> = Mutex::const_new(());

#[test]
fn plan_md_frontmatter_roundtrip_and_reply_extraction() {
    let sample = json!({
        "id": "plan-123",
        "title": "OSS Launch README",
        "overview": "Clean up OSS README links and telemetry notes.",
        "bodyMd": "## Goal\nUpdate two README files.\n\n## Tasks\n### Task 1: Edit CLI README\n- [ ] Add UTM params",
        "agent": "chatgpt",
        "model": "gpt-5-codex",
        "reasoningEffort": "high",
        "params": {"useWorktree": true, "instructions": "Run cargo test"},
        "goals": ["All UTM params present", "No legacy claims"],
        "todos": [
            {"id": "todo-1", "content": "Edit open-core README", "status": "pending"},
            {"id": "todo-2", "content": "Edit cli README", "status": "completed"}
        ],
        "questions": [],
        "status": "draft",
        "createdAt": "2026-12-04T10:00:00Z",
        "updatedAt": "2026-12-04T10:00:00Z"
    });
    let md = plans::render_plan_md(&sample);
    assert!(md.contains("reasoning_effort: high"));
    assert!(md.contains("## Goals"));
    assert!(md.contains("## Todos"));

    let (fm, body) = plans::parse_plan_md(&md).expect("parse frontmatter");
    assert_eq!(fm.id, "plan-123");
    assert_eq!(fm.name, "OSS Launch README");
    assert_eq!(fm.agent.as_deref(), Some("chatgpt"));
    assert_eq!(fm.model.as_deref(), Some("gpt-5-codex"));
    assert_eq!(fm.reasoning_effort.as_deref(), Some("high"));
    assert_eq!(fm.goals.len(), 2);
    assert_eq!(fm.todos.len(), 2);
    assert!(body.contains("Update two README files"));

    // Plain markdown reply extraction (when an agent like Gemini outputs markdown instead of mux_create_plan)
    let gemini_reply = "# Execution Plan — OSS GitHub README\n\n\
        Summary of the 3 remaining edits.\n\n\
        ## Goals\n- Keep quick-start intact\n- Add utm_campaign=oss-launch\n\n\
        ## Todos\n- [ ] Update engine README\n- [ ] Update CLI README\n";
    let ext = plans::extract_plan_from_reply(gemini_reply, Some("fallback")).expect("extracted");
    assert_eq!(ext.title, "Execution Plan — OSS GitHub README");
    assert_eq!(ext.goals, vec!["Keep quick-start intact", "Add utm_campaign=oss-launch"]);
    assert_eq!(ext.todos.len(), 2);
    assert_eq!(ext.todos[0].content, "Update engine README");
}

#[tokio::test]
async fn mcp_plan_lifecycle_plan_mode_brief_and_execute_plan() {
    let _g = ENV_LOCK.lock().await;
    let (core, ws) = setup("plans-lifecycle");
    let home = ws.parent().unwrap().to_path_buf();
    unsafe {
        std::env::set_var("AGENTMUX_HOME", &home);
        std::env::set_var("AGENTMUX_SKIP_PREFLIGHT_PING", "1");
    }

    // Initialize git repo in ws so worktree execution can run
    let _ = std::process::Command::new("git").args(["init"]).current_dir(&ws).output();
    let _ = std::process::Command::new("git").args(["config", "user.email", "t@example.com"]).current_dir(&ws).output();
    let _ = std::process::Command::new("git").args(["config", "user.name", "Test"]).current_dir(&ws).output();
    std::fs::write(ws.join("README.md"), "# Demo\n").unwrap();
    let _ = std::process::Command::new("git").args(["add", "."]).current_dir(&ws).output();
    let _ = std::process::Command::new("git").args(["commit", "-m", "init"]).current_dir(&ws).output();

    let v = &core.vault;
    let room_id = v.ensure_room_only(ws.to_str().unwrap(), "main").unwrap();
    let sess = v.new_session(&room_id, "OSS README edits").unwrap();

    // 0. Even if prompt asks to "create a plan", planMode stays OFF unless explicitly enabled (suggest-only, never enforce)
    let c = ctx("cursor", &ws);
    let plain_asked = core
        .handle_ask(
            &c,
            AskRequest {
                to: "claude-desktop".into(),
                question: "now create a plan on this".into(),
                session: Some(sess.clone()),
                plan_mode: false,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let plain_tid = match plain_asked {
        AskResult::Ticket(t) => t,
        other => panic!("expected Ticket, got {other:?}"),
    };
    let plain_row = v.ticket(&plain_tid).unwrap().unwrap();
    assert_eq!(plain_row["planMode"], false, "planMode must never auto-enforce without user toggle");
    let r_row = v.room(&room_id).unwrap().unwrap();
    let plain_brief = brief::build(v, &plain_row, &r_row, false).unwrap();
    assert!(!plain_brief.tail.contains("## Plan Mode Contract"));
    core.finish_with_result(&plain_tid, "answered", "Quick text reply", None, &[], None).unwrap();

    // 1. Ask in explicit Plan Mode -> creates ticket with planMode=true and injects Plan Mode Contract into brief
    let asked = core
        .handle_ask(
            &c,
            AskRequest {
                to: "claude-desktop".into(),
                question: "Draft a plan for the README edits".into(),
                session: Some(sess.clone()),
                plan_mode: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let ticket_id = match asked {
        AskResult::Ticket(t) => t,
        other => panic!("expected Ticket, got {other:?}"),
    };
    let t_row = v.ticket(&ticket_id).unwrap().unwrap();
    assert_eq!(t_row["planMode"], true);
    let b = brief::build(v, &t_row, &r_row, false).unwrap();
    assert!(b.tail.contains("## Plan Mode Contract"));
    assert!(b.tail.contains("mux_create_plan"));

    // 2. When the agent finishes its plan-mode reply without calling mux_create_plan, finish_with_result auto-extracts it
    let reply_text = "# README Fix Plan\n\nClean up legacy links.\n\n## Goals\n- Zero broken links\n\n## Todos\n- [ ] Edit README.md\n";
    core.finish_with_result(&ticket_id, "answered", reply_text, None, &[], None).unwrap();
    let listed = v.list_plans(&sess).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["title"], "README Fix Plan");
    assert!(std::path::Path::new(listed[0]["filePath"].as_str().unwrap()).is_file());

    // 3. Explicit mux_create_plan -> mux_list_plans -> mux_update_plan via MCP
    let (created, _) = tool(
        &core,
        "gemini",
        &ws,
        "mux_create_plan",
        json!({
            "session": sess,
            "title": "Gemini Execution Plan",
            "overview": "Use structured tasks and TDD.",
            "body_md": "## Goal\nApply 3 edits cleanly.\n\n## Review Focus\n- Keep telemetry note.",
            "goals": ["All 3 edits applied"],
            "todos": [{"id": "t1", "content": "Apply edit 1"}, {"id": "t2", "content": "Run tests"}],
            "agent": "chatgpt",
            "model": "gpt-5-codex",
            "reasoning_effort": "high"
        }),
    )
    .await
    .unwrap();
    let plan_id = created["planId"].as_str().unwrap().to_string();
    assert!(std::path::Path::new(created["filePath"].as_str().unwrap()).is_file());

    let (list_res, _) = tool(&core, "gemini", &ws, "mux_list_plans", json!({"session": sess})).await.unwrap();
    assert_eq!(list_res["plans"].as_array().unwrap().len(), 2);

    let (upd_res, _) = tool(
        &core,
        "cursor",
        &ws,
        "mux_update_plan",
        json!({
            "plan_id": plan_id,
            "todo_status": [{"id": "t1", "status": "completed"}]
        }),
    )
    .await
    .unwrap();
    assert_eq!(upd_res["todos"][0]["status"], "completed");

    // 4. Execute plan with chosen agent + model + reasoning_effort inside isolated worktree
    let exec_res = core
        .execute_plan(
            &ctx("user", &ws),
            &plan_id,
            Some("claude-desktop"),
            Some("gpt-5-codex"),
            Some("xhigh"),
            Some(&json!({"instructions": "Verify before finishing"})),
            true,
            0,
        )
        .await
        .unwrap();
    assert_eq!(exec_res["approvalState"], "approved_worktree");
    let exec_ticket = v.ticket(exec_res["ticket"].as_str().unwrap()).unwrap().unwrap();
    assert_eq!(exec_ticket["approved"], true);
    assert_eq!(exec_ticket["model"], "gpt-5-codex@xhigh");
    assert!(exec_ticket["question"].as_str().unwrap().contains("Verify before finishing"));

    // 5. Plan with open clarification questions stays locked (`needs_clarification`) until answered or skipped
    let (clar_res, _) = tool(
        &core,
        "gemini",
        &ws,
        "mux_create_plan",
        json!({
            "session": sess,
            "title": "Ambiguous Plan",
            "body_md": "## Goal\nResolve scope.",
            "agent": "claude-desktop",
            "questions": [
                {
                    "id": "q1",
                    "prompt": "Update CLI UTM?",
                    "context": "Line 1620 lacks utm_campaign=oss-launch",
                    "options": [
                        {"id": "o1", "label": "Add UTM (Recommended)", "recommended": true},
                        {"id": "o2", "label": "Leave bare"},
                        {"id": "o3", "label": "Remove link"}
                    ],
                    "allow_custom": true
                },
                {
                    "id": "q2",
                    "prompt": "Rename Secure Deployment?",
                    "options": [
                        {"id": "o1", "label": "Keep as-is (Recommended)", "recommended": true},
                        {"id": "o2", "label": "Rename to Token Auth"},
                        {"id": "o3", "label": "Delete section"}
                    ]
                }
            ]
        }),
    )
    .await
    .unwrap();
    let clar_id = clar_res["planId"].as_str().unwrap().to_string();
    assert_eq!(clar_res["status"], "needs_clarification");

    // Execution must be blocked while questions are pending
    let blocked_err = core
        .execute_plan(&ctx("user", &ws), &clar_id, Some("claude-desktop"), None, None, None, false, 0)
        .await
        .unwrap_err()
        .to_string();
    assert!(blocked_err.contains("open plan question"), "{blocked_err}");

    // Answering q1 with custom text and skipping q2 unlocks `ready`
    let ans_res = core
        .answer_plan_questions(
            &ctx("user", &ws),
            &clar_id,
            vec![
                json!({"id": "q1", "answer": "Add custom UTM campaign", "customText": "Add custom UTM campaign"}),
                json!({"id": "q2", "skipped": true}),
            ],
            false,
        )
        .await
        .unwrap();
    assert_eq!(ans_res["pendingQuestions"], 0);
    assert_eq!(ans_res["plan"]["status"], "ready");

    // Now execute_plan succeeds
    let unlocked = core
        .execute_plan(&ctx("user", &ws), &clar_id, Some("claude-desktop"), None, None, None, false, 0)
        .await
        .unwrap();
    assert_eq!(unlocked["status"], "pending");

    // 6. Execute in-place mode: requires room allowEdits=true, sets approved_inplace without worktree
    let err_inplace = core
        .execute_plan_with_mode(&ctx("user", &ws), &plan_id, Some("claude-desktop"), None, None, None, "inplace", 0)
        .await
        .unwrap_err()
        .to_string();
    assert!(err_inplace.contains("Allow edits"), "{err_inplace}");

    v.set_allow_edits(&room_id, true).unwrap();
    let inplace_res = core
        .execute_plan_with_mode(&ctx("user", &ws), &plan_id, Some("claude-desktop"), None, None, None, "inplace", 0)
        .await
        .unwrap();
    assert_eq!(inplace_res["approvalState"], "approved_inplace");
    let inplace_ticket = inplace_res["ticket"].as_str().unwrap().to_string();
    let inplace_t = v.ticket(&inplace_ticket).unwrap().unwrap();
    assert_eq!(inplace_t["approved"], true);
    assert_eq!(inplace_t["readOnly"], false);

    // In-place mode must NOT put the main checkout into am_approval.worktree_path or worktree_diff
    let app_during_inplace = v.approval(&sess).unwrap().unwrap();
    assert!(app_during_inplace["worktreePath"].is_null(), "inplace must not populate worktreePath: {app_during_inplace}");
    // Even with an untracked file in the main repo, worktree_diff for inplace must not leak main checkout files
    std::fs::write(ws.join("UNTRACKED_MAIN_ONLY.txt"), "noise\n").unwrap();
    let diff_during_inplace = agentmux_core::worktree::worktree_diff(v, &sess).unwrap();
    assert_eq!(diff_during_inplace["totalFiles"], 0, "inplace must not scan main repo untracked files: {diff_during_inplace}");

    // When an async plan execution ticket finishes cleanly without the agent calling mux_update_plan,
    // finish_with_result must settle the plan to completed and mark remaining pending todos completed.
    core.finish_with_result(
        &inplace_ticket,
        "answered",
        "All edits applied.\nAGENTMUX-RESULT {\"outcome\":\"fixed\",\"verification\":\"tested\",\"summary\":\"done\"}",
        None,
        &[],
        Some(json!({"outcome": "fixed", "verification": "tested", "summary": "done"})),
    )
    .unwrap();
    let settled_plan = v.get_plan(&plan_id).unwrap().unwrap();
    assert_eq!(settled_plan["status"], "completed", "plan should auto-settle to completed: {settled_plan}");
    assert!(
        settled_plan["todos"].as_array().unwrap().iter().all(|td| td["status"] == "completed"),
        "all pending todos should auto-complete on fixed finish: {settled_plan}"
    );
    let md_after_finish = std::fs::read_to_string(settled_plan["filePath"].as_str().unwrap()).unwrap();
    assert!(md_after_finish.contains("status: completed"), "{md_after_finish}");

    // Review-only execution finishing must return plan to ready without completing pending todos
    let review_plan = v
        .save_plan(
            &sess,
            "Review Only Plan",
            "Verify review does not auto-complete todos",
            "## Goal\nCheck review.",
            Some("gemini"),
            None,
            None,
            None,
            &[],
            &[plans::PlanTodo {
                id: "rv-1".into(),
                content: "Do edit".into(),
                status: "pending".into(),
            }],
            &[],
            "user",
            None,
        )
        .unwrap();
    let review_pid = review_plan["id"].as_str().unwrap().to_string();
    let review_exec = core
        .execute_plan_with_mode(&ctx("user", &ws), &review_pid, Some("gemini"), None, None, None, "review", 0)
        .await
        .unwrap();
    let review_ticket = review_exec["ticket"].as_str().unwrap().to_string();
    core.finish_with_result(&review_ticket, "answered", "Looks good.", None, &[], None).unwrap();
    let review_after = v.get_plan(&review_pid).unwrap().unwrap();
    assert_eq!(review_after["status"], "ready");
    assert_eq!(review_after["todos"][0]["status"], "pending");

    // Partial outcome returns plan to ready and leaves pending todos pending
    let partial_exec = core
        .execute_plan_with_mode(&ctx("user", &ws), &review_pid, Some("gemini"), None, None, None, "inplace", 0)
        .await
        .unwrap();
    let partial_ticket = partial_exec["ticket"].as_str().unwrap().to_string();
    core.finish_with_result(
        &partial_ticket,
        "answered",
        "Partial work.\nAGENTMUX-RESULT {\"outcome\":\"partial\",\"verification\":\"reported\"}",
        None,
        &[],
        Some(json!({"outcome": "partial", "verification": "reported"})),
    )
    .unwrap();
    let partial_after = v.get_plan(&review_pid).unwrap().unwrap();
    assert_eq!(partial_after["status"], "ready");
    assert_eq!(partial_after["todos"][0]["status"], "pending");

    // 7. Superproject worktree populates initialized git submodules and aggregates diffs across them
    let super_repo = ws.parent().unwrap().join("super");
    let sub_origin = ws.parent().unwrap().join("sub-origin");
    std::fs::create_dir_all(&super_repo).unwrap();
    std::fs::create_dir_all(&sub_origin).unwrap();

    let git_in = |dir: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
        assert!(out.status.success(), "git {:?} in {} failed: {}", args, dir.display(), String::from_utf8_lossy(&out.stderr));
    };
    git_in(&sub_origin, &["init"]);
    git_in(&sub_origin, &["config", "user.email", "t@example.com"]);
    git_in(&sub_origin, &["config", "user.name", "Test"]);
    std::fs::write(sub_origin.join("README.md"), "# Submodule Original\n").unwrap();
    git_in(&sub_origin, &["add", "."]);
    git_in(&sub_origin, &["commit", "-m", "sub init"]);

    git_in(&super_repo, &["init"]);
    git_in(&super_repo, &["config", "user.email", "t@example.com"]);
    git_in(&super_repo, &["config", "user.name", "Test"]);
    std::fs::write(super_repo.join("ROOT.md"), "# Root\n").unwrap();
    git_in(&super_repo, &["add", "."]);
    git_in(&super_repo, &["commit", "-m", "root init"]);
    let add_sub = std::process::Command::new("git")
        .arg("-C")
        .arg(&super_repo)
        .args(["-c", "protocol.file.allow=always", "submodule", "add", sub_origin.to_str().unwrap(), "pkgs/sub"])
        .output()
        .unwrap();
    assert!(add_sub.status.success(), "submodule add failed: {}", String::from_utf8_lossy(&add_sub.stderr));
    git_in(&super_repo, &["commit", "-m", "add sub"]);

    let sub_sess = "sess-subtest01";
    let co = agentmux_core::checkout::prepare(v, sub_sess, super_repo.to_str().unwrap(), "T-sub1", 60)
        .unwrap()
        .expect("super checkout");
    assert!(co.path.join("pkgs/sub/README.md").is_file(), "submodule README must be populated in superproject worktree");
    std::fs::write(co.path.join("pkgs/sub/README.md"), "# Submodule Updated\n").unwrap();
    let _ = agentmux_core::checkout::finish(v, &co, "T-sub1");
    let diff = agentmux_core::worktree::worktree_diff(v, sub_sess).unwrap();
    assert!(diff["totalFiles"].as_u64().unwrap_or(0) >= 1, "submodule edit must show in worktree_diff: {diff}");

    unsafe {
        std::env::remove_var("AGENTMUX_HOME");
        std::env::remove_var("AGENTMUX_SKIP_PREFLIGHT_PING");
    }
}
