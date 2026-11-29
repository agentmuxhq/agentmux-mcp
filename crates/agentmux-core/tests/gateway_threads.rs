//! Thread permissions for two cloud bots over the authenticated HTTP gateway (no tunnel): each bot
//! only gets handles and history for threads it took part in, can't pull another bot into a thread,
//! and a bot re-added under a removed bot's name inherits nothing. Plus read-only ancestry through a
//! vault sync into a late answer's handoff.

mod common;
use agentmux_core::gateway::Gateway;
use agentmux_core::{AskOpts, Core, Vault};
use common::*;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

/// A free port picked per run, so parallel runs (another checkout, a reviewer's copy) never collide.
fn port() -> u16 {
    static PORT: std::sync::OnceLock<u16> = std::sync::OnceLock::new();
    *PORT.get_or_init(|| std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port())
}
const PILOT_TOKEN: &str = "agmx_pilot-token";
const SCOUT_TOKEN: &str = "agmx_scout-token";
const SCOUT_NEW: &str = "agmx_scout-token-2";

async fn status(token: impl AsRef<str>) -> u16 {
    let token = token.as_ref();
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"mux_whoami","arguments":{}}});
    reqwest::Client::new().post(format!("http://127.0.0.1:{}/mcp", port())).bearer_auth(token).json(&body).send().await.unwrap().status().as_u16()
}

async fn call(token: &str, name: &str, args: Value) -> (bool, Value) {
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}});
    let r: Value = reqwest::Client::new().post(format!("http://127.0.0.1:{}/mcp", port())).bearer_auth(token).json(&body).send().await.unwrap().json().await.unwrap();
    let text = r["result"]["content"][0]["text"].as_str().unwrap_or("").to_string();
    let is_err = r["result"]["isError"] == true;
    (is_err, serde_json::from_str(&text).unwrap_or(json!(text)))
}

fn handle_for(items: &Value, ticket: &str) -> Option<String> {
    items.as_array()?.iter().find(|i| i["ticket"] == ticket)?["threadHandle"].as_str().map(String::from)
}

