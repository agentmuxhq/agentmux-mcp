mod common;

use agentmux_core::{bots, harness, secrets};
use common::{ctx, fake_server, setup};
use serde_json::json;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio::sync::Mutex;

static BOT_ENV_LOCK: Mutex<()> = Mutex::const_new(());

#[tokio::test]
async fn bots_seeding_guardrails_memory_cap_hermes_isolation_and_failover() {
    let _g = BOT_ENV_LOCK.lock().await;
    let (core, ws) = setup("bots-harnesses");
    let root = ws.parent().unwrap().to_path_buf();
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    unsafe {
        std::env::set_var("AGENTMUX_HOME", &home);
        std::env::set_var("AGENTMUX_SKIP_PREFLIGHT_PING", "1");
    }

    let v = &core.vault;

    // 1. Default bots auto-seeded without duplicates across repeated calls
    v.seed_default_bots().unwrap();
    let initial_bots = v.list_bots().unwrap();
    assert!(initial_bots.iter().any(|b| b.id == "cursor" && b.is_default));
    assert!(initial_bots.iter().any(|b| b.id == "gemini" && b.is_default));
    assert!(initial_bots.iter().any(|b| b.id == "grok" && b.is_default && !b.can_edit));
    let count_before = initial_bots.len();
    v.seed_default_bots().unwrap();
    assert_eq!(v.list_bots().unwrap().len(), count_before);

    // Deleting an unused default-seeded Bot (e.g. deepseek) removes it permanently and never resurrects on re-seed,
    // while keeping the underlying provider intact for fallback chains.
    assert!(v.delete_bot("zai").unwrap());
    v.seed_default_bots().unwrap();
    assert!(!v.list_bots().unwrap().iter().any(|b| b.id == "zai"));
    assert!(v.providers().unwrap().iter().any(|p| p["id"] == "zai"));

    // 2. Two bots sharing primary_provider="cursor" keep separate files, guardrails, and native thread links
    let dev_bot = v
        .create_bot(&json!({
            "name": "Cursor Developer",
            "role": "coder",
            "harness": "native",
            "primaryProvider": "cursor",
            "primaryModel": "sonnet-4",
            "canEdit": true,
            "allowedPaths": ["src/", "README.md"],
            "deniedCommands": ["rm -rf"],
            "dos": ["Run cargo test before replying"],
            "donts": ["Never touch .env"],
            "memoryCharLimit": 240,
        }))
        .unwrap();
    assert_eq!(dev_bot.id, "bot:cursor-developer");
    assert!(dev_bot.can_edit);

    let rev_bot = v
        .create_bot(&json!({
            "name": "Cursor Reviewer",
            "role": "reviewer",
            "harness": "native",
            "primaryProvider": "cursor",
            "primaryModel": "gpt-5",
            "fallbacks": [{"providerId": "chatgpt", "model": "o3", "reasoningEffort": "high"}],
            "auxiliaryProvider": "deepseek",
            "auxiliaryModel": "deepseek-chat",
            "donts": ["Do not modify any file"],
        }))
        .unwrap();
    assert_eq!(rev_bot.id, "bot:cursor-reviewer");
    assert!(!rev_bot.can_edit, "reviewer role must default can_edit=false");

    // Separate native thread links for the two Cursor bots in the same workspace/session
    let room_id = v.ensure_room_only(ws.to_str().unwrap(), "main").unwrap();
    v.set_allow_edits(&room_id, true).unwrap();
    let sess = v.new_session(&room_id, "Bot Mode Thread").unwrap();
    v.link_native(&dev_bot.id, "chat-dev-1", &ws.to_string_lossy(), &sess).unwrap();
    v.link_native(&rev_bot.id, "chat-rev-1", &ws.to_string_lossy(), &sess).unwrap();
    assert_eq!(v.native_for(&dev_bot.id, &sess).unwrap().unwrap().native_id, "chat-dev-1");
    assert_eq!(v.native_for(&rev_bot.id, &sess).unwrap().unwrap().native_id, "chat-rev-1");

    // Guardrail path & command checks
    assert!(bots::check_allowed_path(&dev_bot, &ws.to_string_lossy(), "src/main.rs").is_ok());
    assert!(bots::check_allowed_path(&dev_bot, &ws.to_string_lossy(), "secrets/.env").is_err());
    assert!(bots::check_denied_command(&dev_bot, "rm -rf /tmp/foo").is_err());
    assert!(bots::check_denied_command(&dev_bot, "cargo test").is_ok());

    // Mechanical lock: executing a plan in worktree/inplace mode with a read-only Reviewer Bot must fail
    let plan = v
        .save_plan(
            &sess,
            "Review Test Plan",
            "Check RO bot lock",
            "## Goal\nVerify RO lock.",
            Some(&rev_bot.id),
            None,
            None,
            None,
            &[],
            &[],
            &[],
            "user",
            None,
        )
        .unwrap();
    let ro_err = core
        .execute_plan_with_mode(
            &ctx("user", &ws),
            plan["id"].as_str().unwrap(),
            Some(&rev_bot.id),
            None,
            None,
            None,
            "worktree",
            0,
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(ro_err.contains("read-only"), "expected read-only rejection, got: {ro_err}");

    // 3. Capped MEMORY.md enforcement + SQLite sync + local auxiliary compaction
    let over = "x".repeat(300);
    let cap_err = bots::mutate_bot_memory(v, &dev_bot, "append", Some(&over), None)
        .unwrap_err()
        .to_string();
    assert!(cap_err.contains("exceeds"), "expected char-cap error, got: {cap_err}");

    let mem1 = bots::mutate_bot_memory(v, &dev_bot, "append", Some("Use strict type checks."), None).unwrap();
    assert_eq!(mem1["chars"].as_u64().unwrap() > 0, true);
    let synced = v.list_agent_memory(Some(&dev_bot.id), Some("global"), None).unwrap();
    assert!(!synced.is_empty(), "MEMORY.md must sync to am_agent_memory");

    let compressed = harness::compress_bot_memory(v, &dev_bot).await.unwrap();
    assert_eq!(compressed["compressed"], true);
    assert!(compressed["chars"].as_u64().unwrap() <= 240);

    // 4. HermesHarness writes isolated HERMES_HOME config.yaml with fallback_providers + auxiliary + mcp_servers
    let hermes_bot = v
        .create_bot(&json!({
            "name": "Hermes Ops",
            "role": "researcher",
            "harness": "hermes",
            "primaryProvider": "nous",
            "primaryModel": "Hermes-4-70B",
            "fallbacks": [{"providerId": "openrouter", "model": "anthropic/claude-sonnet-4"}],
            "auxiliaryProvider": "deepseek",
            "auxiliaryModel": "deepseek-chat",
        }))
        .unwrap();
    let h_home = harness::HermesHarness::sync_bot_home(v, &hermes_bot, None, None).unwrap();
    assert!(h_home.starts_with(home.join("bots")));
    let cfg_text = std::fs::read_to_string(h_home.join("config.yaml")).unwrap();
    assert!(cfg_text.contains("Hermes-4-70B"), "config.yaml:\n{cfg_text}");
    assert!(cfg_text.contains("fallback_providers"), "config.yaml:\n{cfg_text}");
    assert!(cfg_text.contains("anthropic/claude-sonnet-4"), "config.yaml:\n{cfg_text}");
    assert!(cfg_text.contains("deepseek-chat"), "config.yaml:\n{cfg_text}");
    assert!(cfg_text.contains(&hermes_bot.id), "MCP agent id in config.yaml:\n{cfg_text}");
    assert!(h_home.join("memories/MEMORY.md").is_file());

    // 5. Auto-failover chain: primary HTTP 429 rate-limit -> automatic failover to secondary API provider with fallbackMeta
    let primary_hits = Arc::new(AtomicUsize::new(0));
    let ph2 = primary_hits.clone();
    let (primary_url, _) = fake_server(Arc::new(move |_path, _body| {
        ph2.fetch_add(1, Ordering::SeqCst);
        (429, json!({"error": {"message": "Rate limit exceeded (429)"}}))
    }))
    .await;
    let fallback_hits = Arc::new(AtomicUsize::new(0));
    let fh2 = fallback_hits.clone();
    let (fallback_url, _) = fake_server(Arc::new(move |_path, _body| {
        fh2.fetch_add(1, Ordering::SeqCst);
        (
            200,
            json!({
                "choices": [{"message": {"role": "assistant", "content": "Reviewed cleanly via fallback.\nAGENTMUX-RESULT {\"outcome\":\"passed\",\"verification\":\"reported\",\"summary\":\"reviewed\"}"}}],
                "usage": {"prompt_tokens": 10, "completion_tokens": 5}
            }),
        )
    }))
    .await;

    secrets::set("api-key:deepseek", "sk-primary-test").unwrap();
    secrets::set("api-key:openrouter", "sk-fallback-test").unwrap();
    v.set_setting("provider.deepseek.base_url", &primary_url).unwrap();
    v.set_setting("provider.openrouter.base_url", &fallback_url).unwrap();

    let failover_bot = v
        .create_bot(&json!({
            "name": "Failover Bot",
            "role": "reviewer",
            "harness": "native",
            "primaryProvider": "deepseek",
            "primaryModel": "deepseek-chat",
            "fallbacks": [{"providerId": "openrouter", "model": "openai/gpt-5"}],
            "canEdit": false,
        }))
        .unwrap();

    let ticket = core
        .start_ticket_in(
            &ctx("user", &ws),
            Some(&room_id),
            Some(&sess),
            &failover_bot.id,
            "Check this module",
            None,
        )
        .unwrap();
    let done = core.wait_ticket(&ticket, 20).await.unwrap();
    assert_eq!(done["status"], "answered", "ticket failed instead of failing over: {done}");
    assert_eq!(primary_hits.load(Ordering::SeqCst), 1);
    assert_eq!(fallback_hits.load(Ordering::SeqCst), 1);

    let msgs = v.messages(&sess).unwrap();
    let reply = msgs.iter().rev().find(|m| m["ticketId"] == ticket && m["type"] == "a2a_reply").unwrap();
    assert_eq!(reply["fallbackMeta"]["fallbackFrom"], "deepseek");
    assert_eq!(reply["fallbackMeta"]["usedProvider"], "openrouter");
    assert_eq!(reply["fallbackMeta"]["usedModel"], "openai/gpt-5");

    // 6. Gemini models expose native reasoningLevels, strip @effort on wake, and write system thinking overrides
    let gem_models = agentmux_core::providers::list_models("gemini");
    let pro_25 = gem_models["models"].as_array().unwrap().iter().find(|m| m["id"] == "gemini-2.5-pro").unwrap();
    assert!(
        pro_25["reasoningLevels"].as_array().unwrap().iter().any(|l| l["id"] == "high"),
        "gemini-2.5-pro must expose reasoningLevels: {pro_25}"
    );
    let p3 = agentmux_core::providers::gemini::write_thinking_system_settings(Some("gemini-4-hydrogen"), "low", "t-gem3").unwrap();
    let v3: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p3).unwrap()).unwrap();
    assert_eq!(
        v3["modelConfigs"]["customOverrides"][0]["modelConfig"]["generateContentConfig"]["thinkingConfig"]["thinkingLevel"],
        "LOW"
    );
    let p25 = agentmux_core::providers::gemini::write_thinking_system_settings(Some("gemini-2.5-pro"), "high", "t-gem25").unwrap();
    let v25: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p25).unwrap()).unwrap();
    assert_eq!(
        v25["modelConfigs"]["customOverrides"][0]["modelConfig"]["generateContentConfig"]["thinkingConfig"]["thinkingBudget"],
        24576
    );
    assert_eq!(
        agentmux_core::providers::gemini::split_model_thinking("gemini-3.8-flash@medium"),
        ("gemini-3.8-flash", Some("medium"))
    );
    if let Some(gem_prov) = agentmux_core::providers::get("gemini") {
        if let Some(spec) = gem_prov.wake(&agentmux_core::providers::WakeRequest {
            prompt: "hi",
            workspace: &ws.to_string_lossy(),
            allow_edits: false,
            ticket: "T-g1",
            session: "sess-g1",
            model: Some("gemini-2.5-pro@low"),
        }) {
            assert!(spec.args.iter().any(|a| a == "gemini-2.5-pro"));
            assert!(!spec.args.iter().any(|a| a.contains("@low")));
        }
    }

    let _ = secrets::delete("api-key:deepseek");
    let _ = secrets::delete("api-key:openrouter");
    unsafe {
        std::env::remove_var("AGENTMUX_HOME");
        std::env::remove_var("AGENTMUX_SKIP_PREFLIGHT_PING");
    }
}
