//! Milestone 4: durable dispatch. Every ticket's wake is an outbox effect, claimed by one driver
//! with a lease. After a crash, work that never started is driven again; work that may have run is
//! closed as unknown, never relaunched; a bot's answer notice is posted at most once.

mod common;
use common::*;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

async fn settle() {
    tokio::time::sleep(Duration::from_millis(300)).await;
}

#[tokio::test]
async fn dispatch_survives_a_crash_without_running_anything_twice() {
    let (core, ws) = setup("outbox");
    let v = &core.vault;
    let room = v.ensure_room_only(&ws.to_string_lossy(), "main").unwrap();

    // The normal path: one dispatch effect, claimed once, done.
    let t = core.start_ticket_with(&ctx("cursor", &ws), None, None, "claude-desktop", "normal", None, &Default::default()).unwrap();
    settle().await;
    let e = v.effects_for(&t).unwrap();
    assert_eq!((e.len(), e[0]["kind"].as_str(), e[0]["state"].as_str(), e[0]["attempts"].as_i64()), (1, Some("dispatch"), Some("done"), Some(1)), "{e:?}");

    // Crash before the driver picked it up: queued, never claimed → driven on reconcile.
    let s = v.new_session(&room, "crash before").unwrap();
    let t1 = v.create_ticket(&s, &room, "cursor", "claude-desktop", "never started", 1, None, false).unwrap();
    v.effect_enqueue("dispatch", &t1, &format!("dispatch:{t1}")).unwrap();
    assert_eq!(core.reconcile_effects_after(0), 1);
    settle().await;
    assert_eq!(v.effects_for(&t1).unwrap()[0]["state"], "done");

    // Crash after claiming, before anything ran (no run, still pending): taken over and driven.
    let s = v.new_session(&room, "crash after claim").unwrap();
    let t2 = v.create_ticket(&s, &room, "cursor", "claude-desktop", "claimed, not started", 1, None, false).unwrap();
    let (e2, _) = v.effect_enqueue("dispatch", &t2, &format!("dispatch:{t2}")).unwrap();
    assert!(v.effect_claim(e2, "dead-process", 600).unwrap());
    assert_eq!(core.reconcile_effects_after(0), 0, "a live lease is left alone");
    v.effect_expire_lease(e2).unwrap();
    assert_eq!(core.reconcile_effects_after(0), 1);
    settle().await;
    let e = &v.effects_for(&t2).unwrap()[0];
    assert_eq!((e["state"].as_str(), e["attempts"].as_i64()), (Some("done"), Some(2)), "{e}");

    // Crash while the agent was running: its result is unknown. Closed, never relaunched.
    let s = v.new_session(&room, "crash mid-run").unwrap();
    let t3 = v.create_ticket(&s, &room, "cursor", "claude", "was running", 1, None, false).unwrap();
    let (e3, _) = v.effect_enqueue("dispatch", &t3, &format!("dispatch:{t3}")).unwrap();
    assert!(v.effect_claim(e3, "dead-process", 600).unwrap());
    v.record_run(&t3, "claude", "fresh", None, "test").unwrap();
    v.set_ticket_status(&t3, "running").unwrap();
    v.effect_expire_lease(e3).unwrap();
    let starts = v.counter("worker_start").unwrap();
    core.reconcile_effects_after(0);
    settle().await;
    let e = &v.effects_for(&t3).unwrap()[0];
    assert_eq!(e["state"], "failed", "{e}");
    let tk = v.ticket(&t3).unwrap().unwrap();
    assert_eq!(tk["status"], "expired");
    assert!(tk["answer"].as_str().unwrap().contains("result is unknown"), "{tk}");
    assert_eq!(v.runs(&t3).unwrap().len(), 1, "not relaunched");
    assert_eq!(v.counter("worker_start").unwrap(), starts);
    // A late answer is still accepted.
    assert!(core.finish(&t3, "answered", "it did finish", None).unwrap());
}

#[tokio::test]
async fn a_bots_answer_notice_is_posted_at_most_once() {
    unsafe { std::env::set_var("AGENTMUX_SECRET_GROK_WEBHOOK_KEY_NOTIFY", "k") };
    let (core, ws) = setup("outbox-notify");
    let v = &core.vault;
    let bot = v.add_bot("Notify").unwrap();
    let (url, seen) = fake_server(Arc::new(|_p: &str, _b: &Value| (200, json!({})))).await;
    agentmux_core::webhook::save(v, &bot, &format!("{url}/automations/webhook/n"), "k").unwrap();
    let posts = || seen.lock().unwrap().iter().filter(|(_, b)| b.to_string().contains("agentmux_answer")).count();

    // The bot asks Claude Desktop; the answer wakes it once.
    let (r, _) = tool(&core, &bot, &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "status of the deploy?", "wait_s": 0})).await.unwrap();
    let t = r["ticket"].as_str().unwrap().to_string();
    core.finish(&t, "answered", "deployed", None).unwrap();
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(posts(), 1);
    // The same notice queued again (a retry, a redelivery): nothing new is posted.
    let (_, fresh) = v.effect_enqueue("notify", &t, &format!("notify:{t}:answered")).unwrap();
    assert!(!fresh);
    core.reconcile_effects_after(0);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(posts(), 1);

    // A crash while posting: it may have gone out, so it is not sent again.
    let (r, _) = tool(&core, &bot, &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "and the rollback plan?", "wait_s": 0})).await.unwrap();
    let t2 = r["ticket"].as_str().unwrap().to_string();
    let (e, _) = v.effect_enqueue("notify", &t2, &format!("notify:{t2}:answered")).unwrap();
    assert!(v.effect_claim(e, "dead-process", 300).unwrap());
    core.finish(&t2, "answered", "plan B", None).unwrap(); // its own notice dedupes onto the claimed row
    v.effect_expire_lease(e).unwrap();
    core.reconcile_effects_after(0);
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(posts(), 1, "an uncertain notice is not re-posted");
    assert_eq!(v.effects_for(&t2).unwrap().iter().find(|x| x["kind"] == "notify").unwrap()["state"], "failed");
}
