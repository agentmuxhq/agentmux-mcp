mod common;

use agentmux_core::providers;
use axum::{routing::{get, post}, Json, Router};
use common::{setup, tool};
use serde_json::{json, Value};
use std::sync::{atomic::{AtomicUsize, Ordering}, Arc};
use tokio::sync::Mutex;

static ENV_LOCK: Mutex<()> = Mutex::const_new(());

async fn spawn_mock(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn claude_oauth_usage_parses_windows_cache_and_never_leaks_secret() {
    let _g = ENV_LOCK.lock().await;
    let (core, ws) = setup("usage-claude");
    let home = ws.parent().unwrap().to_path_buf();
    let cred_path = home.join("claude-creds.json");
    let secret = "sk-ant-oat01-super-secret-token-never-leak";
    std::fs::write(
        &cred_path,
        json!({"claudeAiOauth": {"accessToken": secret, "subscriptionType": "max_5x"}}).to_string(),
    )
    .unwrap();

    let hits = Arc::new(AtomicUsize::new(0));
    let hits_c = hits.clone();
    let base = spawn_mock(Router::new().route(
        "/api/oauth/usage",
        get(move || {
            let n = hits_c.fetch_add(1, Ordering::SeqCst) + 1;
            async move {
                Json(json!({
                    "five_hour": { "utilization": 42.5, "resets_at": "2099-01-01T05:00:00Z" },
                    "seven_day": { "utilization": 18.0, "resets_at": Value::Null },
                    "limits": [
                        { "window": "weekly_scoped", "utilization": 71.0, "resets_at": "2099-01-05T00:00:00Z", "scope": { "model": { "display_name": "Opus" } } }
                    ],
                    "extra_usage": { "is_enabled": true, "used_credits": 1250.0, "monthly_limit": 5000.0, "utilization": 25.0 },
                    "call": n
                }))
            }
        }),
    ))
    .await;

    unsafe {
        std::env::set_var("AGENTMUX_HOME", &home);
        std::env::set_var("AGENTMUX_SKIP_KEYCHAIN", "1");
        std::env::set_var("AGENTMUX_CLAUDE_CREDENTIALS", &cred_path);
        std::env::set_var("AGENTMUX_CLAUDE_USAGE_URL", format!("{base}/api/oauth/usage"));
    }

    // Seed local am_run telemetry for claude.
    let room = core.vault.create_room(ws.to_str().unwrap()).unwrap();
    let sess = core.vault.new_session(&room, "Usage test").unwrap();
    let t = core.vault.create_ticket(&sess, &room, "cursor", "claude", "check", 0, None, false).unwrap();
    let r = core.vault.record_run(&t, "claude", "fresh", None, "").unwrap();
    core.vault
        .end_run(r, true, &json!({"input": 1200, "cached": 800, "output": 300, "sessionCostUsd": 0.045}))
        .unwrap();

    let u1 = providers::get_usage(&core.vault, "claude", false).await.unwrap();
    assert_eq!(u1.status, "ok");
    assert_eq!(u1.source, "api");
    assert_eq!(u1.plan_type.as_deref(), Some("max_5x"));
    assert_eq!(u1.windows.len(), 4);
    assert_eq!(u1.windows[0].period, "5h");
    assert_eq!(u1.windows[0].used_percent, Some(42.5));
    assert_eq!(u1.windows[1].period, "weekly");
    assert_eq!(u1.windows[2].scope.as_deref(), Some("Opus"));
    assert_eq!(u1.windows[3].used_amount, Some(12.5));
    assert_eq!(u1.windows[3].limit_amount, Some(50.0));
    assert_eq!(u1.local.runs_today, 1);
    assert_eq!(u1.local.input_tokens, 1200);
    assert_eq!(u1.local.cached_tokens, 800);
    assert_eq!(u1.local.output_tokens, 300);
    assert!((u1.local.total_cost_usd - 0.045).abs() < 1e-6);

    // Zero-leak assertion on serialized usage & SQLite cache.
    let serialized = serde_json::to_string(&u1).unwrap();
    assert!(!serialized.contains(secret), "token leaked into ProviderUsage");
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // Within 60s TTL, second call uses SQLite cache (still 1 HTTP hit).
    let u2 = providers::get_usage(&core.vault, "claude", false).await.unwrap();
    assert_eq!(u2.windows.len(), 4);
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // refresh = true bypasses cache (2 HTTP hits).
    let _u3 = providers::get_usage(&core.vault, "claude", true).await.unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 2);

    // If endpoint becomes unreachable, refresh falls back to stale cache instead of dropping windows.
    unsafe {
        std::env::set_var("AGENTMUX_CLAUDE_USAGE_URL", "http://127.0.0.1:1/unreachable");
    }
    let u4 = providers::get_usage(&core.vault, "claude", true).await.unwrap();
    assert_eq!(u4.status, "stale");
    assert_eq!(u4.windows.len(), 4);

    unsafe {
        std::env::remove_var("AGENTMUX_CLAUDE_CREDENTIALS");
        std::env::remove_var("AGENTMUX_CLAUDE_USAGE_URL");
        std::env::remove_var("AGENTMUX_SKIP_KEYCHAIN");
    }
}

