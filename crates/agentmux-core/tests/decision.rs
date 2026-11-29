//! Milestone 2: one recorded decision per question, before anything is created. Reads never create
//! rooms, threads or tickets; a redelivered request is handled once; a "which thread?" choice is
//! durable (survives a restart) and resolves once; the app's explicit "New session" still works.

mod common;
use agentmux_core::{Core, Vault};
use common::*;
use serde_json::json;
use std::sync::Arc;

fn counts(v: &Vault) -> (usize, usize, usize) {
    let rooms = v.room_ids().unwrap();
    let sessions = rooms.iter().map(|r| v.session_ids(r).unwrap().len()).sum();
    (rooms.len(), sessions, v.open_tickets().unwrap().len())
}

#[tokio::test]
async fn reads_create_nothing_and_every_question_gets_one_decision() {
    let (core, ws) = setup("decision-reads");
    let v = &core.vault;

    // A folder AgentMux has never seen, and a fresh chat: every read leaves the vault as it was.
    for (tool_name, args) in [
        ("mux_whoami", json!({})),
        ("mux_sessions", json!({})),
        ("mux_read_context", json!({})),
        ("mux_brief", json!({})),
        ("mux_brief", json!({"topic": "release plan"})),
        ("mux_updates", json!({})),
        ("mux_inbox", json!({})),
        ("mux_search", json!({"query": "anything"})),
    ] {
        tool(&core, "cursor", &ws, tool_name, args.clone()).await.unwrap_or_else(|e| panic!("{tool_name} {args}: {e}"));
        assert_eq!(counts(v), (0, 0, 0), "{tool_name} {args} created something");
    }
    let (who, _) = tool(&core, "cursor", &ws, "mux_whoami", json!({})).await.unwrap();
    assert!(who["room"].is_null(), "{who}");

    // The first question in a folder: room, thread and ticket, with the decision recorded.
    let (r, _) = tool(&core, "cursor", &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "First?", "wait_s": 0})).await.unwrap();
    let t1 = r["ticket"].as_str().unwrap().to_string();
    assert_eq!(counts(v), (1, 1, 1));
    let d = v.decisions(1).unwrap();
    assert_eq!((d[0]["outcome"].as_str(), d[0]["reason"].as_str(), d[0]["ticket"].as_str()), (Some("start_new"), Some("first-thread"), Some(t1.as_str())), "{d:?}");
    core.finish(&t1, "answered", "ok", None).unwrap();

    // A redelivered request (same request_id) returns the first receipt: one ticket, not two.
    let ask = json!({"to": "claude-desktop", "question": "Deploy?", "request_id": "grok-msg-42", "wait_s": 0});
    let (a, _) = tool(&core, "cursor", &ws, "mux_ask_peer", ask.clone()).await.unwrap();
    let (b, _) = tool(&core, "cursor", &ws, "mux_ask_peer", ask.clone()).await.unwrap();
    assert_eq!(a["ticket"], b["ticket"], "{a} {b}");
    assert_eq!(v.open_tickets().unwrap().len(), 1);
    // Another caller's identical id is its own request.
    let (c, _) = tool(&core, "claude", &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "Deploy?", "request_id": "grok-msg-42", "wait_s": 0, "new_session": true})).await.unwrap();
    assert_ne!(c["ticket"], a["ticket"]);
}

