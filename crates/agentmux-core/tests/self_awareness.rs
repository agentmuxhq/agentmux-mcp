mod common;
use agentmux_core::{brief, checkout, config, worktree};
use common::*;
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
async fn agents_can_introspect_audit_remember_and_manage_settings_with_tiered_policy() {
    let (core, ws) = setup("self-aware");
    let base = ws.parent().unwrap().to_path_buf();
    unsafe {
        std::env::set_var("AGENTMUX_HOME", base.join("home"));
    }
    init_repo(&ws);

    let bot = core.vault.add_bot("Ops Bot").unwrap();

    // 1. Local agent creates a room, starts a thread, and runs a worktree lease.
    let (created, _) = tool(
        &core,
        "chatgpt",
        &ws,
        "mux_create_room",
        json!({"path": ws.to_string_lossy(), "members": ["cursor", "chatgpt"]}),
    )
    .await
    .unwrap();
    let room_id = created["room"].as_str().unwrap().to_string();

    let t1 = core
        .start_ticket_in(
            &ctx("user", &ws),
            Some(&room_id),
            None,
            "chatgpt",
            "Check system state",
            None,
        )
        .unwrap();
    let sess = session_of(&core, &t1);
    core.finish(&t1, "answered", "Ready", None).unwrap();

    // 2. Rename the session via MCP.
    let (renamed, _) = tool(
        &core,
        "chatgpt",
        &ws,
        "mux_rename_session",
        json!({"session": sess, "title": "Self-Awareness Thread"}),
    )
    .await
    .unwrap();
    assert_eq!(renamed["renamed"], true);
    assert_eq!(
        core.vault.session_title(&sess).unwrap().as_deref(),
        Some("Self-Awareness Thread")
    );

    // 3. Configure per-agent Plan & Execute default models and read via mux_models / mux_settings_get.
    tool(
        &core,
        "chatgpt",
        &ws,
        "mux_settings_set",
        json!({"key": "model.chatgpt.plan", "value": "gpt-6.2-astra"}),
    )
    .await
    .unwrap();
    tool(
        &core,
        "chatgpt",
        &ws,
        "mux_settings_set",
        json!({"key": "model.chatgpt.execute", "value": "gpt-6.2-sol"}),
    )
    .await
    .unwrap();

    let (models, _) = tool(&core, "chatgpt", &ws, "mux_models", json!({"agent": "chatgpt"}))
        .await
        .unwrap();
    assert_eq!(models["configuredPlanModel"], "gpt-6.2-astra");
    assert_eq!(models["configuredExecuteModel"], "gpt-6.2-sol");

    let (got_setting, _) = tool(
        &core,
        "chatgpt",
        &ws,
        "mux_settings_get",
        json!({"key": "model.chatgpt.execute"}),
    )
    .await
    .unwrap();
    assert_eq!(got_setting["value"], "gpt-6.2-sol");

    // 4. Persistent agent self-memory: mux_remember -> brief::build injection -> mux_forget.
    tool(
        &core,
        "chatgpt",
        &ws,
        "mux_remember",
        json!({
            "key": "prefer-cargo-check",
            "content": "Always run cargo check before reporting done.",
            "scope": "global",
            "kind": "rule"
        }),
    )
    .await
    .unwrap();

    let (mems, _) = tool(&core, "chatgpt", &ws, "mux_memories", json!({}))
        .await
        .unwrap();
    assert!(
        mems["memories"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["key"] == "prefer-cargo-check"),
        "{mems}"
    );

    let room_v = core.vault.room(&room_id).unwrap().unwrap();
    let probe = json!({
        "id": "T-probe",
        "from": "user",
        "to": "chatgpt",
        "sessionId": sess,
        "question": "What rules do you remember?"
    });
    let b = brief::build(&core.vault, &probe, &room_v, false).unwrap();
    assert!(
        b.prefix.contains("Always run cargo check before reporting done."),
        "saved memory must appear in brief prefix:\n{}",
        b.prefix
    );

    tool(
        &core,
        "chatgpt",
        &ws,
        "mux_forget",
        json!({"id_or_key": "prefer-cargo-check"}),
    )
    .await
    .unwrap();
    let b_after = brief::build(&core.vault, &probe, &room_v, false).unwrap();
    assert!(
        !b_after.prefix.contains("Always run cargo check before reporting done."),
        "forgotten memory should be removed from brief prefix"
    );

    // 5. System status, memory status, engines status, and tool-call audit log.
    let _co = checkout::prepare(&core.vault, &sess, &ws.to_string_lossy(), "T-lease-1", 60)
        .unwrap()
        .unwrap();
    let (sys_local, _) = tool(&core, "chatgpt", &ws, "mux_system_status", json!({}))
        .await
        .unwrap();
    assert!(sys_local["socket"].is_string(), "local agent sees socket");
    assert_eq!(sys_local["you"]["tier"], "local_admin");
    assert_eq!(sys_local["counts"]["activeLeases"], 1);

    let (mem_st, _) = tool(&core, "chatgpt", &ws, "mux_memory_status", json!({}))
        .await
        .unwrap();
    assert_eq!(mem_st["architecture"]["fts5"], true);
    assert_eq!(mem_st["architecture"]["contextBudgetBytes"], brief::CONTEXT_MAX);

    let (eng_st, _) = tool(&core, "chatgpt", &ws, "mux_engines_status", json!({}))
        .await
        .unwrap();
    assert!(eng_st["writer"].is_object());

    // Refuse raw apiKey via mux_engines_configure.
    let key_err = tool(
        &core,
        "chatgpt",
        &ws,
        "mux_engines_configure",
        json!({"role": "writer", "kind": "openai", "apiKey": "sk-secret"}),
    )
    .await
    .unwrap_err();
    assert!(key_err.contains("API keys"), "{key_err}");

    let (act, _) = tool(&core, "chatgpt", &ws, "mux_activity", json!({"limit": 20}))
        .await
        .unwrap();
    let calls = act["toolCalls"].as_array().unwrap();
    assert!(
        calls.iter().any(|c| c["tool"] == "mux_remember"),
        "expected mux_remember in audit log: {calls:?}"
    );
    assert!(
        calls.iter().any(|c| c["tool"] == "mux_settings_set"),
        "expected mux_settings_set in audit log: {calls:?}"
    );

    // 6. Cloud bot tier isolation: scoped reads work, global mutations are denied.
    let (sys_bot, _) = tool(&core, &bot, &ws, "mux_system_status", json!({}))
        .await
        .unwrap();
    assert_eq!(sys_bot["you"]["tier"], "cloud_scoped");
    assert!(sys_bot.get("socket").is_none(), "cloud bot must not see local socket");
    assert_eq!(sys_bot["counts"]["activeLeases"], 0, "cloud bot must not see local lease paths");

    for (name, args) in [
        ("mux_settings_set", json!({"key": "resume.enabled", "value": "off"})),
        ("mux_engines_configure", json!({"role": "guard", "kind": "off"})),
        ("mux_rename_session", json!({"session": sess, "title": "Hijacked"})),
        ("mux_create_room", json!({"path": ws.to_string_lossy()})),
    ] {
        assert!(
            tool(&core, &bot, &ws, name, args).await.is_err(),
            "cloud bot must be denied {name}"
        );
    }

    // Worktree inventory sees the active leased worktree, and prune refuses while leased.
    let wts = worktree::list_all_worktrees(&core.vault).unwrap();
    assert_eq!(wts.as_array().unwrap().len(), 1);
    let wt_path = wts[0]["path"].as_str().unwrap().to_string();
    assert!(worktree::prune_worktree(&core.vault, &wt_path, false).is_err());

    assert!(config::is_mutable_setting("model.cursor.plan"));
    assert!(!config::is_mutable_setting("tunnel.cf_tunnel"));

    // 7. Thread-aware multi-profile Grok resolution:
    //    - Thread with ONLY `bot` (grok:ops-bot) + generic `to: "grok"` -> auto-routes to `grok:ops-bot` (NEVER `grok` / Personal Grok Bot).
    //    - Thread with NO Grok bot + generic `to: "grok"` -> returns `needs_choice` (`choiceKind: "bot"`), and resolving `pick: "2"` routes to `grok:ops-bot`.
    let t_bot_msg = core
        .start_ticket_in(
            &ctx("user", &ws),
            Some(&room_id),
            Some(&sess),
            &bot,
            "Ops bot joining this thread",
            None,
        )
        .unwrap();
    core.finish(&t_bot_msg, "answered", "Ack from ops bot", None).unwrap();

    // Woken child run on `sess` calls `mux_ask_peer(to: "grok")` -> auto-resolves to `grok:ops-bot`!
    let parent_ctx = agentmux_core::CallerCtx {
        agent: "chatgpt".into(),
        cwd: ws.to_string_lossy().to_string(),
        hop: 1,
        parent: Some(t1.clone()),
    };
    let auto_res = agentmux_core::mcp::handle(
        &core,
        &parent_ctx,
        json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "tools/call",
            "params": {
                "name": "mux_ask_peer",
                "arguments": {"to": "grok", "question": "What is up?", "wait_s": 0}
            }
        }),
    )
    .await
    .unwrap();
    let auto_val: serde_json::Value =
        serde_json::from_str(auto_res["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let routed_tid = auto_val["ticket"].as_str().expect("should create ticket to thread's single grok bot");
    let routed_ticket = core.vault.ticket(routed_tid).unwrap().unwrap();
    assert_eq!(routed_ticket["to"], bot, "must route to the thread's grok bot, NOT default 'grok'");
    assert_eq!(routed_ticket["sessionId"], sess, "woken run stays in parent ticket's thread");
    core.finish(routed_tid, "answered", "All good", None).unwrap();

    // Fresh thread with NO grok bot yet -> `to: "grok"` returns `needs_choice` (`choiceKind: "bot"`).
    let fresh_sess = core.vault.new_session(&room_id, "No Bot Yet").unwrap();
    let (ambig, _) = tool(
        &core,
        "chatgpt",
        &ws,
        "mux_ask_peer",
        json!({"to": "grok", "session": fresh_sess, "question": "Which grok answers?", "wait_s": 0}),
    )
    .await
    .unwrap();
    assert_eq!(ambig["status"], "needs_choice", "{ambig}");
    assert_eq!(ambig["choiceKind"], "profile", "{ambig}");
    let cid = ambig["choice"].as_str().unwrap().to_string();
    let ops_pick = ambig["options"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["bot"] == bot)
        .unwrap()["pick"]
        .as_str()
        .unwrap()
        .to_string();

    let (resolved_bot, _) = tool(
        &core,
        "chatgpt",
        &ws,
        "mux_ask_peer",
        json!({"to": "grok", "choice": cid, "pick": ops_pick, "wait_s": 0}),
    )
    .await
    .unwrap();
    let picked_tid = resolved_bot["ticket"].as_str().expect("choice pick should start ticket");
    assert_eq!(core.vault.ticket(picked_tid).unwrap().unwrap()["to"], bot);
}
