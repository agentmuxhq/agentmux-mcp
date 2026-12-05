mod common;

use agentmux_core::decision::{AskRequest, AskResult};
use agentmux_core::{engines, local_router, route_model};
use common::{ctx, fake_server, setup};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Mutex;

static ENV_LOCK: Mutex<()> = Mutex::const_new(());

#[tokio::test]
async fn thread_card_builder_is_bounded_and_invalidates_on_fact_update() {
    let _g = ENV_LOCK.lock().await;
    let (core, ws) = setup("local-router-cards");
    let v = &core.vault;

    let room_id = v.create_room("apito").unwrap();
    v.assign_folder(ws.to_str().unwrap(), &room_id).unwrap();
    let s1 = v.new_session(&room_id, "Apito schema versioning").unwrap();
    v.add_message(&s1, &room_id, "user", Some("cursor"), "user", "Fix publish_schema draft diff bug in @apito/engine", None, None).unwrap();

    let card1 = v.build_thread_card(&s1).unwrap().expect("card1");
    assert!(card1.card_text.len() <= 750);
    assert!(!card1.card_text.contains(&s1), "card text must not embed session id");

    // Mock embed server counts how many texts are embedded
    let embed_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let ec = embed_calls.clone();
    let (mock_url, _) = fake_server(Arc::new(move |path, body| {
        if path == "/v1/embeddings" {
            let n = body["input"].as_array().map(|a| a.len()).unwrap_or(0);
            ec.fetch_add(n, std::sync::atomic::Ordering::SeqCst);
            let data: Vec<Value> = (0..n)
                .map(|i| json!({"index": i, "embedding": [1.0, 0.0, 0.0, 0.0]}))
                .collect();
            (200, json!({"data": data}))
        } else {
            (404, json!({}))
        }
    }))
    .await;

    unsafe {
        std::env::set_var("AGENTMUX_ROUTE_EMBED_URL", &mock_url);
    }

    // 1st ensure embeds 1 card
    let res1 = local_router::ensure_thread_cards(v, std::slice::from_ref(&s1)).await.unwrap();
    assert_eq!(res1.len(), 1);
    assert_eq!(embed_calls.load(std::sync::atomic::Ordering::SeqCst), 1);

    // 2nd ensure hits cache (0 new embed calls)
    let res2 = local_router::ensure_thread_cards(v, std::slice::from_ref(&s1)).await.unwrap();
    assert_eq!(res2.len(), 1);
    assert_eq!(embed_calls.load(std::sync::atomic::Ordering::SeqCst), 1);

    // Adding a thread fact changes card_hash -> triggers re-embed
    v.record_thread_fact(&s1, &room_id, "decision", "Always stage drafts before publish", None).unwrap();
    let card2 = v.build_thread_card(&s1).unwrap().expect("card2");
    assert_ne!(card1.card_hash, card2.card_hash);
    assert!(card2.card_text.contains("Always stage drafts"));
    let _ = local_router::ensure_thread_cards(v, std::slice::from_ref(&s1)).await.unwrap();
    assert_eq!(embed_calls.load(std::sync::atomic::Ordering::SeqCst), 2);

    unsafe {
        std::env::remove_var("AGENTMUX_ROUTE_EMBED_URL");
    }
}

