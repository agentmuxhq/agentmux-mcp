mod common;
use agentmux_core::{auth, providers, resume};
use common::*;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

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
async fn multi_profile_connection_methods_generic_routing_and_oauth_pkce() {
    let (core, ws) = setup("profiles-oauth");
    let base = ws.parent().unwrap().to_path_buf();
    let home = base.join("home");
    let secrets_file = base.join("secrets.json");
    unsafe {
        std::env::set_var("AGENTMUX_HOME", &home);
        std::env::set_var("AGENTMUX_SECRETS_FILE", &secrets_file);
    }
    init_repo(&ws);

    // 1. Default shared CLI mode disables multi-profile by default and refuses adding a second shared `cli` profile.
    assert_eq!(providers::family_connection_method(&core.vault, "claude"), "cli");
    assert!(!providers::supports_multi_profile(&core.vault, "claude"));
    assert!(core.vault.add_profile("claude", "Work", Some("cli")).is_err());

    // Grok supports multi-profile out of the box via webhook.
    assert!(providers::supports_multi_profile(&core.vault, "grok"));

    // 2. Enable multi-profile on Claude even while primary stays on `cli` -> extra profiles use `oauth` or `isolated_cli`!
    providers::set_family_multi_profile(&core.vault, "claude", true).unwrap();
    assert!(providers::supports_multi_profile(&core.vault, "claude"));
    let claude_work = core.vault.add_profile("claude", "Work", Some("oauth")).unwrap();
    assert_eq!(claude_work, "claude:work");

    // Adding a ChatGPT profile without explicit method while primary is `cli` automatically picks `isolated_cli`.
    providers::set_family_multi_profile(&core.vault, "chatgpt", true).unwrap();
    let codex_iso = core.vault.add_profile("chatgpt", "Personal", None).unwrap();
    assert_eq!(codex_iso, "chatgpt:personal");
    let penv_iso = auth::profile_env(&core.vault, &codex_iso);
    let codex_home = penv_iso
        .iter()
        .find(|(k, _)| k == "CODEX_HOME")
        .map(|(_, v)| v.clone())
        .expect("isolated CODEX_HOME injected");
    assert!(Path::new(&codex_home).is_dir());

    // Claude Desktop (only single-app `inbox` supported) cannot enable multi-profile.
    assert!(providers::set_family_multi_profile(&core.vault, "claude-desktop", true).is_err());

    // 3. Generic family disambiguation (same engine for `claude` as `grok`):
    unsafe { std::env::set_var("AGENTMUX_SKIP_PREFLIGHT_PING", "1") };
    let (room_res, _) = tool(&core, "cursor", &ws, "mux_use_room", json!({"name": "ProfilesRoom"}))
        .await
        .unwrap();
    let room_id = room_res["room"].as_str().unwrap().to_string();

    let sess_only_work = core.vault.new_session(&room_id, "Work Only").unwrap();
    let t_cw = core
        .start_ticket_in(&ctx("user", &ws), Some(&room_id), Some(&sess_only_work), &claude_work, "Start work thread", None)
        .unwrap();
    core.finish(&t_cw, "answered", "Work ready", None).unwrap();

    // Asking generic `to: "claude"` inside `sess_only_work` auto-routes to `claude:work`!
    let (auto_res, _) = tool(
        &core,
        "cursor",
        &ws,
        "mux_ask_peer",
        json!({"to": "claude", "session": sess_only_work, "question": "Continue work", "wait_s": 0}),
    )
    .await
    .unwrap();
    let auto_tid = auto_res["ticket"].as_str().expect("should auto-route to claude:work");
    assert_eq!(core.vault.ticket(auto_tid).unwrap().unwrap()["to"], "claude:work");
    core.finish(auto_tid, "answered", "Done", None).unwrap();

    // Fresh thread with NO Claude profile -> `to: "claude"` returns `needs_choice` (`choiceKind: "profile"`).
    let sess_empty = core.vault.new_session(&room_id, "Ambiguous Claude").unwrap();
    let (ambig, _) = tool(
        &core,
        "cursor",
        &ws,
        "mux_ask_peer",
        json!({"to": "claude", "session": sess_empty, "question": "Which claude?", "wait_s": 0}),
    )
    .await
    .unwrap();
    assert_eq!(ambig["status"], "needs_choice", "{ambig}");
    assert_eq!(ambig["choiceKind"], "profile", "{ambig}");
    assert_eq!(ambig["family"], "claude", "{ambig}");
    let cid = ambig["choice"].as_str().unwrap().to_string();
    let work_pick = ambig["options"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["profile"] == "claude:work")
        .unwrap()["pick"]
        .as_str()
        .unwrap()
        .to_string();
    let (picked, _) = tool(
        &core,
        "cursor",
        &ws,
        "mux_ask_peer",
        json!({"to": "claude", "choice": cid, "pick": work_pick, "wait_s": 0}),
    )
    .await
    .unwrap();
    assert_eq!(
        core.vault.ticket(picked["ticket"].as_str().unwrap()).unwrap().unwrap()["to"],
        "claude:work"
    );

    // 4. End-to-end Loopback OAuth 2.0 PKCE flow against a local mock token endpoint:
    let (mock_url, seen_reqs) = fake_server(std::sync::Arc::new(|path, body| {
        if path == "/token" {
            return (
                200,
                json!({
                    "access_token": "oauth_tok_pkce_12345",
                    "refresh_token": "oauth_ref_67890",
                    "expires_in": 3600,
                    "email": "work@example.com"
                }),
            );
        }
        (404, json!({"error": path, "body": body}))
    }))
    .await;

    auth::configure_oauth_client(
        &core.vault,
        "claude",
        Some(&format!("{mock_url}/authorize")),
        Some(&format!("{mock_url}/token")),
        "client-agentmux-test",
        Some("user:inference"),
    )
    .unwrap();

    let pkce = auth::start_pkce_flow(&core, &claude_work, false).await.unwrap();
    let auth_url = pkce["authorizeUrl"].as_str().unwrap().to_string();
    let state = pkce["state"].as_str().unwrap().to_string();
    let redirect_uri = pkce["redirectUri"].as_str().unwrap().to_string();
    assert!(auth_url.contains("code_challenge_method=S256"), "{auth_url}");

    // Simulate browser completing consent and hitting AgentMux's loopback callback.
    let cb = format!("{redirect_uri}?code=auth_code_abc&state={state}");
    let resp = reqwest::get(&cb).await.unwrap();
    assert_eq!(resp.status(), 200);

    // Wait briefly for background token exchange -> Keychain save.
    let mut authed = false;
    for _ in 0..30 {
        let st = auth::auth_status(&core.vault, &claude_work).unwrap();
        if st["authenticated"] == true {
            assert_eq!(st["accountLabel"], "work@example.com");
            // Never expose raw token in auth_status.
            assert!(!st.to_string().contains("oauth_tok_pkce_12345"));
            authed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(authed, "OAuth PKCE flow did not complete token exchange");
    assert!(!seen_reqs.lock().unwrap().is_empty());

    // Verify profile_env injects OAuth token into woken child environment for `claude:work`.
    let penv_oauth = auth::profile_env(&core.vault, &claude_work);
    assert!(
        penv_oauth.iter().any(|(k, v)| k == "ANTHROPIC_AUTH_TOKEN" && v == "oauth_tok_pkce_12345"),
        "{penv_oauth:?}"
    );

    // Verify resume::supports & resume::spec work for `<family>:<slug>` profiles.
    assert!(resume::supports("claude:work"));
    assert!(resume::supports("chatgpt:personal"));
    let fake_codex = base.join("codex");
    std::fs::write(&fake_codex, "#!/bin/sh\necho ok\n").unwrap();
    std::fs::set_permissions(&fake_codex, std::fs::Permissions::from_mode(0o755)).unwrap();
    unsafe {
        std::env::set_var("AGENTMUX_CODEX_BIN", &fake_codex);
    }
    let link = resume::Link {
        agent: codex_iso.clone(),
        native_id: "codex-thread-99".into(),
        cwd: ws.to_string_lossy().into(),
        last_seen: agentmux_core::vault::now(),
    };
    let spec = resume::spec(&link, "hello", false, None).expect("resume spec for chatgpt:personal");
    assert!(spec.args.iter().any(|a| a == "codex-thread-99"), "{:?}", spec.args);

    // Removing isolated profile cleans up provider + profile_dir + OAuth token.
    core.vault.remove_profile(&claude_work).unwrap();
    assert!(!core.vault.is_agent(&claude_work));
    core.vault.remove_profile(&codex_iso).unwrap();
    assert!(!Path::new(&codex_home).exists());
}