#[tokio::test]
async fn codex_wham_and_session_jsonl_fallback() {
    let _g = ENV_LOCK.lock().await;
    let (core, ws) = setup("usage-codex");
    let home = ws.parent().unwrap().to_path_buf();
    let codex_home = home.join("codex-home");
    std::fs::create_dir_all(codex_home.join("sessions/2026/12/02")).unwrap();
    let secret = "eyJ.codex.secret.jwt";
    std::fs::write(
        codex_home.join("auth.json"),
        json!({"tokens": {"access_token": secret, "account_id": "acct_123"}}).to_string(),
    )
    .unwrap();

    let base = spawn_mock(Router::new().route(
        "/wham/usage",
        get(|| async {
            Json(json!({
                "plan_type": "plus",
                "rate_limit": {
                    "primary_window": { "used_percent": 31, "limit_window_seconds": 18000, "reset_at": 1796250000 },
                    "secondary_window": { "used_percent": 64, "limit_window_seconds": 604800, "reset_at": 1796700000 }
                },
                "credits": { "has_credits": true, "balance": "14.50" }
            }))
        }),
    ))
    .await;

    unsafe {
        std::env::set_var("AGENTMUX_HOME", &home);
        std::env::set_var("CODEX_HOME", &codex_home);
        std::env::set_var("AGENTMUX_CODEX_AUTH", codex_home.join("auth.json"));
        std::env::set_var("AGENTMUX_CODEX_USAGE_URL", format!("{base}/wham/usage"));
    }

    let u = providers::get_usage(&core.vault, "chatgpt", true).await.unwrap();
    assert_eq!(u.status, "ok");
    assert_eq!(u.source, "api");
    assert_eq!(u.plan_type.as_deref(), Some("plus"));
    assert_eq!(u.windows.len(), 3);
    assert_eq!(u.windows[0].period, "5h");
    assert_eq!(u.windows[0].used_percent, Some(31.0));
    assert_eq!(u.windows[1].period, "weekly");
    assert_eq!(u.windows[1].used_percent, Some(64.0));
    assert_eq!(u.windows[2].used_amount, Some(14.5));
    assert!(!serde_json::to_string(&u).unwrap().contains(secret));

    // Session JSONL fallback when wham HTTP fails (fresh vault with no prior cache).
    let (core2, _) = setup("usage-codex-fallback");
    std::fs::write(
        codex_home.join("sessions/2026/12/02/rollout.jsonl"),
        format!("{}\n", json!({
            "type": "event_msg",
            "payload": {
                "type": "token_count",
                "rate_limits": {
                    "plan_type": "pro",
                    "primary": { "used_percent": 12.0, "limit_window_seconds": 18000, "reset_at": 1796250000 },
                    "secondary": { "used_percent": 40.0, "limit_window_seconds": 604800, "reset_at": 1796700000 }
                }
            }
        })),
    )
    .unwrap();
    unsafe {
        std::env::set_var("AGENTMUX_CODEX_USAGE_URL", "http://127.0.0.1:1/down");
    }
    let fallback = providers::get_usage(&core2.vault, "chatgpt", true).await.unwrap();
    assert_eq!(fallback.status, "ok");
    assert_eq!(fallback.source, "cli");
    assert_eq!(fallback.plan_type.as_deref(), Some("pro"));
    assert_eq!(fallback.windows[0].used_percent, Some(12.0));

    unsafe {
        std::env::remove_var("CODEX_HOME");
        std::env::remove_var("AGENTMUX_CODEX_AUTH");
        std::env::remove_var("AGENTMUX_CODEX_USAGE_URL");
    }
}

