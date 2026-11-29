//! Milestone 1: thread handles. A cloud bot gets a `threadHandle` with everything AgentMux sends it
//! about a thread; passing it back as `thread` on a follow-up lands the question in that exact thread,
//! with no routing guess. Handles are bound to the bot, can't be forged, don't widen what the bot can
//! read, and anything descending from a bot's question stays read-only and never carries a room's
//! diff or notes on to another bot.

mod common;
use agentmux_core::{webhook, CallerCtx, Core};
use common::*;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

fn session_of(core: &Arc<Core>, ticket: &str) -> String {
    core.vault.ticket(ticket).unwrap().unwrap()["sessionId"].as_str().unwrap().to_string()
}

fn total_sessions(core: &Arc<Core>) -> usize {
    core.vault.room_ids().unwrap().iter().map(|r| core.vault.session_ids(r).unwrap().len()).sum()
}

#[tokio::test]
async fn a_bot_follow_up_with_its_handle_lands_in_the_same_thread() {
    // SAFETY: env is set before any webhook use in this test binary.
    unsafe { std::env::set_var("AGENTMUX_SECRET_GROK_WEBHOOK_KEY_OPS", "k") };
    let (core, ws) = setup("thread-handles");
    let v = &core.vault;
    let bot = v.add_bot("Ops").unwrap();
    let other = v.add_bot("Researcher").unwrap();
    let (url, seen) = fake_server(Arc::new(|_p: &str, _b: &Value| (200, json!({})))).await;
    webhook::save(v, &bot, &format!("{url}/automations/webhook/r1"), "k").unwrap();
    let root = std::path::PathBuf::from("/");

    // The bot reports a bug to Claude Desktop (inbox-only) and leaves.
    let (r, _) = tool(&core, &bot, &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "PostHog init fires twice on apito.io", "wait_s": 0})).await.unwrap();
    let t1 = r["ticket"].as_str().unwrap().to_string();
    let h1 = r["threadHandle"].as_str().expect("the pending ticket view carries a handle").to_string();
    assert!(h1.starts_with("wsh_"), "{r}");
    let s1 = session_of(&core, &t1);

    // Claude Desktop answers; the bot is woken with the answer and the same handle.
    tool(&core, "claude-desktop", &root, "mux_reply", json!({"ticket": t1, "text": "Guarded posthog.init in BaseLayout; fixed."})).await.unwrap();
    for _ in 0..80 {
        if seen.lock().unwrap().iter().any(|(_, b)| b.to_string().contains("agentmux_answer")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let body = seen.lock().unwrap().iter().find(|(_, b)| b.to_string().contains("agentmux_answer")).unwrap().1.to_string();
    assert!(body.contains(&format!("Thread: {h1}")), "answer delivery carries the handle: {body}");

    // Updates and search results carry handles too (search already uses `thread` for the title).
    let (u, _) = tool(&core, &bot, &ws, "mux_updates", json!({"mark_read": false})).await.unwrap();
    assert!(u.to_string().contains(&h1), "updates carry the handle: {u}");
    let (sr, _) = tool(&core, &bot, &ws, "mux_search", json!({"query": "PostHog init"})).await.unwrap();
    assert!(sr.to_string().contains(&h1), "search results carry the handle: {sr}");

    // Unrelated work in another thread, so "the last thread" isn't trivially the right one.
    let (r2, _) = tool(&core, &bot, &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "Flutter iOS build failed", "wait_s": 0, "new_session": true})).await.unwrap();
    let t2 = r2["ticket"].as_str().unwrap().to_string();
    assert_ne!(session_of(&core, &t2), s1);
    tool(&core, "claude-desktop", &root, "mux_reply", json!({"ticket": t2, "text": "looking"})).await.unwrap();

    // A follow-up request about the PostHog bug, with the handle: same thread, no new thread. (A pure
    // "is it fixed?" is answered from the thread's record instead, milestone 3: tests/status_loop.rs.)
    let before = total_sessions(&core);
    let (r3, _) = tool(&core, &bot, &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "Please also check the PostHog init on Safari.", "wait_s": 0, "thread": h1})).await.unwrap();
    let t3 = r3["ticket"].as_str().unwrap().to_string();
    assert_eq!(session_of(&core, &t3), s1, "the follow-up lands in the PostHog thread");
    assert_eq!(total_sessions(&core), before, "no new thread");
    tool(&core, "claude-desktop", &root, "mux_reply", json!({"ticket": t3, "text": "yes"})).await.unwrap();

    // Refusals: another bot's handle, a tampered handle, a non-string or blank `thread`. None fall back.
    let e = tool(&core, &other, &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "is it fixed?", "thread": h1, "wait_s": 0})).await.unwrap_err();
    assert!(e.contains("invalid_thread_handle"), "{e}");
    let tampered = h1.replace(&s1, &session_of(&core, &t2));
    for bad in [json!(tampered), json!(42), json!("   "), json!({"x": 1})] {
        let e = tool(&core, &bot, &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "is it fixed?", "thread": bad, "wait_s": 0})).await.unwrap_err();
        assert!(e.contains("invalid_thread_handle"), "{bad}: {e}");
    }
    assert_eq!(total_sessions(&core), before, "refused handles create nothing");

    // Counters: no local worker started (Claude Desktop is inbox-only), no writer run, no bot work run;
    // bot notifications match the answer deliveries actually posted.
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(v.counter("worker_start").unwrap(), 0);
    assert_eq!(v.counter("writer_run").unwrap(), 0);
    assert_eq!(v.counter("bot_work").unwrap(), 0);
    assert_eq!(v.counter("bot_notify").unwrap() as usize, seen.lock().unwrap().iter().filter(|(_, b)| b.to_string().contains("agentmux_answer")).count());
}