#[tokio::test]
async fn a_choice_survives_a_restart_and_resolves_once() {
    let (core, ws) = setup("decision-choice");
    let v = &core.vault;
    // Two threads in this product: Cursor ↔ Claude Desktop, Claude ↔ Claude Desktop.
    let t = exchange(&core, "cursor", &ws, "claude-desktop", Some("Release plan"), "Ship Tuesday?", "Yes");
    let release = session_of(&core, &t);
    exchange(&core, "claude", &ws, "claude-desktop", Some("Billing bug"), "Why double charge?", "Webhook retry");

    // Gemini has never talked here and names no topic: AgentMux asks. Nothing is created.
    let before = counts(v);
    let (r, _) = tool(&core, "gemini", &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "Is the release still Tuesday?", "wait_s": 0})).await.unwrap();
    assert_eq!(r["status"], "needs_choice", "{r}");
    assert_eq!(counts(v), before, "asking creates nothing");
    let choice = r["choice"].as_str().unwrap().to_string();
    let pick = r["options"].as_array().unwrap().iter().find(|o| o["session"] == release.as_str()).expect("release thread offered")["pick"].as_str().unwrap().to_string();
    assert_eq!(v.decisions(1).unwrap()[0]["pending"], choice.as_str());

    // AgentMux restarts (a new core on the same vault); the user's answer still lands.
    let dir = std::env::temp_dir().join(format!("agentmux-decision-choice-{}", std::process::id()));
    let core2 = Core::with_vault(Arc::new(Vault::open_at(&dir.join("vault.db"), &dir.join("threads")).unwrap()));
    let (a, _) = tool(&core2, "gemini", &ws, "mux_ask_peer", json!({"to": "claude-desktop", "choice": choice, "pick": pick, "wait_s": 0})).await.unwrap();
    let ticket = a["ticket"].as_str().unwrap_or_else(|| panic!("{a}")).to_string();
    assert_eq!(session_of(&core2, &ticket), release);
    assert_eq!(core2.vault.ticket(&ticket).unwrap().unwrap()["question"], "Is the release still Tuesday?");
    // A double tap (even a different pick) gets the same ticket; an unknown pick or a stranger is refused.
    let (b, _) = tool(&core2, "gemini", &ws, "mux_ask_peer", json!({"to": "claude-desktop", "choice": choice, "pick": "new", "wait_s": 0})).await.unwrap();
    assert_eq!(b["ticket"], ticket.as_str());
    assert!(tool(&core2, "cursor", &ws, "mux_ask_peer", json!({"to": "claude-desktop", "choice": choice, "pick": "1"})).await.is_err());
    let (r2, _) = tool(&core2, "gemini", &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "Another one?", "wait_s": 0, "topic": "brand new subject"})).await.unwrap();
    if r2["status"] == "needs_choice" {
        let e = tool(&core2, "gemini", &ws, "mux_ask_peer", json!({"to": "claude-desktop", "choice": r2["choice"], "pick": "9"})).await.unwrap_err();
        assert!(e.contains("pick must be one of"), "{e}");
    }

    // A process that died mid-request leaves its claims behind (a request_id, a choice being
    // resolved): retries are told it's in progress, until reconciliation releases the claims.
    let (r3, _) = tool(&core2, "gemini", &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "Crash test?", "wait_s": 0, "topic": "crash test"})).await.unwrap();
    v.ingress_claim("gemini", "crashed-req").unwrap();
    if r3["status"] == "needs_choice" {
        let c = r3["choice"].as_str().unwrap();
        assert!(matches!(v.pending_claim(c, "gemini").unwrap(), agentmux_core::vault::PendingClaim::Claimed(_)));
        let e = tool(&core2, "gemini", &ws, "mux_ask_peer", json!({"to": "claude-desktop", "choice": c, "pick": "new"})).await.unwrap_err();
        assert!(e.contains("being resolved"), "{e}");
    }
    let e = tool(&core2, "gemini", &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "retry", "request_id": "crashed-req"})).await.unwrap_err();
    assert!(e.contains("already being handled"), "{e}");
    core2.reconcile_effects_after(0);
    let (ok, _) = tool(&core2, "gemini", &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "retry", "request_id": "crashed-req", "wait_s": 0})).await.unwrap();
    assert!(ok["ticket"].is_string() || ok["status"] == "needs_choice", "{ok}");
    if r3["status"] == "needs_choice" {
        let (picked, _) = tool(&core2, "gemini", &ws, "mux_ask_peer", json!({"to": "claude-desktop", "choice": r3["choice"], "pick": "new", "wait_s": 0})).await.unwrap();
        assert!(picked["ticket"].is_string(), "{picked}");
    }

    // The app's explicit "New session" (the human chose it) still works, and the next message
    // from the app goes into it.
    let room = v.session_room(&release).unwrap().unwrap();
    let fresh = v.new_session(&room, "Launch party").unwrap();
    let t = core.start_ticket_with(&ctx("user", &ws), Some(&room), Some(&fresh), "claude-desktop", "Cake?", None, &Default::default()).unwrap();
    assert_eq!(session_of(&core, &t), fresh);

    // Deleting the room takes its decisions, results, pending choices, runs and outbox rows with it.
    core.finish(&t, "answered", "yes", None).unwrap();
    for x in v.open_tickets().unwrap() {
        core.finish(x["id"].as_str().unwrap(), "answered", "closing", None).unwrap();
    }
    v.delete_room(&room).unwrap();
    for table in ["am_decision", "am_result", "am_pending"] {
        let n: i64 = rusqlite::Connection::open(ws.parent().unwrap().join("vault.db")).unwrap()
            .query_row(&format!("SELECT COUNT(*) FROM {table} WHERE room_id = ?1"), [&room], |r| r.get(0)).unwrap();
        assert_eq!(n, 0, "{table} rows left for a deleted room");
    }
}