#[tokio::test]
async fn two_bots_over_the_gateway_only_get_their_own_threads() {
    // SAFETY: set once, before the gateway or any token lookup in this test binary.
    // Every bot's token comes from the env (the gateway checks the original `grok` bot's too), so the
    // test never falls back to the real Keychain.
    unsafe {
        std::env::set_var("AGENTMUX_SECRET_GROK_MCP_TOKEN", "agmx_unused-grok-token");
        // A writable secret store that isn't the real Keychain, for bots without an env token.
        let store = std::env::temp_dir().join(format!("agentmux-gw-threads-secrets-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&store);
        std::env::set_var("AGENTMUX_SECRETS_FILE", &store);
        // Token locks and the like go to a temp AgentMux home, never the real ~/.agentmux.
        std::env::set_var("AGENTMUX_HOME", std::env::temp_dir().join(format!("agentmux-gw-threads-home-{}", std::process::id())));
        std::env::set_var("AGENTMUX_SECRET_GROK_MCP_TOKEN_PILOT", PILOT_TOKEN);
        std::env::set_var("AGENTMUX_SECRET_GROK_MCP_TOKEN_SCOUT", SCOUT_TOKEN);
        std::env::set_var("AGENTMUX_PORT", port().to_string());
        std::env::set_var("AGENTMUX_SECRET_GROK_WEBHOOK_KEY_SCOUT", "k");
    }
    let (core, ws) = setup("gw-threads");
    let v = &core.vault;
    let pilot = v.add_bot("Pilot").unwrap();
    let scout = v.add_bot("Scout").unwrap();
    let serving = Gateway::new(core.clone());
    let gw = serving.clone();
    tokio::spawn(async move { gw.serve_http().await.unwrap() });
    tokio::time::sleep(Duration::from_millis(300)).await;
    // Their tokens are set in the environment; the operator binds them (`agentmux bot token <id> --adopt`).
    // An unbound environment token on a new bot opens nothing.
    assert_eq!(status(PILOT_TOKEN).await, 401, "a new bot's unbound environment token is not accepted");
    let ops = Gateway::new(core.clone());
    ops.adopt_token(&pilot).unwrap();
    ops.adopt_token(&scout).unwrap();

    // Cursor, in one product, asks each bot in its own thread.
    let cursor = ctx("cursor", &ws);
    let topic = |t: &str| AskOpts { topic: Some(t.into()), new_session: true, ..Default::default() };
    let tp = core.start_ticket_with(&cursor, None, None, &pilot, "Pilot: check the PostHog funnel", None, &topic("funnel")).unwrap();
    let ts = core.start_ticket_with(&cursor, None, None, &scout, "Scout: SECRETSCOUT pricing research", None, &topic("pricing")).unwrap();
    let (s1, s2) = (session_of(&core, &tp), session_of(&core, &ts));
    let room = v.ticket(&tp).unwrap().unwrap()["roomId"].as_str().unwrap().to_string();
    assert_ne!(s1, s2);
    // Pilot's current product is that room (as when it last asked something there).
    v.set_setting(&format!("agent.{pilot}.room"), &room).unwrap();

    // Each bot sees only its own question, with a handle.
    let (_, inbox) = call(PILOT_TOKEN, "mux_inbox", json!({})).await;
    let h1 = handle_for(&inbox, &tp).expect("Pilot's question carries a handle");
    assert!(handle_for(&inbox, &ts).is_none());
    let (_, inbox) = call(SCOUT_TOKEN, "mux_inbox", json!({})).await;
    let h2 = handle_for(&inbox, &ts).expect("Scout's question carries a handle");

    // Listing the room's threads doesn't hand Pilot a key to Scout's thread.
    let (e, sessions) = call(PILOT_TOKEN, "mux_sessions", json!({})).await;
    assert!(!e, "{sessions}");
    let list = sessions["sessions"].as_array().unwrap();
    let item = |s: &str| list.iter().find(|x| x["session"] == s).cloned().unwrap_or_default();
    assert!(item(&s1)["threadHandle"].is_string(), "{sessions}");
    assert!(item(&s2)["threadHandle"].is_null(), "no handle for a thread Pilot isn't in: {sessions}");
    // Nor its history.
    let (_, found) = call(PILOT_TOKEN, "mux_search", json!({"query": "SECRETSCOUT"})).await;
    assert!(!found.to_string().contains(&s2), "{found}");

    // Nor a summary of it: with no thread named, a bot's brief lists its own threads, not the product's.
    let (e, brief) = call(PILOT_TOKEN, "mux_brief", json!({})).await;
    assert!(!e && brief["brief"].is_null() && !brief.to_string().contains(&s2), "{brief}");
    assert!(brief["threads"].as_array().unwrap().iter().any(|t| t["session"] == s1), "{brief}");
    // Nor can routing put it there: a topic matching Scout's thread doesn't land Pilot in it.
    // (It asks which of Pilot's own threads, never offering Scout's.)
    let (e, r) = call(PILOT_TOKEN, "mux_ask_peer", json!({"to": "claude-desktop", "question": "what did pricing find?", "topic": "pricing", "wait_s": 0})).await;
    assert!(!e, "{r}");
    assert!(!r.to_string().contains(&s2), "{r}");
    if let Some(t) = r["ticket"].as_str() {
        assert_ne!(session_of(&core, t), s2);
    } else {
        assert_eq!(r["status"], "needs_choice", "{r}");
    }
    assert!(!v.took_part(&s2, &pilot).unwrap());

    // A handle only works for the bot it was issued to.
    let (e, r) = call(SCOUT_TOKEN, "mux_ask_peer", json!({"to": "claude-desktop", "question": "is it fixed?", "thread": h1, "wait_s": 0})).await;
    assert!(e && r.to_string().contains("invalid_thread_handle"), "{r}");
    // Pilot can't use its handle to pull Scout into its thread (Scout would read its history).
    let (e, r) = call(PILOT_TOKEN, "mux_ask_peer", json!({"to": scout, "question": "double-check?", "thread": h1, "wait_s": 0})).await;
    assert!(e && r.to_string().contains("thread_share_denied"), "{r}");
    assert!(!v.took_part(&s1, &scout).unwrap());

    // mux_reply checks a handle sent along: it must be the caller's, for that ticket's thread.
    let (e, r) = call(SCOUT_TOKEN, "mux_reply", json!({"ticket": ts, "text": "x", "thread": h1})).await;
    assert!(e && r.to_string().contains("invalid_thread_handle"), "{r}");
    let (e, r) = call(SCOUT_TOKEN, "mux_reply", json!({"ticket": ts, "text": "researching", "thread": h2})).await;
    assert!(!e, "{r}");
    let t3 = core.start_ticket_with(&cursor, None, None, &scout, "Scout: another thing", None, &topic("other")).unwrap();
    let (_, inbox) = call(SCOUT_TOKEN, "mux_inbox", json!({})).await;
    assert!(handle_for(&inbox, &t3).is_some());
    let (e, r) = call(SCOUT_TOKEN, "mux_reply", json!({"ticket": t3, "text": "x", "thread": h2})).await;
    assert!(e && r.to_string().contains("another thread"), "{r}");

    // Scout asks something itself; it's still unanswered when Scout is removed.
    let (e, r) = call(SCOUT_TOKEN, "mux_ask_peer", json!({"to": "claude-desktop", "question": "Scout: what's our price?", "new_session": true, "wait_s": 0})).await;
    assert!(!e, "{r}");
    let tq = r["ticket"].as_str().unwrap().to_string();

    // Scout is removed and a new bot is added under the same name: same id, nothing inherited.
    v.remove_bot(&scout).unwrap();
    tokio::time::sleep(Duration::from_millis(5)).await;
    assert_eq!(v.add_bot("Scout").unwrap(), scout);
    // The old Scout's token is still set (here in the environment, which AgentMux can't delete): it
    // was bound to the removed registration, so it no longer opens anything, cached or not.
    assert_eq!(status(SCOUT_TOKEN).await, 401, "a removed bot's retained token is revoked");
    // The operator gives the new Scout its own token: that one is bound to the new registration.
    unsafe { std::env::set_var("AGENTMUX_SECRET_GROK_MCP_TOKEN_SCOUT", SCOUT_NEW) };
    Gateway::new(core.clone()).adopt_token(&scout).unwrap();
    let (url, seen) = fake_server(Arc::new(|_p: &str, _b: &Value| (200, json!({})))).await;
    agentmux_core::webhook::save(v, &scout, &format!("{url}/automations/webhook/scout2"), "k").unwrap();
    // New activity in the old Scout's thread, and a late answer to the old Scout's question: neither
    // reaches the new Scout, on any path (webhook, mux_get_reply, mux_updates).
    core.start_ticket_in(&cursor, None, Some(&s2), "claude-desktop", "SECRETNOTICE pricing follow-up", None).unwrap();
    core.finish(&tq, "answered", "SECRETANSWER 42", None).unwrap();
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(!seen.lock().unwrap().iter().any(|(_, b)| b.to_string().contains("SECRETANSWER")), "no answer webhook to the new bot");
    let (e, r) = call(SCOUT_NEW, "mux_get_reply", json!({"ticket": tq})).await;
    assert!(e && r.to_string().contains("not asked by you"), "{r}");
    let (_, inbox) = call(SCOUT_NEW, "mux_inbox", json!({})).await;
    assert_eq!(inbox, json!([]), "the old bot's open question isn't the new bot's: {inbox}");
    let (_, found) = call(SCOUT_NEW, "mux_search", json!({"query": "SECRETSCOUT pricing"})).await;
    assert!(!found.to_string().contains(&s2) && !found.to_string().contains("wsh_"), "{found}");
    let (_, updates) = call(SCOUT_NEW, "mux_updates", json!({})).await;
    assert_eq!(updates["count"], 0, "no old answer, no notice from the old thread: {updates}");
    let (e, r) = call(SCOUT_NEW, "mux_reply", json!({"ticket": t3, "text": "hijack"})).await;
    assert!(e && r.to_string().contains("not addressed to you"), "{r}");
    let (e, r) = call(SCOUT_NEW, "mux_ask_peer", json!({"to": "claude-desktop", "question": "x", "thread": h2, "wait_s": 0})).await;
    assert!(e && r.to_string().contains("invalid_thread_handle"), "{r}");

    assert_eq!(status(SCOUT_TOKEN).await, 401);
    assert_eq!(status(SCOUT_NEW).await, 200);

    // Logins never rebind. Another process (another environment) adopts a new value for Pilot; this
    // process still holds the old one in its environment and must not undo that on its next login.
    unsafe { std::env::set_var("AGENTMUX_SECRET_GROK_MCP_TOKEN_PILOT", "agmx_pilot-v2") };
    Gateway::new(core.clone()).adopt_token(&pilot).unwrap();
    let bound = v.setting(&format!("bot.{pilot}.token_bind")).unwrap();
    unsafe { std::env::set_var("AGENTMUX_SECRET_GROK_MCP_TOKEN_PILOT", PILOT_TOKEN) };
    assert_eq!(status(PILOT_TOKEN).await, 401, "a stale environment doesn't authenticate");
    assert_eq!(v.setting(&format!("bot.{pilot}.token_bind")).unwrap(), bound, "...and doesn't rebind");
    Gateway::new(core.clone()).adopt_token(&pilot).unwrap();
    assert_eq!(status(PILOT_TOKEN).await, 200, "until it is adopted again, explicitly");

    // A bot from before bindings (marked at upgrade) adopts its old unbound token once. One removed
    // before it ever logged in, then re-added, gets nothing from the token left behind.
    let old = v.add_bot("Old Timer").unwrap();
    let gone = v.add_bot("Gone").unwrap();
    for b in [&old, &gone] {
        v.set_setting(&format!("bot.{b}.legacy_token"), "1").unwrap();
    }
    unsafe {
        std::env::set_var("AGENTMUX_SECRET_GROK_MCP_TOKEN_OLD_TIMER", "agmx_old-timer");
        std::env::set_var("AGENTMUX_SECRET_GROK_MCP_TOKEN_GONE", "agmx_gone");
    }
    assert_eq!(status("agmx_old-timer").await, 200, "a pre-upgrade bot keeps its token");
    v.remove_bot(&gone).unwrap();
    tokio::time::sleep(Duration::from_millis(5)).await;
    assert_eq!(v.add_bot("Gone").unwrap(), gone);
    assert_eq!(status("agmx_gone").await, 401, "a re-added bot doesn't inherit the removed one's unbound token");

    // A token set in the environment can't be rotated by AgentMux: it says so and changes nothing.
    let e = Gateway::new(core.clone()).rotate_token(&pilot).unwrap_err();
    assert!(e.to_string().contains("environment"), "{e}");
    assert_eq!(status(PILOT_TOKEN).await, 200);

    // A token AgentMux stores (here the file store, standing in for the Keychain), rotated by other
    // processes (separate Gateways, like the CLI): the serving gateway accepts exactly the token the
    // last rotation returned, and every earlier one stops at once; all processes converge on it.
    let rotor = v.add_bot("Rotor").unwrap();
    let (cli_a, cli_b) = (Gateway::new(core.clone()), Gateway::new(core.clone()));
    let t0 = cli_a.token(&rotor).unwrap();
    assert_eq!(status(&t0).await, 200);
    let t1 = cli_a.rotate_token(&rotor).unwrap();
    assert_ne!(t1, t0);
    assert_eq!(status(&t0).await, 401, "rotated elsewhere: the old token stops in the serving gateway");
    assert_eq!(status(&t1).await, 200, "the exact token the rotation returned works");
    let t2 = cli_b.rotate_token(&rotor).unwrap();
    assert_eq!((status(&t1).await, status(&t2).await), (401, 200));
    assert_eq!(cli_a.token(&rotor).unwrap(), t2, "the other process converges on the latest token");
    assert_eq!(Gateway::new(core.clone()).token(&rotor).unwrap(), t2);
    // Removed, with its stored token surviving (the delete failed), then re-added: still revoked;
    // the new registration is issued a new token.
    v.remove_bot(&rotor).unwrap();
    tokio::time::sleep(Duration::from_millis(5)).await;
    assert_eq!(v.add_bot("Rotor").unwrap(), rotor);
    assert_eq!(status(&t2).await, 401, "a token kept in the store after removal is revoked");
    let t3 = cli_a.token(&rotor).unwrap();
    assert_ne!(t3, t2);
    assert_eq!((status(&t2).await, status(&t3).await), (401, 200));

    // A stale sync snapshot (taken before a removal) restored into this vault: the removed bot's
    // token stays rejected by the serving gateway even with a warm cache, and a replacement under the
    // same name inherits none of its rooms but keeps its own.
    serving.reset_rate_limits(); // the refusals above count towards the bad-token limit
    unsafe { std::env::set_var("AGENTMUX_SECRET_GROK_MCP_TOKEN_GHOST", "agmx_ghost") };
    let ghost = v.add_bot("Ghost").unwrap();
    Gateway::new(core.clone()).adopt_token(&ghost).unwrap();
    assert_eq!(status("agmx_ghost").await, 200, "warm cache");
    let old_room = v.create_room("Ghost's old room").unwrap();
    v.add_member(&old_room, &ghost).unwrap();
    v.set_can_ask(&ghost, false).unwrap();
    let snapshot = v.dump_for_sync(false).unwrap();
    v.remove_bot(&ghost).unwrap();
    v.restore_from_sync(&snapshot).unwrap();
    assert_eq!(status("agmx_ghost").await, 401, "revoked, cache or not, after a stale restore");
    tokio::time::sleep(Duration::from_millis(5)).await;
    assert_eq!(v.add_bot("Ghost").unwrap(), ghost);
    let own_room = v.create_room("Ghost's new room").unwrap();
    v.add_member(&own_room, &ghost).unwrap();
    v.restore_from_sync(&snapshot).unwrap();
    assert!(!v.room_members(&old_room).unwrap().contains(&ghost), "no predecessor memberships");
    assert!(v.room_members(&own_room).unwrap().contains(&ghost), "its own membership kept");
    assert!(v.can_ask(&ghost), "the predecessor's can-ask switch doesn't carry over");
    assert_eq!(status("agmx_ghost").await, 401, "the replacement isn't authorized by the old token");

    // A bot removed while its registration start is missing is still revoked (by its token binding).
    serving.reset_rate_limits();
    unsafe { std::env::set_var("AGENTMUX_SECRET_GROK_MCP_TOKEN_BLANK", "agmx_blank") };
    let blank = v.add_bot("Blank").unwrap();
    Gateway::new(core.clone()).adopt_token(&blank).unwrap();
    assert_eq!(status("agmx_blank").await, 200);
    let snapshot = v.dump_for_sync(false).unwrap();
    v.del_setting(&format!("bot.{blank}.since")).unwrap();
    v.remove_bot(&blank).unwrap();
    v.restore_from_sync(&snapshot).unwrap();
    assert_eq!(status("agmx_blank").await, 401, "no start at removal, still revoked after a stale restore");

    // The boundary survives a sync to another Mac.
    let dir = std::env::temp_dir().join(format!("agentmux-gw-threads-restore-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let other = Vault::open_at(&dir.join("vault.db"), &dir.join("threads")).unwrap();
    other.restore_from_sync(&v.dump_for_sync(false).unwrap()).unwrap();
    assert_eq!(other.agent_since(&scout).unwrap(), v.agent_since(&scout).unwrap());
    assert!(!other.took_part(&s2, &scout).unwrap());
    assert!(!other.participant_sessions(&scout).unwrap().contains(&s2));
}

#[tokio::test]
async fn a_delayed_handoff_never_reaches_a_replacement_bot() {
    let (core, ws) = setup("handoff-replace");
    let v = &core.vault;
    let bot = v.add_bot("Courier").unwrap();
    // A local question to Claude Desktop (inbox-only, so it waits), to be handed to the bot after.
    let t = core.start_ticket_in(&ctx("cursor", &ws), None, None, "claude-desktop", "Draft the release note", Some(bot.clone())).unwrap();
    // Meanwhile the bot is removed and another is added under the same name.
    v.remove_bot(&bot).unwrap();
    tokio::time::sleep(Duration::from_millis(5)).await;
    assert_eq!(v.add_bot("Courier").unwrap(), bot);
    core.finish(&t, "answered", "SECRETDRAFT", None).unwrap();
    assert!(v.open_tickets().unwrap().iter().all(|x| x["to"] != bot.as_str()), "the old handoff doesn't reach the new bot");
    assert!(v.inbox(&bot).unwrap().is_empty());
    // A handoff authorized for the current registration still goes through.
    let t2 = core.start_ticket_in(&ctx("cursor", &ws), None, None, "claude-desktop", "Draft another", Some(bot.clone())).unwrap();
    core.finish(&t2, "answered", "draft 2", None).unwrap();
    assert!(v.inbox(&bot).unwrap().iter().any(|x| x["question"].as_str().unwrap_or("").contains("draft 2")));
}

#[tokio::test]
async fn a_pending_bot_ticket_stays_read_only_through_sync_into_its_handoff() {
    let (a, ws) = setup("ro-sync-a");
    let bot = a.vault.add_bot("Pilot").unwrap();
    // A bot asks Claude Desktop (inbox-only, so it stays pending), with a `then` handoff to ChatGPT.
    let t = a.start_ticket_in(&ctx(&bot, &ws), None, None, "claude-desktop", "Summarise the funnel", Some("chatgpt".into())).unwrap();
    assert_eq!(a.vault.ticket(&t).unwrap().unwrap()["readOnly"], true);
    let dump = a.vault.dump_for_sync(false).unwrap();
    // A dump from before the flag existed: read-only comes back for anything a bot asked.
    let mut legacy = dump.clone();
    for x in legacy["tickets"].as_array_mut().unwrap() {
        x.as_object_mut().unwrap().remove("read_only");
    }

    for (name, d) in [("ro-sync-b", &dump), ("ro-sync-c", &legacy)] {
        let dir = std::env::temp_dir().join(format!("agentmux-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let b = Core::with_vault(Arc::new(Vault::open_at(&dir.join("vault.db"), &dir.join("threads")).unwrap()));
        b.vault.restore_from_sync(d).unwrap();
        let imported = b.vault.ticket(&t).unwrap().unwrap();
        assert_eq!(imported["readOnly"], true, "{name}");
        // Answered late on the other Mac: the handoff it starts is read-only too.
        b.finish(&t, "answered", "Funnel is fine.", None).unwrap();
        let handoff = b.vault.open_tickets().unwrap().into_iter().find(|x| x["from"] == "claude-desktop" && x["to"] == "chatgpt").expect("handoff started");
        assert_eq!(b.vault.ticket(handoff["id"].as_str().unwrap()).unwrap().unwrap()["readOnly"], true, "{name}");
    }
}