#[tokio::test]
async fn cursor_vscdb_and_usage_endpoints() {
    let _g = ENV_LOCK.lock().await;
    let (core, ws) = setup("usage-cursor");
    let home = ws.parent().unwrap().to_path_buf();
    let vscdb = home.join("state.vscdb");
    let secret = "cursor-secret-jwt-value";
    {
        let c = rusqlite::Connection::open(&vscdb).unwrap();
        c.execute("CREATE TABLE ItemTable(key TEXT PRIMARY KEY, value TEXT)", []).unwrap();
        c.execute("INSERT INTO ItemTable(key, value) VALUES('cursorAuth/accessToken', ?1)", [secret]).unwrap();
        c.execute("INSERT INTO ItemTable(key, value) VALUES('cursorAuth/stripeMembershipType', 'pro')", []).unwrap();
    }

    let base = spawn_mock(
        Router::new()
            .route(
                "/rpc/GetCurrentPeriodUsage",
                post(|| async {
                    Json(json!({
                        "billingCycleEnd": 1798761600000_i64,
                        "planUsage": { "includedSpend": 1250, "limit": 2000, "totalPercentUsed": 62.5, "autoPercentUsed": 45.0, "apiPercentUsed": 78.0 },
                        "spendLimitUsage": { "individualUsed": 350, "individualLimit": 5000 }
                    }))
                }),
            )
            .route(
                "/api/usage-summary",
                get(|| async {
                    Json(json!({
                        "membershipType": "ultra",
                        "billingCycleEnd": "2099-02-01T00:00:00Z",
                        "individualUsage": {
                            "plan": { "used": 4000, "limit": 20000, "totalPercentUsed": 20.0 },
                            "onDemand": { "enabled": true, "used": 500, "limit": 10000 }
                        }
                    }))
                }),
            ),
    )
    .await;

    unsafe {
        std::env::set_var("AGENTMUX_HOME", &home);
        std::env::set_var("AGENTMUX_CURSOR_AUTH", home.join("missing-auth.json"));
        std::env::set_var("AGENTMUX_CURSOR_VSCDB", &vscdb);
        std::env::set_var("AGENTMUX_CURSOR_USAGE_URL", format!("{base}/rpc/GetCurrentPeriodUsage"));
    }

    let u = providers::get_usage(&core.vault, "cursor", true).await.unwrap();
    assert_eq!(u.status, "ok");
    assert_eq!(u.plan_type.as_deref(), Some("pro"));
    assert_eq!(u.windows.len(), 4);
    assert_eq!(u.windows[0].used_amount, Some(12.5));
    assert_eq!(u.windows[0].limit_amount, Some(20.0));
    assert_eq!(u.windows[3].id, "on_demand");
    assert_eq!(u.windows[3].used_amount, Some(3.5));
    assert!(!serde_json::to_string(&u).unwrap().contains(secret));

    unsafe {
        std::env::set_var("AGENTMUX_CURSOR_USAGE_URL", format!("{base}/api/usage-summary"));
    }
    let u2 = providers::get_usage(&core.vault, "cursor", true).await.unwrap();
    assert_eq!(u2.plan_type.as_deref(), Some("ultra"));
    assert_eq!(u2.windows[0].used_amount, Some(40.0));
    assert_eq!(u2.windows[0].limit_amount, Some(200.0));
    assert_eq!(u2.windows[1].used_amount, Some(5.0));

    unsafe {
        std::env::remove_var("AGENTMUX_CURSOR_AUTH");
        std::env::remove_var("AGENTMUX_CURSOR_VSCDB");
        std::env::remove_var("AGENTMUX_CURSOR_USAGE_URL");
    }
}