#[test]
fn route_model_matches_python_stacker_parity_and_deictic_guard() {
    let (_core, _ws) = setup("local-router-parity");
    let model = route_model::load(&_core.vault);
    assert_eq!(model.version, 1);
    assert_eq!(model.top_k, 8);
    assert_eq!(model.stage_a.features.len(), 9);
    assert_eq!(model.stage_b.features.len(), 23);

    // Exact Python parity matrix from routing-bench/results2/real-stacker-report.json (K=8)
    let matrix = vec![
        vec![-4.859472295167317, 1.3154319568737687, 0.08931425146633565, 0.24845850206845135, 0.03289203910967717, 0.0, 0.0, 0.0, 0.0],
        vec![-4.948786546633652, 1.1342871662345684, -0.08931425146633565, 0.21556646295877419, -0.03289203910967717, 0.6931471805599453, 0.6931471805599453, 0.0, 0.0],
        vec![-5.349944017689445, 0.3206702471570725, -0.4904717225221287, 0.19035649209484493, -0.05810200997360643, 1.0986122886681098, 1.0986122886681098, 0.0, 0.0],
        vec![-6.069697495197357, -1.1391146231684628, -1.21022520003004, 0.1539129470748843, -0.09454555499356707, 1.6094379124341003, 1.3862943611198906, 0.0, 0.0],
        vec![-5.735165386430894, -0.46062549282589915, -0.8756930912635772, 0.13138682852445013, -0.11707167354400122, 1.3862943611198906, 1.6094379124341003, 0.0, 0.0],
        vec![-6.085245786496576, -1.1706492542710476, -1.2257734913292593, 0.08262160450289782, -0.16583689756555353, 1.791759469228055, 1.791759469228055, 0.0, 0.0],
    ];
    let logits: Vec<f64> = matrix.iter().map(|r| r[0]).collect();
    let sims: Vec<f64> = matrix.iter().map(|r| r[3]).collect();
    let repos: Vec<String> = ["kisti", "platform", "apito", "apito", "", ""]
        .into_iter()
        .map(String::from)
        .collect();
    let mut mf = HashMap::new();
    mf.insert("msg_chars_log".into(), 4.762173934797756);
    mf.insert("content_words".into(), 13.0);
    mf.insert("is_deictic_short".into(), 0.0);
    mf.insert("has_ctx".into(), 0.0);
    mf.insert("ctx_tokens_log".into(), 0.0);

    let out = route_model::score_matrices(&model, &matrix, &logits, &sims, &repos, "", None, &mf);
    let expected_z_a = [
        -0.29943436705913795,
        -1.5177673871872135,
        -2.2358731323502505,
        -3.2302014555764758,
        -3.1717034566434883,
        -4.012916391735863,
    ];
    for (got, exp) in out.stage_a_scores.iter().zip(expected_z_a.iter()) {
        assert!((got - exp).abs() < 1e-6, "stage_a mismatch: got {got} vs {exp}");
    }
    assert!(
        (out.p1 - 0.39407805347801883).abs() < 1e-9,
        "stage_b prob mismatch: got {} vs 0.39407805347801883",
        out.p1
    );
    assert!(!out.deictic_blocked);

    // Repo-from-text extraction for Cursor monorepo.code-workspace
    assert_eq!(
        route_model::extract_mentioned_repo("fix @apito/engine/schema.go", "/Users/diablo/Projects/monorepo.code-workspace"),
        "apito"
    );
    assert_eq!(
        route_model::extract_mentioned_repo("check @udbhabon/suchok auth bug", "/Users/diablo/Projects/monorepo.code-workspace"),
        "suchok"
    );

    // Deterministic deictic safety guard (Banglish & English short messages with no context)
    for phrase in ["আবার run করো", "run it again", "abar check koro"] {
        let deictic_mf = route_model::msg_features(phrase, 0, false);
        let blocked = route_model::score_matrices(&model, &matrix, &logits, &sims, &repos, "", None, &deictic_mf);
        assert!(blocked.deictic_blocked, "expected deictic guard for '{phrase}'");
        assert_eq!(blocked.p1, 0.0);
    }
}