#[tokio::test]
async fn a_handle_into_a_product_thread_keeps_scope_read_only_and_context_private() {
    // SAFETY: env is set before any webhook use in this test binary.
    unsafe {
        std::env::set_var("AGENTMUX_SECRET_GROK_WEBHOOK_KEY_PILOT", "k1");
        std::env::set_var("AGENTMUX_SECRET_GROK_WEBHOOK_KEY_SCOUT", "k2");
    }
    let (core, ws) = setup("thread-handles-scope");
    let v = &core.vault;
    let pilot = v.add_bot("Pilot").unwrap();
    let scout = v.add_bot("Scout").unwrap();
    let (url, seen) = fake_server(Arc::new(|_p: &str, _b: &Value| (200, json!({})))).await;
    webhook::save(v, &pilot, &format!("{url}/automations/webhook/pilot"), "k1").unwrap();
    webhook::save(v, &scout, &format!("{url}/automations/webhook/scout"), "k2").unwrap();

    // A local agent working in a product folder asks the Pilot bot; that product room allows edits and
    // has a secret diff and notes.
    let claude = ctx("claude", &ws);
    let t0 = core.start_ticket_in(&claude, None, None, &pilot, "Check the PostHog funnel numbers", None).unwrap();
    let product = v.ticket(&t0).unwrap().unwrap()["roomId"].as_str().unwrap().to_string();
    let product_session = session_of(&core, &t0);
    v.set_allow_edits(&product, true).unwrap();
    v.set_context(&product, "diff", "SECRET-DIFF-LINE").unwrap();
    v.set_context(&product, "notes", "SECRET-NOTES-LINE").unwrap();
    for _ in 0..50 {
        if seen.lock().unwrap().iter().any(|(p, _)| p.ends_with("/pilot")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let pilot_ctx = seen.lock().unwrap().iter().find(|(p, _)| p.ends_with("/pilot")).unwrap().1.to_string();
    let handle = pilot_ctx.split("Thread: ").nth(1).unwrap().split(|c: char| c == '\\' || c.is_whitespace()).next().unwrap().to_string();
    assert!(handle.starts_with("wsh_"), "{pilot_ctx}");
    let pilot_was_member = v.room_members(&product).unwrap().contains(&pilot);
    let pilot_room_before = v.setting(&format!("agent.{pilot}.room")).unwrap();

    // Pilot can't use its handle to bring the Scout bot into the product thread: Scout would then
    // read the thread's history through search/brief. Nothing is created.
    let tickets_before = v.open_tickets().unwrap().len();
    let e = tool(&core, &pilot, &ws, "mux_ask_peer", json!({"to": scout, "question": "Can you double-check those numbers?", "thread": handle, "wait_s": 0})).await.unwrap_err();
    assert!(e.contains("thread_share_denied"), "{e}");
    assert_eq!(v.open_tickets().unwrap().len(), tickets_before);
    assert!(!v.took_part(&product_session, &scout).unwrap(), "Scout didn't join the thread");

    // You (or a local agent) can share the thread with Scout. After that, Pilot's handle follow-up
    // to Scout lands in the product thread, read-only, and without the room's diff or notes.
    let shared = core.start_ticket_in(&claude, None, Some(&product_session), &scout, "Scout, join us on the funnel", None).unwrap();
    core.finish(&shared, "answered", "on it", None).unwrap();
    let (r, _) = tool(&core, &pilot, &ws, "mux_ask_peer", json!({"to": scout, "question": "Can you double-check those numbers?", "thread": handle, "wait_s": 0})).await.unwrap();
    let t1 = r["ticket"].as_str().unwrap().to_string();
    assert_eq!(session_of(&core, &t1), product_session);
    assert_eq!(v.ticket(&t1).unwrap().unwrap()["readOnly"], true);
    assert_eq!(v.setting(&format!("agent.{pilot}.room")).unwrap(), pilot_room_before, "the bot's current product doesn't move");
    assert_eq!(v.room_members(&product).unwrap().contains(&pilot), pilot_was_member, "the bot isn't made a member by its handle");

    let scout_ctx = || seen.lock().unwrap().iter().filter(|(p, _)| p.ends_with("/scout")).map(|(_, b)| b.to_string()).find(|b| b.contains(t1.as_str()));
    for _ in 0..50 {
        if scout_ctx().is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let scout_ctx = scout_ctx().expect("Scout woken for Pilot's follow-up");
    assert!(!scout_ctx.contains("SECRET-DIFF-LINE") && !scout_ctx.contains("SECRET-NOTES-LINE"), "{scout_ctx}");

    // Read-only is inherited: a `then` handoff from a bot's ticket, and a question asked by an agent
    // woken for that ticket (its shim passes AGENTMUX_TICKET as the parent).
    let t2 = core.start_ticket_in(&CallerCtx { agent: pilot.clone(), cwd: ws.to_string_lossy().into(), hop: 0, parent: None }, None, Some(&product_session), "claude-desktop", "Summarise", Some("chatgpt".into())).unwrap();
    assert_eq!(v.ticket(&t2).unwrap().unwrap()["readOnly"], true);
    let child = CallerCtx { agent: "claude".into(), cwd: ws.to_string_lossy().into(), hop: 1, parent: Some(t2.clone()) };
    let t3 = core.start_ticket_in(&child, None, Some(&product_session), "claude-desktop", "follow-up from the woken run", None).unwrap();
    assert_eq!(v.ticket(&t3).unwrap().unwrap()["readOnly"], true, "inherited from the parent ticket");
    core.finish(&t2, "answered", "done", None).unwrap();
    let handoff = v.open_tickets().unwrap().into_iter().find(|x| x["from"] == "claude-desktop" && x["to"] == "chatgpt").expect("then handoff started");
    let handoff = v.ticket(handoff["id"].as_str().unwrap()).unwrap().unwrap();
    assert_eq!(handoff["readOnly"], true, "a then-handoff inherits read-only");

    // A local question with no bot ancestry stays editable as before.
    let t4 = core.start_ticket_with(&ctx("cursor", &ws), None, None, "claude-desktop", "local question", None, &agentmux_core::AskOpts { new_session: true, ..Default::default() }).unwrap();
    assert_eq!(v.ticket(&t4).unwrap().unwrap()["readOnly"], false);
}
