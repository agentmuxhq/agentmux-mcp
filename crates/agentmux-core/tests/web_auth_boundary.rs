use agentmux_core::gateway::{build_router, Gateway};
use agentmux_core::vault::Vault;
use agentmux_core::Core;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::net::TcpListener;

async fn spawn_test_server(g: Arc<Gateway>) -> String {
    let app = build_router(g);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn three_way_credential_boundary_separates_owner_bot_and_invalid_tokens() {
    let dir = std::env::temp_dir().join(format!("meshbot-auth-boundary-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    unsafe {
        std::env::set_var("AGENTMUX_HOME", dir.join("home"));
        std::env::set_var("AGENTMUX_SECRETS_FILE", dir.join("secrets.json"));
        std::env::set_var("MESHBOT_WEB", "1");
    }

    let vault = Arc::new(Vault::open_at(&dir.join("vault.db"), &dir.join("threads")).unwrap());
    let core = Core::with_vault(vault);
    let gw = Gateway::new(core.clone());

    let owner_tok = gw.owner_token().unwrap();
    assert!(owner_tok.starts_with("mb_own_"));

    let bot_id = core.vault.add_bot("CloudTester").unwrap();
    let bot_tok = gw.token(&bot_id).unwrap();

    let base = spawn_test_server(gw.clone()).await;
    let client = reqwest::Client::new();

    // 1. Unauthenticated /api/rpc and /api/events reject with 401
    let r = client
        .post(format!("{base}/api/rpc"))
        .json(&json!({"cmd": "get_overview"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    let r = client.get(format!("{base}/api/events")).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // 2. Remote Bot token is STRICTLY REJECTED on /api/rpc and /api/events
    let r = client
        .post(format!("{base}/api/rpc"))
        .bearer_auth(&bot_tok)
        .json(&json!({"cmd": "get_overview"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    let r = client
        .get(format!("{base}/api/events"))
        .bearer_auth(&bot_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // 3. Owner token is STRICTLY REJECTED on /mcp (bots only)
    let r = client
        .post(format!("{base}/mcp"))
        .bearer_auth(&owner_tok)
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // 4. Remote Bot token works on /mcp
    let r = client
        .post(format!("{base}/mcp"))
        .bearer_auth(&bot_tok)
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    // 5. Owner login sets HttpOnly cookie and unlocks /api/auth/me + /api/rpc
    let r = client
        .post(format!("{base}/api/auth/login"))
        .json(&json!({"token": owner_tok}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let cookie_hdr = r
        .headers()
        .get(reqwest::header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();

    let me: Value = client
        .get(format!("{base}/api/auth/me"))
        .header(reqwest::header::COOKIE, &cookie_hdr)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(me["authenticated"], true);

    let rpc_res: Value = client
        .post(format!("{base}/api/rpc"))
        .header(reqwest::header::COOKIE, &cookie_hdr)
        .json(&json!({"cmd": "get_overview"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rpc_res["ok"], true);
    assert!(rpc_res["result"]["bots"].is_array());

    // 6. Embedded Web UI serves index.html (if dist was built)
    let html_res = client.get(format!("{base}/")).send().await.unwrap();
    assert_eq!(html_res.status(), StatusCode::OK);
    let body = html_res.text().await.unwrap();
    assert!(body.contains("<div id=\"root\">"));

    // Silence unused imports if any
    let _ = (Body::empty(), header::HOST, Request::builder());
}
