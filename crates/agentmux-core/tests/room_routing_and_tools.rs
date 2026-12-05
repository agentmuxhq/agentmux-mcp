mod common;

use agentmux_core::config;
use common::{setup, tool};
use serde_json::json;
use tokio::sync::Mutex;

static ENV_LOCK: Mutex<()> = Mutex::const_new(());

#[tokio::test]
async fn cloud_bot_project_task_routes_into_apito_product_room_not_inbox() {
    let _g = ENV_LOCK.lock().await;
    let (core, ws) = setup("cloud-bot-apito-room");
    let v = &core.vault;
    let home = config::home();

    // Create a fake monorepo folder with .git so extract_repo_path accepts it cleanly
    let fake_mono = ws.parent().unwrap().join("monorepo");
    std::fs::create_dir_all(fake_mono.join(".git")).unwrap();

    let bot = v.add_bot("Senior Developer Bot").unwrap();
    unsafe {
        std::env::set_var("AGENTMUX_SKIP_PREFLIGHT_PING", "1");
    }

    // Exact real-world prompt pattern from Senior Developer Bot screenshot
    let q = format!(
        "PLAN ONLY. Do NOT edit any files. Read and propose a concrete plan.\n\
         Repo: {}. Plan file: .cursor/plans/seo_oss_launch_github_readme_2026-11-25.plan.md.\n\
         Scope: sections 3a, 3c, 8c and 8d ONLY (the open-source GitHub README; due today, Dec 4).\n\
         Add GitHub UTMs on apito.io links with utm_campaign=oss-launch.",
        fake_mono.display()
    );
    let (r, _) = tool(
        &core,
        &bot,
        &home,
        "mux_ask_peer",
        json!({
            "to": "claude-desktop",
            "topic": "oss readme launch edits",
            "question": q,
            "new_session": true,
            "wait_s": 0
        }),
    )
    .await
    .unwrap();

    let tid = r["ticket"].as_str().unwrap().to_string();
    let t = v.ticket(&tid).unwrap().unwrap();
    let room_id = t["roomId"].as_str().unwrap().to_string();
    let room = v.room(&room_id).unwrap().unwrap();

    assert_ne!(room["title"], "Inbox", "project task must never dump into Inbox");
    assert_ne!(room["title"], "monorepo", "must use canonical product name, not generic monorepo");
    assert_eq!(room["title"], "Apito");
    assert_eq!(
        std::fs::canonicalize(room["workspacePath"].as_str().unwrap()).unwrap(),
        std::fs::canonicalize(&fake_mono).unwrap()
    );
    assert_eq!(room["allowEdits"], false, "workspace must remain allow_edits=0 for cloud bot tasks");
    assert_eq!(t["readOnly"], true, "ticket descending from cloud bot stays strictly read-only");

    // A second cloud-bot ask on Suchok (different product sharing the same monorepo) creates Suchok room, not Inbox
    let (r2, _) = tool(
        &core,
        &bot,
        &home,
        "mux_ask_peer",
        json!({
            "to": "claude-desktop",
            "topic": "ledger pagination",
            "question": format!("Repo: {}. Fix suchok.store ledger pagination bug.", fake_mono.display()),
            "new_session": true,
            "wait_s": 0
        }),
    )
    .await
    .unwrap();
    let t2 = v.ticket(r2["ticket"].as_str().unwrap()).unwrap().unwrap();
    let room2 = v.room(t2["roomId"].as_str().unwrap()).unwrap().unwrap();
    assert_eq!(room2["title"], "Suchok");

    unsafe {
        std::env::remove_var("AGENTMUX_SKIP_PREFLIGHT_PING");
    }
}

