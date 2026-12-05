mod common;
use common::*;
use agentmux_core::{brief, router};
use serde_json::json;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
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
}

fn init_repo(dir: &Path) {
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "user.name", "Test"]);
    std::fs::write(dir.join("README.md"), "hello\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", "init"]);
}

#[tokio::test]
async fn thread_facts_and_brief_stay_within_4kb_budget() {
    let (core, ws) = setup("mem-brief");
    let base = ws.parent().unwrap().to_path_buf();
    unsafe {
        std::env::set_var("AGENTMUX_HOME", base.join("home"));
    }
    init_repo(&ws);
    let bot = core.vault.add_bot("Grok").unwrap();
    core.vault.set_can_ask(&bot, true).unwrap();

    let (room_res, _) = tool(&core, "claude", &ws, "mux_use_room", json!({"name": "MemoryTest"}))
        .await
        .unwrap();
    let room_id = room_res["room"].as_str().unwrap().to_string();

    // Create a read-only ticket from Grok -> Cursor in this room.
    let ticket1 = core
        .start_ticket_in(
            &ctx(&bot, &ws),
            Some(&room_id),
            None,
            "cursor",
            "Draft a plan to compact thread facts.",
            None,
        )
        .unwrap();
    let sess = session_of(&core, &ticket1);

    // Answer plan turn -> extracts a `plan` fact with gitHead.
    core.finish(&ticket1, "answered", "1. Add am_thread_fact\n2. Cap brief at 4KB", None)
        .unwrap();

    let facts_after_plan = core.vault.thread_facts(&sess, 10).unwrap();
    assert!(
        facts_after_plan.iter().any(|f| f["kind"] == "plan"),
        "expected plan fact, got {facts_after_plan:?}"
    );
    assert!(
        facts_after_plan[0]["gitHead"].as_str().is_some_and(|s| !s.is_empty()),
        "expected gitHead on fact"
    );

    // Link a native Cursor session id to this thread.
    core.vault
        .link_native("cursor", "chat-native-999", &ws.to_string_lossy(), &sess)
        .unwrap();

    // Approve execution in worktree (creates worktree, records `decision` fact, dispatches ticket2).
    // Note: without a live cursor-agent binary in PATH, dispatch fails in the background unless
    // we test `approve_thread` with wait_s=0 and finish ticket2 directly via `finish_with_result`.
    let app = core
        .approve_thread(
            &ctx("user", &ws),
            &sess,
            "approve",
            Some("Implement am_thread_fact and run tests"),
            true,
            None,
            0,
        )
        .await
        .unwrap();
    let ticket2 = app["ticket"].as_str().unwrap().to_string();

    core.finish_with_result(
        &ticket2,
        "answered",
        "Done and tested.",
        None,
        &[],
        Some(json!({
            "outcome": "fixed",
            "verification": "tested",
            "summary": "Implemented am_thread_fact and 4KB brief cap.",
            "evidence": {
                "commands": ["cargo test"],
                "passed": ["cargo test"],
                "files_changed": ["src/vault.rs", "src/brief.rs"]
            }
        })),
    )
    .unwrap();

    let facts = core.vault.thread_facts(&sess, 10).unwrap();
    assert!(facts.iter().any(|f| f["kind"] == "decision"), "{facts:?}");
    assert!(facts.iter().any(|f| f["kind"] == "result"), "{facts:?}");
    assert!(facts.iter().any(|f| f["kind"] == "artifact"), "{facts:?}");

    // Flood thread with 10 huge messages to verify CONTEXT_MAX (4KB) cap is strictly enforced.
    for i in 0..10 {
        core.vault
            .add_message(
                &sess,
                &room_id,
                "claude",
                Some("cursor"),
                "a2a_request",
                &format!("Msg {i}: {}", "x".repeat(600)),
                None,
                None,
            )
            .unwrap();
    }

    let room_v = core.vault.room(&room_id).unwrap().unwrap();
    let probe_ticket = json!({
        "id": "T-probe",
        "to": "cursor",
        "from": "claude",
        "sessionId": sess,
        "question": "Verify final brief budget"
    });
    let b = brief::build(&core.vault, &probe_ticket, &room_v, false).unwrap();
    let full = b.text();
    let marker = "## Question from @claude";
    let idx = full.find(marker).unwrap();
    assert!(
        idx <= brief::CONTEXT_MAX + 4,
        "context before question ({idx} bytes) exceeded CONTEXT_MAX ({})",
        brief::CONTEXT_MAX
    );
    assert!(
        full.contains("native=cursor:chat-native-999"),
        "expected native session in brief:\n{full}"
    );
    assert!(
        full.contains("[artifact]") || full.contains("[result]") || full.contains("[decision]"),
        "expected extracted facts in brief:\n{full}"
    );

    // mux_brief should surface facts, approval, and nativeSessions.
    let (mb, _) = tool(&core, "claude", &ws, "mux_brief", json!({"session": sess}))
        .await
        .unwrap();
    assert!(!mb["facts"].as_array().unwrap().is_empty(), "{mb}");
    assert!(!mb["nativeSessions"].as_array().unwrap().is_empty(), "{mb}");
    assert!(mb["approval"].is_object(), "{mb}");
}

