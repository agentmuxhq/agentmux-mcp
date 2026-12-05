mod common;

use agentmux_core::providers::{self, ApiAuth, ApiProtocol, ApiSpec, WakeRequest};
use agentmux_core::{api_runner, resume};
use common::{ctx, fake_server, setup};
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::sync::Mutex;

static ENV_LOCK: Mutex<()> = Mutex::const_new(());

fn write_exec(path: &std::path::Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn hermes_yaml_install_wake_and_stream_json_resume() {
    let dir = std::env::temp_dir().join(format!("agentmux-hermes-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let cfg = dir.join("config.yaml");
    let auth = dir.join("auth.json");
    let bin = dir.join("hermes");
    write_exec(&bin, "exit 0");
    std::fs::write(
        &cfg,
        "model:\n  default: anthropic/claude-sonnet-4.6\n  provider: nous\nterminal:\n  backend: local\n",
    )
    .unwrap();
    std::fs::write(&auth, r#"{"active_provider":"nous","providers":{"nous":{"access_token":"tok_abc"}}}"#).unwrap();

    unsafe {
        std::env::set_var("AGENTMUX_HERMES_CONFIG", &cfg);
        std::env::set_var("AGENTMUX_HERMES_AUTH", &auth);
        std::env::set_var("AGENTMUX_HERMES_BIN", &bin);
    }

    let p = providers::get("hermes").expect("hermes registered");
    assert!(!p.configured());
    let link = dir.join("agentmux-link");
    p.install(&link).unwrap();
    assert!(p.configured());
    assert!(cfg.with_extension("yaml.agentmux.bak").exists());

    // Sibling YAML keys remain intact
    let saved = std::fs::read_to_string(&cfg).unwrap();
    assert!(saved.contains("terminal:"));
    assert!(saved.contains("mcp_servers:"));
    assert!(saved.contains("--agent"));

    // Read-only wake uses safe,mcp-agentmux without --yolo
    let ro_spec = p
        .wake(&WakeRequest {
            prompt: "inspect repo",
            workspace: "/tmp/ws",
            allow_edits: false,
            model: Some("nousresearch/hermes-4-405b@high"),
            session: "",
            ticket: "t1",
        })
        .unwrap();
    assert!(ro_spec.args.contains(&"safe,mcp-agentmux".to_string()));
    assert!(!ro_spec.args.contains(&"--yolo".to_string()));
    assert!(ro_spec.args.contains(&"-m".to_string()));
    assert!(ro_spec.args.contains(&"nousresearch/hermes-4-405b".to_string()));
    assert!(ro_spec.args.contains(&"--reasoning".to_string()));
    assert!(ro_spec.args.contains(&"high".to_string()));

    // Approved edit wake uses hermes-cli,mcp-agentmux --yolo
    let rw_spec = p
        .wake(&WakeRequest {
            prompt: "fix bug",
            workspace: "/tmp/ws",
            allow_edits: true,
            model: None,
            session: "sess-42",
            ticket: "t2",
        })
        .unwrap();
    assert!(rw_spec.args.contains(&"hermes-cli,mcp-agentmux".to_string()));
    assert!(rw_spec.args.contains(&"--yolo".to_string()));
    assert!(rw_spec.args.contains(&"--resume".to_string()));
    assert!(rw_spec.args.contains(&"sess-42".to_string()));

    // stream-json output parsing
    let stream = concat!(
        r#"{"type":"system","subtype":"init","model":"nousresearch/hermes-4-405b","session_id":"hermes-sid-9"}"#,
        "\n",
        r#"{"type":"text","text":"Hello "}"#,
        "\n",
        r#"{"type":"text","text":"world"}"#,
        "\n",
        r#"{"type":"result","session_id":"hermes-sid-9","exit_code":0,"text":"Hello world","tokens":{"input":120,"output":15,"cache_read":40,"cache_write":0},"duration_ms":340}"#,
        "\n"
    );
    let ((ans, usage), sid) = resume::parse_hermes_json(stream);
    assert_eq!(ans, "Hello world");
    assert_eq!(sid.as_deref(), Some("hermes-sid-9"));
    assert_eq!(usage["input"], 120);
    assert_eq!(usage["output"], 15);
    assert_eq!(usage["cached"], 40);

    // Uninstall removes only mcp_servers.agentmux
    p.uninstall().unwrap();
    assert!(!p.configured());
    let after = std::fs::read_to_string(&cfg).unwrap();
    assert!(after.contains("terminal:"));

    unsafe {
        std::env::remove_var("AGENTMUX_HERMES_CONFIG");
        std::env::remove_var("AGENTMUX_HERMES_AUTH");
        std::env::remove_var("AGENTMUX_HERMES_BIN");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn api_runner_executes_openai_and_anthropic_tool_loops_with_readonly_guard() {
    let (core, ws) = setup("api-runner");
    std::fs::write(ws.join("README.md"), "AgentMux native runner test\n").unwrap();

    // 1. Mock OpenAI Chat server: Turn 1 requests mux_whoami + read_file + checks write_file is absent; Turn 2 returns answer.
    let oai_turn = Arc::new(AtomicUsize::new(0));
    let oai_turn_c = oai_turn.clone();
    let (oai_url, oai_seen) = fake_server(Arc::new(move |_path, body: &Value| {
        let n = oai_turn_c.fetch_add(1, Ordering::SeqCst);
        let tool_names: Vec<String> = body["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| t["function"]["name"].as_str().map(String::from))
            .collect();
        assert!(tool_names.contains(&"mux_whoami".to_string()));
        assert!(tool_names.contains(&"read_file".to_string()));
        assert!(!tool_names.contains(&"write_file".to_string()), "read-only mode must omit write_file");
        assert!(!tool_names.contains(&"run_shell".to_string()), "read-only mode must omit run_shell");

        if n == 0 {
            (
                200,
                json!({
                    "choices": [{
                        "message": {
                            "role": "assistant",
                            "content": null,
                            "tool_calls": [
                                {"id": "c1", "type": "function", "function": {"name": "mux_whoami", "arguments": "{}"}},
                                {"id": "c2", "type": "function", "function": {"name": "read_file", "arguments": "{\"path\":\"README.md\"}"}},
                                {"id": "c3", "type": "function", "function": {"name": "write_file", "arguments": "{\"path\":\"hack.txt\",\"content\":\"no\"}"}}
                            ]
                        }
                    }],
                    "usage": {"prompt_tokens": 50, "completion_tokens": 12}
                }),
            )
        } else {
            (
                200,
                json!({
                    "choices": [{
                        "message": {
                            "role": "assistant",
                            "content": "Verified README and whoami."
                        }
                    }],
                    "usage": {"prompt_tokens": 80, "completion_tokens": 10}
                }),
            )
        }
    }))
    .await;

    let spec_oai = ApiSpec {
        protocol: ApiProtocol::OpenAiChat,
        base_url: oai_url,
        auth: ApiAuth::Bearer("test-key-secret".into()),
        model: "deepseek-chat".into(),
        reasoning_effort: None,
        extra_headers: vec![],
    };
    let c = ctx("deepseek", &ws);
    let (ans, usage) = api_runner::run_api_ticket(
        &core,
        &spec_oai,
        &c,
        ws.to_str().unwrap(),
        "Check whoami and README",
        false,
    )
    .await
    .unwrap();
    assert_eq!(ans, "Verified README and whoami.");
    assert_eq!(usage["input"], 130);
    assert_eq!(usage["output"], 22);
    assert!(!ws.join("hack.txt").exists());

    // Confirm Turn 2 received tool outputs for c1, c2, and read-only refusal for c3
    let log = oai_seen.lock().unwrap();
    assert_eq!(log.len(), 2);
    let msgs = log[1].1["messages"].as_array().unwrap();
    let tool_msgs: Vec<&Value> = msgs.iter().filter(|m| m["role"] == "tool").collect();
    assert_eq!(tool_msgs.len(), 3);
    assert!(tool_msgs[1]["content"].as_str().unwrap().contains("AgentMux native runner test"));
    assert!(tool_msgs[2]["content"].as_str().unwrap().contains("read-only run"));

    // 2. Mock Anthropic Messages server (MiniMax protocol) with allow_edits = true
    let ant_turn = Arc::new(AtomicUsize::new(0));
    let ant_turn_c = ant_turn.clone();
    let (ant_url, _) = fake_server(Arc::new(move |_path, body: &Value| {
        let n = ant_turn_c.fetch_add(1, Ordering::SeqCst);
        let tool_names: Vec<String> = body["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| t["name"].as_str().map(String::from))
            .collect();
        assert!(tool_names.contains(&"write_file".to_string()), "allow_edits=true should include write_file");
        if n == 0 {
            (
                200,
                json!({
                    "content": [{
                        "type": "tool_use",
                        "id": "tu_1",
                        "name": "write_file",
                        "input": {"path": "out.txt", "content": "ok-from-minimax"}
                    }],
                    "usage": {"input_tokens": 30, "output_tokens": 8}
                }),
            )
        } else {
            (
                200,
                json!({
                    "content": [{"type": "text", "text": "Wrote out.txt"}],
                    "usage": {"input_tokens": 40, "output_tokens": 6}
                }),
            )
        }
    }))
    .await;

    let spec_ant = ApiSpec {
        protocol: ApiProtocol::AnthropicMessages,
        base_url: ant_url,
        auth: ApiAuth::Bearer("minimax-secret".into()),
        model: "MiniMax-M2.5".into(),
        reasoning_effort: None,
        extra_headers: vec![],
    };
    let (ans2, usage2) = api_runner::run_api_ticket(
        &core,
        &spec_ant,
        &ctx("minimax", &ws),
        ws.to_str().unwrap(),
        "Write out.txt",
        true,
    )
    .await
    .unwrap();
    assert_eq!(ans2, "Wrote out.txt");
    assert_eq!(usage2["input"], 70);
    assert_eq!(std::fs::read_to_string(ws.join("out.txt")).unwrap(), "ok-from-minimax");
}

#[tokio::test]
async fn all_six_api_providers_ping_and_parse_quotas_without_leaking_secrets() {
    let _g = ENV_LOCK.lock().await;
    let (core, ws) = setup("api-quotas");
    let home = ws.parent().unwrap().to_path_buf();
    let hermes_auth = home.join("hermes-auth.json");
    std::fs::write(
        &hermes_auth,
        r#"{"active_provider":"nous","providers":{"nous":{"access_token":"secret-nous-token-xyz"}}}"#,
    )
    .unwrap();

    let (mock_url, _) = fake_server(Arc::new(move |path, _body| match path {
        "/nous/account" => (
            200,
            json!({
                "account_tier": "pro",
                "user": {"email": "dev@example.com"},
                "subscription": {"current_period_end": "2027-01-01T00:00:00Z"},
                "paid_service_access_info": {"purchased_credits_remaining": 14.25},
                "usage_window": {
                    "gauges": [
                        {"scope": "day", "used_bp": 4200, "resets_at_ms": 1800000000000i64},
                        {"scope": "week", "used_bp": 1500, "resets_at_ms": 1800500000000i64}
                    ]
                }
            }),
        ),
        "/deepseek/balance" => (
            200,
            json!({"is_available": true, "balance_infos": [{"currency": "USD", "total_balance": "18.50"}]}),
        ),
        "/minimax/remains" => (
            200,
            json!({
                "model_remains": [{
                    "model_name": "MiniMax-M2.5",
                    "current_interval_remaining_percent": 75.0,
                    "current_interval_usage_count": 25,
                    "current_interval_total_count": 100,
                    "end_time": 1800000000000i64,
                    "current_weekly_remaining_percent": 90.0,
                    "weekly_end_time": 1800500000000i64
                }]
            }),
        ),
        "/openrouter/credits" => (200, json!({"data": {"total_credits": 25.0, "total_usage": 5.0}})),
        "/openrouter/key" => (
            200,
            json!({"data": {"limit": 10.0, "limit_remaining": 7.5, "usage_daily": 0.4, "is_free_tier": false}}),
        ),
        "/zai/quota" => (
            200,
            json!({
                "data": {
                    "level": "max",
                    "limits": [
                        {"type": "TOKENS_LIMIT", "unit": 3, "number": 5, "percentage": 32.0, "nextResetTime": 1800000000000i64},
                        {"type": "TIME_LIMIT", "unit": 5, "number": 1, "currentValue": 10.0, "usage": 4000.0}
                    ]
                }
            }),
        ),
        "/kimi/usages" => (
            200,
            json!({
                "usage": {"used": 12, "limit": 100, "resetTime": "2026-12-10T00:00:00Z"},
                "limits": [{"detail": {"used": 3, "limit": 50, "resetTime": "2026-12-03T18:00:00Z"}}]
            }),
        ),
        _ => (404, json!({"error": "not found"})),
    }))
    .await;

    unsafe {
        std::env::set_var("AGENTMUX_HERMES_AUTH", &hermes_auth);
        std::env::set_var("AGENTMUX_NOUS_ACCOUNT_URL", format!("{mock_url}/nous/account"));
        std::env::set_var("AGENTMUX_DEEPSEEK_BALANCE_URL", format!("{mock_url}/deepseek/balance"));
        std::env::set_var("DEEPSEEK_API_KEY", "secret-deepseek-xyz");
        std::env::set_var("AGENTMUX_MINIMAX_USAGE_URL", format!("{mock_url}/minimax/remains"));
        std::env::set_var("MINIMAX_API_KEY", "secret-minimax-xyz");
        std::env::set_var("AGENTMUX_OPENROUTER_CREDITS_URL", format!("{mock_url}/openrouter/credits"));
        std::env::set_var("AGENTMUX_OPENROUTER_KEY_URL", format!("{mock_url}/openrouter/key"));
        std::env::set_var("OPENROUTER_API_KEY", "secret-openrouter-xyz");
        std::env::set_var("AGENTMUX_ZAI_QUOTA_URL", format!("{mock_url}/zai/quota"));
        std::env::set_var("ZAI_API_KEY", "secret-zai-xyz");
        std::env::set_var("AGENTMUX_KIMI_USAGE_URL", format!("{mock_url}/kimi/usages"));
        std::env::set_var("KIMI_API_KEY", "secret-kimi-xyz");
    }

    for id in ["nous", "deepseek", "minimax", "openrouter", "zai", "kimi"] {
        let p = providers::get(id).unwrap();
        let health = p.ping(&core.vault, id).await;
        assert_eq!(health.status, "online", "ping failed for {id}: {:?}", health);
        let usage = p.fetch_usage(&core.vault, id).await;
        assert_eq!(usage.status, "ok", "usage failed for {id}: {:?}", usage);
        assert!(!usage.windows.is_empty(), "empty windows for {id}");

        let serialized = serde_json::to_string(&json!({"h": health, "u": usage})).unwrap();
        for secret in [
            "secret-nous-token-xyz",
            "secret-deepseek-xyz",
            "secret-minimax-xyz",
            "secret-openrouter-xyz",
            "secret-zai-xyz",
            "secret-kimi-xyz",
        ] {
            assert!(!serialized.contains(secret), "{id} leaked secret {secret}");
        }
    }

    let nous_u = providers::get("nous").unwrap().fetch_usage(&core.vault, "nous").await;
    assert_eq!(nous_u.windows[0].used_percent, Some(42.0));
    assert_eq!(nous_u.windows[2].used_amount, Some(14.25));

    unsafe {
        for k in [
            "AGENTMUX_HERMES_AUTH",
            "AGENTMUX_NOUS_ACCOUNT_URL",
            "AGENTMUX_DEEPSEEK_BALANCE_URL",
            "DEEPSEEK_API_KEY",
            "AGENTMUX_MINIMAX_USAGE_URL",
            "MINIMAX_API_KEY",
            "AGENTMUX_OPENROUTER_CREDITS_URL",
            "AGENTMUX_OPENROUTER_KEY_URL",
            "OPENROUTER_API_KEY",
            "AGENTMUX_ZAI_QUOTA_URL",
            "ZAI_API_KEY",
            "AGENTMUX_KIMI_USAGE_URL",
            "KIMI_API_KEY",
        ] {
            std::env::remove_var(k);
        }
    }
}