#[tokio::test]
async fn mcp_room_tools_support_local_management_and_scoped_remote_rename() {
    let _g = ENV_LOCK.lock().await;
    let (core, ws) = setup("mcp-room-tools");
    let v = &core.vault;
    let home = config::home();

    // Create a local project room using standards-based naming + workspace path
    let (created, _) = tool(
        &core,
        "cursor",
        &ws,
        "mux_create_room",
        json!({"name": "Protiva App", "path": ws.to_str().unwrap()}),
    )
    .await
    .unwrap();
    let protiva_id = created["room"].as_str().unwrap().to_string();
    assert_eq!(created["title"], "Protiva App");

    // Local LLM can rename a room by name or id
    let (ren, _) = tool(
        &core,
        "cursor",
        &ws,
        "mux_rename_room",
        json!({"room": "Protiva App", "title": "Protiva"}),
    )
    .await
    .unwrap();
    assert_eq!(ren["title"], "Protiva");

    // Local LLM can move a thread stuck in Inbox into Protiva, and merge an extra room
    let inbox_id = v.create_room("Inbox").unwrap();
    let stuck_sess = v.new_session(&inbox_id, "protiva-bug").unwrap();
    v.add_message(&stuck_sess, &inbox_id, "user", Some("cursor"), "user", "Check protiva bug", None, None)
        .unwrap();

    let (moved, _) = tool(
        &core,
        "cursor",
        &ws,
        "mux_move_session",
        json!({"session": stuck_sess, "into_room": "Protiva"}),
    )
    .await
    .unwrap();
    assert_eq!(moved["intoRoom"], protiva_id);
    assert_eq!(v.session_room(&stuck_sess).unwrap().as_deref(), Some(protiva_id.as_str()));

    // Create a temp room and merge it into Protiva via mux_merge_rooms
    let (extra, _) = tool(&core, "cursor", &ws, "mux_create_room", json!({"name": "Protiva Temp"})).await.unwrap();
    let extra_id = extra["room"].as_str().unwrap().to_string();
    let (merged, _) = tool(
        &core,
        "cursor",
        &ws,
        "mux_merge_rooms",
        json!({"from": "Protiva Temp", "into": "Protiva"}),
    )
    .await
    .unwrap();
    assert_eq!(merged["merged"], true);
    assert!(v.room(&extra_id).unwrap().is_none());

    // Cannot rename or merge away Inbox
    let inbox_ren_err = tool(&core, "cursor", &ws, "mux_rename_room", json!({"room": "Inbox", "title": "Other"})).await.unwrap_err();
    assert!(inbox_ren_err.contains("Inbox"));
    let inbox_merge_err = tool(&core, "cursor", &ws, "mux_merge_rooms", json!({"from": "Inbox", "into": "Protiva"})).await.unwrap_err();
    assert!(inbox_merge_err.contains("Inbox"));

    // Scoped remote bot permissions:
    let bot = v.add_bot("Co-founder").unwrap();
    let bot_room = v.create_room("Founder Notes").unwrap();
    let bot_sess = v.new_session(&bot_room, "daily check").unwrap();
    v.add_member(&bot_room, &bot).unwrap();
    v.create_ticket(&bot_sess, &bot_room, &bot, "claude-desktop", "Check daily tasks", 1, None, true).unwrap();
    v.add_message(&bot_sess, &bot_room, &bot, Some("claude-desktop"), "ask", "Check daily tasks", None, None).unwrap();

    // Allowed: remote bot renames its own created room & thread
    let (bot_ren, _) = tool(&core, &bot, &home, "mux_rename_room", json!({"room": "Founder Notes", "title": "Founder Ops"})).await.unwrap();
    assert_eq!(bot_ren["title"], "Founder Ops");
    let (bot_sren, _) = tool(&core, &bot, &home, "mux_rename_session", json!({"session": bot_sess, "title": "Daily Ops Check"})).await.unwrap();
    assert_eq!(bot_sren["title"], "Daily Ops Check");

    // Denied: remote bot cannot rename Protiva (foreign room), cannot rename Inbox, cannot move/merge
    let foreign_err = tool(&core, &bot, &home, "mux_rename_room", json!({"room": "Protiva", "title": "Hijacked"})).await.unwrap_err();
    assert!(foreign_err.contains("created/own"));
    let move_err = tool(&core, &bot, &home, "mux_move_session", json!({"session": bot_sess, "into_room": "Protiva"})).await.unwrap_err();
    assert!(move_err.contains("remote bots cannot"));
    let merge_err = tool(&core, &bot, &home, "mux_merge_rooms", json!({"from": "Founder Ops", "into": "Protiva"})).await.unwrap_err();
    assert!(merge_err.contains("remote bots cannot"));
}