#[tokio::test]
async fn learned_routing_rule_promotes_after_three_consistent_decisions() {
    let (core, ws) = setup("learned-route");
    init_repo(&ws);

    let (room_res, _) = tool(&core, "claude", &ws, "mux_use_room", json!({"name": "RouteTest"}))
        .await
        .unwrap();
    let room_id = room_res["room"].as_str().unwrap().to_string();

    // Create two distinct sessions without "webhook" in their titles/topics.
    let s1 = core.vault.new_session(&room_id, "Auth & Login").unwrap();
    core.vault.set_session_topic_if_unnamed(&s1, "auth").unwrap();
    let s2 = core.vault.new_session(&room_id, "Billing & Stripe").unwrap();
    core.vault.set_session_topic_if_unnamed(&s2, "billing").unwrap();
    core.vault
        .add_message(&s1, &room_id, "claude", Some("cursor"), "a2a_request", "Login flow", None, None)
        .unwrap();
    core.vault
        .add_message(&s2, &room_id, "claude", Some("cursor"), "a2a_request", "Stripe invoices", None, None)
        .unwrap();

    // Before any choices: routing "webhook retries" must ask (no topic match and no learned rule).
    let r0 = router::route(&core.vault, "claude", &room_id, "webhook retries", "Where do retries go?")
        .await
        .unwrap();
    assert!(
        matches!(r0, router::Route::Ask { .. }),
        "expected Ask before 3 decisions, got {r0:?}"
    );

    // Simulate 3 consistent user choices pointing "webhook retries" to s2.
    for i in 0..3 {
        let p_id = core
            .vault
            .pending_create(
                "claude",
                &room_id,
                &json!({"topic": "webhook retries", "question": format!("Retry Q{i}")}),
                &json!([{"session": s1}, {"session": s2}]),
                None,
            )
            .unwrap();
        core.vault
            .record_decision(
                "claude",
                Some(&room_id),
                Some(&s2),
                "continue",
                "choice",
                &json!({"choice": p_id, "pick": "2", "topic": "webhook retries"}),
                5,
                None,
                Some(&p_id),
            )
            .unwrap();
    }

    // 4th time: learned rule promotes s2 automatically!
    let r4 = router::route(&core.vault, "claude", &room_id, "webhook retries", "Retry Q4")
        .await
        .unwrap();
    match r4 {
        router::Route::Use { session, method, .. } => {
            assert_eq!(session, s2);
            assert_eq!(method, "learned_rule");
        }
        other => panic!("expected learned_rule Route::Use, got {other:?}"),
    }

    // Contradiction check: 2 for s1 + 1 for s2 on topic "payment hooks" must NOT auto-route.
    for (idx, chosen) in [&s1, &s1, &s2].iter().enumerate() {
        core.vault
            .record_decision(
                "claude",
                Some(&room_id),
                Some(chosen),
                "continue",
                "choice",
                &json!({"pick": idx.to_string(), "topic": "payment hooks"}),
                5,
                None,
                None,
            )
            .unwrap();
    }
    let rc = router::route(&core.vault, "claude", &room_id, "payment hooks", "Hooks question")
        .await
        .unwrap();
    assert!(
        matches!(rc, router::Route::Ask { .. }),
        "contradictory decisions must still Ask, got {rc:?}"
    );
}