#[tokio::test]
async fn core_handle_ask_routes_with_local_router_and_falls_back_gracefully() {
    let _g = ENV_LOCK.lock().await;
    let (core, ws) = setup("local-router-e2e");
    let v = &core.vault;

    let room_id = v.create_room("monorepo").unwrap();
    v.assign_folder(ws.to_str().unwrap(), &room_id).unwrap();
    let s_apito = v.new_session(&room_id, "Apito GraphQL auth").unwrap();
    let s_suchok = v.new_session(&room_id, "Suchok ledger sync").unwrap();
    v.add_message(&s_apito, &room_id, "user", Some("cursor"), "user", "Check @apito/engine JWT scopes", None, None).unwrap();
    v.add_message(&s_suchok, &room_id, "user", Some("cursor"), "user", "Fix Suchok ledger pagination", None, None).unwrap();

    // Fake embedding + reranker HTTP server (switchable between grey-zone and high-confidence)
    let high_conf = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let hc = high_conf.clone();
    let hc2 = high_conf.clone();
    let (mock_url, _) = fake_server(Arc::new(move |path, body| {
        if path == "/v1/embeddings" {
            let inputs = body["input"].as_array().cloned().unwrap_or_default();
            let strong = hc2.load(std::sync::atomic::Ordering::SeqCst);
            let data: Vec<Value> = inputs
                .iter()
                .enumerate()
                .map(|(i, val)| {
                    let s = val.as_str().unwrap_or("").to_lowercase();
                    let is_apito = s.contains("apito") || s.contains("graphql") || s.contains("jwt");
                    let emb = if strong {
                        if is_apito { vec![0.99, 0.10, 0.0, 0.0] } else { vec![0.10, 0.99, 0.0, 0.0] }
                    } else if is_apito {
                        vec![0.72, 0.69, 0.0, 0.0]
                    } else {
                        vec![0.69, 0.72, 0.0, 0.0]
                    };
                    json!({"index": i, "embedding": emb})
                })
                .collect();
            (200, json!({"data": data}))
        } else if path == "/v1/rerank" {
            let docs = body["documents"].as_array().cloned().unwrap_or_default();
            let strong = hc.load(std::sync::atomic::Ordering::SeqCst);
            let results: Vec<Value> = docs
                .iter()
                .enumerate()
                .map(|(i, d)| {
                    let s = d.as_str().unwrap_or("").to_lowercase();
                    let sc = if strong {
                        if s.contains("apito") { 0.96 } else { 0.04 }
                    } else if s.contains("apito") {
                        0.52
                    } else {
                        0.48
                    };
                    json!({"index": i, "relevance_score": sc})
                })
                .collect();
            (200, json!({"results": results}))
        } else {
            (404, json!({}))
        }
    }))
    .await;

    unsafe {
        std::env::set_var("AGENTMUX_SKIP_PREFLIGHT_PING", "1");
        std::env::set_var("AGENTMUX_ROUTE_EMBED_URL", &mock_url);
        std::env::set_var("AGENTMUX_ROUTE_RERANK_URL", &mock_url);
    }
    engines::configure(v, "decide", &json!({"kind": "route"})).unwrap();

    // Case A: grey-zone reranker score (0.52 vs 0.48) puts ask into Choice + persists features_json
    let c = ctx("cursor", &ws);
    let ask_choice = core
        .handle_ask(
            &c,
            AskRequest {
                to: "claude-desktop".into(),
                question: "Check apito graphql auth token expiry".into(),
                topic: Some("graphql auth check".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let choice_id = match ask_choice {
        AskResult::Choice(ch) => ch["choice"].as_str().unwrap().to_string(),
        other => panic!("expected Choice at grey-zone score, got {other:?}"),
    };

    // Resolving choice marks route_log.resolved and includes persisted features_json
    let resolved = core
        .handle_ask(
            &c,
            AskRequest {
                to: "claude-desktop".into(),
                question: "Check apito graphql auth token expiry".into(),
                choice: Some((choice_id, "1".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(matches!(resolved, AskResult::Ticket(_)));
    let labels_after = v.export_resolved_route_labels().unwrap();
    assert!(
        labels_after
            .iter()
            .any(|r| r["resolved"].as_str() == Some(s_apito.as_str()) && r["features"]["p1"].is_number()),
        "expected resolved route_log entry with features_json: {labels_after:?}"
    );

    // Case B: strong reranker score (0.96 vs 0.04) with calibrated model (tau=0.20) + refreshed card auto-routes via route_model
    v.record_thread_fact(&s_apito, &room_id, "decision", "Validate @apito/engine JWT expiry", None).unwrap();
    let mut m_low = route_model::load(v);
    m_low.tau = 0.20;
    let m_path = ws.parent().unwrap().join("route-model-test.json");
    std::fs::write(&m_path, serde_json::to_string(&m_low).unwrap()).unwrap();
    unsafe {
        std::env::set_var("AGENTMUX_ROUTE_MODEL_PATH", &m_path);
    }
    high_conf.store(true, std::sync::atomic::Ordering::SeqCst);
    let auto = core
        .handle_ask(
            &c,
            AskRequest {
                to: "claude-desktop".into(),
                question: "Investigate @apito/engine JWT token validation".into(),
                topic: Some("jwt validation".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(matches!(auto, AskResult::Ticket(_)), "expected direct Ticket auto-route, got {auto:?}");
    let labels_auto = v.export_resolved_route_labels().unwrap();
    assert!(labels_auto.iter().any(|r| r["method"] == "route_model" && r["chosen"] == s_apito.as_str()));
    unsafe {
        std::env::remove_var("AGENTMUX_ROUTE_MODEL_PATH");
    }

    // Case C: unreachable llama-server gracefully falls back to built-in rules (Ask, no panic/crash)
    unsafe {
        std::env::set_var("AGENTMUX_ROUTE_EMBED_URL", "http://127.0.0.1:9");
    }
    let fallback = core
        .handle_ask(
            &c,
            AskRequest {
                to: "claude-desktop".into(),
                question: "Check something completely new".into(),
                topic: Some("fallback test".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(matches!(fallback, AskResult::Choice(_)));

    unsafe {
        std::env::remove_var("AGENTMUX_SKIP_PREFLIGHT_PING");
        std::env::remove_var("AGENTMUX_ROUTE_EMBED_URL");
        std::env::remove_var("AGENTMUX_ROUTE_RERANK_URL");
    }
}
