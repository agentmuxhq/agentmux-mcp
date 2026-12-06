use agentmux_core::gateway::{build_router, Gateway};
use agentmux_core::routines::{
    enqueue_occurrence, on_ticket_finished, recover_interrupted_runs, DispatchOutcome,
    MAX_CHAIN_HOPS,
};
use agentmux_core::vault::Vault;
use agentmux_core::Core;
use axum::http::StatusCode;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::net::TcpListener;

async fn spawn_server(g: Arc<Gateway>) -> String {
    let app = build_router(g);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn routine_restart_recovery_webhook_dedup_and_chain_hop_guard() {
    let dir = std::env::temp_dir().join(format!("meshbot-routines-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    unsafe {
        std::env::set_var("AGENTMUX_HOME", dir.join("home"));
        std::env::set_var("AGENTMUX_SECRETS_FILE", dir.join("secrets.json"));
    }

    let vault = Arc::new(Vault::open_at(&dir.join("vault.db"), &dir.join("threads")).unwrap());
    let core = Core::with_vault(vault);
    let gw = Gateway::new(core.clone());

    let ws = dir.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let room_id = core.vault.ensure_room_only(&ws.to_string_lossy(), "main").unwrap();
    let bot_id = core.vault.add_bot("NightlyWorker").unwrap();
    let bot_tok = gw.token(&bot_id).unwrap();
    let owner_tok = gw.owner_token().unwrap();

    // 1. Create a webhook routine
    let wh_rtn = core
        .vault
        .create_routine(&json!({
            "name": "PR Webhook",
            "botId": bot_id,
            "roomId": room_id,
            "triggerKind": "webhook",
            "promptTemplate": "Inspect incoming PR payload."
        }))
        .unwrap();
    let wh_secret = wh_rtn.webhook_secret.clone().expect("webhook_secret generated");

    let base = spawn_server(gw.clone()).await;
    let client = reqwest::Client::new();

    // Owner token and Bot token MUST BE REJECTED on /webhooks/routine/:id
    let r = client
        .post(format!("{base}/webhooks/routine/{}", wh_rtn.id))
        .bearer_auth(&owner_tok)
        .body("{\"pr\":42}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    let r = client
        .post(format!("{base}/webhooks/routine/{}", wh_rtn.id))
        .bearer_auth(&bot_tok)
        .body("{\"pr\":42}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // Valid webhook secret starts 1 durable occurrence (202 Accepted)
    let r = client
        .post(format!("{base}/webhooks/routine/{}", wh_rtn.id))
        .header("X-MeshBot-Secret", &wh_secret)
        .body("{\"pr\":42}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::ACCEPTED);
    let first: Value = r.json().await.unwrap();
    let ticket_id = first["ticketId"].as_str().unwrap().to_string();

    // Duplicate webhook payload returns 200 deduped and does NOT spawn a second ticket
    let r2 = client
        .post(format!("{base}/webhooks/routine/{}", wh_rtn.id))
        .header("X-MeshBot-Secret", &wh_secret)
        .body("{\"pr\":42}")
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    let second: Value = r2.json().await.unwrap();
    assert_eq!(second["deduped"], true);

    // 2. Simulate daemon restart after ticket finished in DB while am_routine_run was still 'running'
    core.vault
        .answer_ticket_with_result(&ticket_id, "answered", "PR looks good", None)
        .unwrap();
    let reconciled = recover_interrupted_runs(&core).unwrap();
    assert_eq!(reconciled, 1);
    let runs = core.vault.list_routine_runs(Some(&wh_rtn.id), 10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, "completed");

    // 3. Test hop limit (MAX_CHAIN_HOPS = 3)
    let over_limit = enqueue_occurrence(
        &core,
        &wh_rtn,
        "chain:overlimit",
        "event",
        None,
        MAX_CHAIN_HOPS + 1,
    )
    .unwrap();
    assert_eq!(
        over_limit,
        DispatchOutcome::ChainLimitReached {
            hop: MAX_CHAIN_HOPS + 1
        }
    );

    // 4. Test event-triggered routine on ticket finish
    let ev_rtn = core
        .vault
        .create_routine(&json!({
            "name": "Post-Fix Audit",
            "botId": bot_id,
            "roomId": room_id,
            "triggerKind": "event",
            "eventFilter": {"sourceBot": bot_id, "outcome": "fixed"},
            "promptTemplate": "Audit the fix."
        }))
        .unwrap();
    on_ticket_finished(&core, &ticket_id, "fixed", &bot_id);
    let ev_runs = core.vault.list_routine_runs(Some(&ev_rtn.id), 10).unwrap();
    assert_eq!(ev_runs.len(), 1);
    assert_eq!(ev_runs[0].chain_hop, 1);
}