#[tokio::test]
async fn gemini_quota_and_grok_mcp_usage() {
    let _g = ENV_LOCK.lock().await;
    let (core, ws) = setup("usage-gemini-grok");
    let home = ws.parent().unwrap().to_path_buf();
    let oauth_path = home.join("oauth_creds.json");
    let secret = "ya29.gemini-secret-token";
    std::fs::write(&oauth_path, json!({"access_token": secret}).to_string()).unwrap();

    let base = spawn_mock(
        Router::new()
            .route(
                "/v1internal:loadCodeAssist",
                post(|| async { Json(json!({"cloudaicompanionProject": "proj-1", "currentTier": {"id": "standard-tier"}})) }),
            )
            .route(
                "/v1internal:retrieveUserQuota",
                post(|| async {
                    Json(json!({
                        "buckets": [
                            { "modelId": "gemini-2.5-pro", "remainingFraction": 0.72, "resetTime": "2099-01-01T00:00:00Z" }
                        ]
                    }))
                }),
            ),
    )
    .await;

    unsafe {
        std::env::set_var("AGENTMUX_HOME", &home);
        std::env::set_var("AGENTMUX_GEMINI_SETTINGS", home.join("gemini-settings.json"));
        std::env::set_var("AGENTMUX_GEMINI_OAUTH", &oauth_path);
        std::env::set_var("AGENTMUX_GEMINI_LOAD_URL", format!("{base}/v1internal:loadCodeAssist"));
        std::env::set_var("AGENTMUX_GEMINI_QUOTA_URL", format!("{base}/v1internal:retrieveUserQuota"));
    }

    let g = providers::get_usage(&core.vault, "gemini", true).await.unwrap();
    assert_eq!(g.status, "ok");
    assert_eq!(g.plan_type.as_deref(), Some("standard-tier"));
    assert_eq!(g.windows.len(), 1);
    assert!((g.windows[0].used_percent.unwrap() - 28.0).abs() < 0.01);
    assert!(!serde_json::to_string(&g).unwrap().contains(secret));

    // Gemini API-key mode yields honest unsupported note.
    std::fs::write(
        home.join("gemini-settings.json"),
        json!({"security": {"auth": {"selectedType": "gemini-api-key"}}}).to_string(),
    )
    .unwrap();
    let g_api = providers::get_usage(&core.vault, "gemini", true).await.unwrap();
    assert_eq!(g_api.status, "unsupported");
    assert!(g_api.note.as_deref().unwrap().contains("API key"));

    // Grok Bot MCP mux_usage call works and returns hourly ask budget.
    let room = core.vault.create_room(ws.to_str().unwrap()).unwrap();
    let sess = core.vault.new_session(&room, "Grok budget").unwrap();
    let _ = core.vault.create_ticket(&sess, &room, "grok", "cursor", "hello", 0, None, false).unwrap();

    let (res, _) = tool(&core, "cursor", &ws, "mux_usage", json!({"agent": "grok", "refresh": true})).await.unwrap();
    assert_eq!(res["agent"], "grok");
    assert_eq!(res["status"], "ok");
    assert_eq!(res["windows"][0]["usedAmount"], 1.0);
    assert_eq!(res["windows"][0]["limitAmount"], 30.0);

    unsafe {
        std::env::remove_var("AGENTMUX_GEMINI_SETTINGS");
        std::env::remove_var("AGENTMUX_GEMINI_OAUTH");
        std::env::remove_var("AGENTMUX_GEMINI_LOAD_URL");
        std::env::remove_var("AGENTMUX_GEMINI_QUOTA_URL");
    }
}
