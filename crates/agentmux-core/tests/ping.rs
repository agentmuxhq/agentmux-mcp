mod common;

use agentmux_core::providers;
use common::{setup, tool};
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use tokio::sync::Mutex;

static ENV_LOCK: Mutex<()> = Mutex::const_new(());

fn write_exec(path: &std::path::Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[tokio::test]
async fn ping_detects_auth_error_broken_binary_waiting_and_preflight_blocks_send() {
    let _g = ENV_LOCK.lock().await;
    let (core, ws) = setup("ping");
    let home = ws.parent().unwrap().to_path_buf();
    let bin_dir = home.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();

    // Fake claude returning loggedIn: false (subscription removed / expired)
    let fake_claude = bin_dir.join("claude");
    write_exec(
        &fake_claude,
        r#"if [ "$1" = "auth" ] && [ "$2" = "status" ]; then echo '{"loggedIn":false,"authMethod":"none"}'; exit 0; fi; exit 1"#,
    );
    let claude_json = home.join("claude.json");
    std::fs::write(&claude_json, r#"{"mcpServers":{"agentmux":{}}}"#).unwrap();

    // Fake opencode that crashes / exits non-zero (broken binary)
    let fake_opencode = bin_dir.join("opencode");
    write_exec(&fake_opencode, r#"echo "killed" >&2; exit 137"#);
    let opencode_cfg = home.join("opencode.json");
    std::fs::write(&opencode_cfg, r#"{"mcp":{"servers":{"agentmux":{"type":"local","command":["agentmux","mcp","--agent","opencode"]}}}}"#).unwrap();

    // Fake cursor that is healthy
    let fake_cursor = bin_dir.join("cursor-agent");
    write_exec(
        &fake_cursor,
        r#"if [ "$1" = "status" ]; then echo "Logged in as test@example.com"; exit 0; fi; echo "ok""#,
    );

    unsafe {
        std::env::set_var("AGENTMUX_HOME", &home);
        std::env::remove_var("AGENTMUX_SKIP_PREFLIGHT_PING");
        std::env::set_var("AGENTMUX_CLAUDE_JSON", &claude_json);
        std::env::set_var("AGENTMUX_OPENCODE_CONFIG", &opencode_cfg);
        std::env::set_var("AGENTMUX_CURSOR_BIN", &fake_cursor);
        std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin_dir.display()));
    }

    // 1. Claude auth_error
    let h_claude = providers::ping_health(&core.vault, "claude", true).await.unwrap();
    assert_eq!(h_claude.status, "auth_error", "{h_claude:?}");
    assert!(!h_claude.reachable);

    // 2. OpenCode offline (binary exits 137)
    let h_opencode = providers::ping_health(&core.vault, "opencode", true).await.unwrap();
    assert_eq!(h_opencode.status, "offline", "{h_opencode:?}");
    assert!(!h_opencode.reachable);

    // 3. Pre-flight ping blocks mux_ask_peer to offline/auth_error provider before creating any ticket
    let err = tool(
        &core,
        "cursor",
        &ws,
        "mux_ask_peer",
        json!({"to": "claude", "question": "Hello?", "wait_s": 0}),
    )
    .await
    .unwrap_err();
    assert!(err.contains("auth error"), "{err}");
    assert!(core.vault.open_tickets().unwrap().is_empty(), "preflight must not leave a ticket");

    // 4. Grok webhook with unreadable secret fails ping; inbox Grok is inbox_only + reachable
    let h_grok = providers::ping_health(&core.vault, "grok", true).await.unwrap();
    assert_eq!(h_grok.status, "inbox_only", "{h_grok:?}");
    assert!(h_grok.reachable);

    // 5. Healthy provider with open ticket switches status to "waiting" and cancel_ticket clears it
    let room = core.vault.create_room(ws.to_str().unwrap()).unwrap();
    let sess = core.vault.new_session(&room, "Waiting check").unwrap();
    let tid = core.vault.create_ticket(&sess, &room, "user", "cursor", "hold on", 0, None, false).unwrap();

    let h_wait = providers::ping_health(&core.vault, "cursor", true).await.unwrap();
    assert_eq!(h_wait.status, "waiting", "{h_wait:?}");
    assert_eq!(h_wait.open_tickets, 1);
    assert_eq!(h_wait.waiting_ticket.as_deref(), Some(tid.as_str()));

    assert!(core.cancel_ticket(&tid).unwrap());
    let h_after = providers::ping_health(&core.vault, "cursor", false).await.unwrap();
    assert_ne!(h_after.status, "waiting", "{h_after:?}");
    assert_eq!(h_after.open_tickets, 0);

    // 6. mux_ping MCP tool works
    let (mcp_res, _) = tool(&core, "cursor", &ws, "mux_ping", json!({"agent": "claude", "refresh": true}))
        .await
        .unwrap();
    assert_eq!(mcp_res["status"], "auth_error");

    unsafe {
        std::env::remove_var("AGENTMUX_CLAUDE_JSON");
        std::env::remove_var("AGENTMUX_OPENCODE_CONFIG");
        std::env::remove_var("AGENTMUX_CURSOR_BIN");
    }
}
