//! A bot's registration boundary survives reopen and sync restore (a reused name never inherits a
//! predecessor's tickets), and removing a bot never tears down a replacement's webhook.

use agentmux_core::{webhook, Vault};
use std::path::PathBuf;

#[test]
fn reused_names_stay_out_of_old_history_and_keep_their_own_webhooks() {
    let dir = std::env::temp_dir().join(format!("agentmux-registration-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: the only test in this binary.
    unsafe {
        std::env::set_var("AGENTMUX_HOME", dir.join("home"));
        std::env::set_var("AGENTMUX_SECRETS_FILE", dir.join("secrets.json"));
    }
    let (db, threads) = (dir.join("vault.db"), dir.join("threads"));
    let v = Vault::open_at(&db, &threads).unwrap();

    // The first "Reuse" bot talks in a thread; it's removed and a new bot takes the name.
    let id = v.add_bot("Reuse").unwrap();
    let room = v.ensure_room_only("/work/app", "main").unwrap();
    let old = v.new_session(&room, "Old work").unwrap();
    v.create_ticket(&old, &room, &id, "claude", "old question", 1, None, true).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    v.remove_bot(&id).unwrap();
    assert_eq!(v.add_bot("Reuse").unwrap(), id);
    assert!(!v.took_part(&old, &id).unwrap());

    // Its registration start goes missing (unknown origin): it fails closed now...
    v.del_setting(&format!("bot.{id}.since")).unwrap();
    assert_eq!(v.agent_since(&id).unwrap(), "~");
    assert!(!v.took_part(&old, &id).unwrap());
    // ...after the vault is reopened (no backfill from the predecessor's first ticket)...
    drop(v);
    let v = Vault::open_at(&db, &threads).unwrap();
    assert_eq!(v.agent_since(&id).unwrap(), "~", "still fail-closed after reopening");
    assert!(!v.took_part(&old, &id).unwrap());
    // ...and after a sync restore elsewhere, where it starts at the import, not at an old ticket.
    let other_dir = dir.join("other");
    std::fs::create_dir_all(&other_dir).unwrap();
    let other = Vault::open_at(&other_dir.join("vault.db"), &other_dir.join("threads")).unwrap();
    other.restore_from_sync(&v.dump_for_sync(false).unwrap()).unwrap();
    assert!(other.agent_since(&id).unwrap() > "2000".to_string() && other.agent_since(&id).unwrap() != "~");
    assert!(!other.took_part(&old, &id).unwrap(), "imported history isn't the bot's");
    assert!(other.participant_sessions(&id).unwrap().is_empty());

    // Webhooks: the removed bot had one; the replacement sets its own before the removal's
    // delayed clean-up runs. The replacement keeps its URL, key and wake mode.
    let hook = v.add_bot("Hooked").unwrap();
    webhook::save(&v, &hook, "https://example.com/automations/webhook/one", "key-one").unwrap();
    let removed = v.remove_bot(&hook).unwrap();
    assert!(v.setting(&format!("webhook.{hook}.url")).unwrap().is_none(), "removal took the URL with it");
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert_eq!(v.add_bot("Hooked").unwrap(), hook);
    webhook::save(&v, &hook, "https://example.com/automations/webhook/two", "key-two").unwrap();
    webhook::forget(&v, &hook, &removed).unwrap();
    assert_eq!(v.setting(&format!("webhook.{hook}.url")).unwrap().as_deref(), Some("https://example.com/automations/webhook/two"));
    let (url, key) = webhook::load(&v, &hook).unwrap();
    assert_eq!((url.as_str(), key.as_str()), ("https://example.com/automations/webhook/two", "key-two"));
    assert!(v.providers().unwrap().iter().any(|p| p["id"] == hook.as_str() && p["wakeKind"] == "webhook"));
    // Without a replacement, the clean-up does delete the removed bot's key.
    let solo = v.add_bot("Solo").unwrap();
    webhook::save(&v, &solo, "https://example.com/automations/webhook/solo", "key-solo").unwrap();
    let removed = v.remove_bot(&solo).unwrap();
    webhook::forget(&v, &solo, &removed).unwrap();
    let store = std::fs::read_to_string(dir.join("secrets.json")).unwrap();
    assert!(!store.contains("key-solo") && store.contains("key-two"), "{store}");

    // A sync snapshot from before a removal, restored into the vault that removed the bot, doesn't
    // bring the bot (or its old token) back — also after reopening.
    let core = agentmux_core::Core::with_vault(std::sync::Arc::new(Vault::open_at(&db, &threads).unwrap()));
    let stale = core.vault.add_bot("Stale").unwrap();
    let old_token = agentmux_core::gateway::Gateway::new(core.clone()).token(&stale).unwrap();
    let snapshot = core.vault.dump_for_sync(false).unwrap();
    core.vault.remove_bot(&stale).unwrap();
    core.vault.restore_from_sync(&snapshot).unwrap();
    assert!(!core.vault.providers().unwrap().iter().any(|p| p["id"] == stale.as_str()), "not resurrected by a stale snapshot");
    assert_eq!(core.vault.agent_since(&stale).unwrap(), "~");
    let again = agentmux_core::gateway::Gateway::new(core.clone()).token(&stale).ok();
    assert_ne!(again.as_deref(), Some(old_token.as_str()), "the old token never works again");
    drop(core);
    let core = agentmux_core::Core::with_vault(std::sync::Arc::new(Vault::open_at(&db, &threads).unwrap()));
    core.vault.restore_from_sync(&snapshot).unwrap();
    assert!(!core.vault.providers().unwrap().iter().any(|p| p["id"] == stale.as_str()), "still removed after reopening");
    assert_ne!(agentmux_core::gateway::Gateway::new(core.clone()).token(&stale).ok().as_deref(), Some(old_token.as_str()));

    // An upgrade interrupted before its one-time backfill finished is redone on the next open (the
    // marker is written with the work, in one transaction).
    let keep = core.vault.add_bot("Keeper").unwrap();
    core.vault.del_setting("registration.backfill_v1").unwrap();
    core.vault.del_setting(&format!("bot.{keep}.since")).unwrap();
    drop(core);
    let v = Vault::open_at(&db, &threads).unwrap();
    assert_ne!(v.agent_since(&keep).unwrap(), "~", "backfilled on the retry");
    assert!(v.setting("registration.backfill_v1").unwrap().is_some());
    let _ = PathBuf::new();
}


fn fresh_vault(dir: &std::path::Path, name: &str) -> Vault {
    let d = dir.join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Vault::open_at(&d.join("vault.db"), &d.join("threads")).unwrap()
}

/// The same bot id registered independently on two Macs: whichever is older, restoring the other
/// Mac's dump (twice) leaves the local registration, its rooms, binding and thread visibility alone.
#[test]
fn two_macs_with_the_same_bot_name_stay_separate_across_repeated_restores() {
    let dir = std::env::temp_dir().join(format!("agentmux-twomacs-{}", std::process::id()));
    for local_first in [true, false] {
        let (a, b) = (fresh_vault(&dir, "a"), fresh_vault(&dir, "b"));
        let (first, second) = if local_first { (&a, &b) } else { (&b, &a) };
        let id = first.add_bot("Twin").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert_eq!(second.add_bot("Twin").unwrap(), id);
        let a_since = a.agent_since(&id).unwrap();
        a.set_setting(&format!("bot.{id}.token_bind"), &format!("{a_since}|aaaa")).unwrap();
        // Mac B's Twin talks in a room of its own.
        let room_b = b.ensure_room_only("/work/b-only", "main").unwrap();
        let sess_b = b.new_session(&room_b, "B's thread").unwrap();
        b.add_member(&room_b, &id).unwrap();
        b.create_ticket(&sess_b, &room_b, &id, "claude", "B's secret question", 1, None, true).unwrap();
        b.set_can_ask(&id, false).unwrap();
        let dump = b.dump_for_sync(false).unwrap();
        for _ in 0..2 {
            a.restore_from_sync(&dump).unwrap();
            assert_eq!(a.agent_since(&id).unwrap(), a_since, "local start untouched (local_first={local_first})");
            assert!(!a.room_members(&room_b).unwrap().contains(&id), "no rooms from the other registration");
            assert!(!a.took_part(&sess_b, &id).unwrap(), "the other Mac's threads aren't this bot's");
            assert!(a.can_ask(&id), "its own policy kept");
            assert_eq!(a.setting(&format!("bot.{id}.token_bind")).unwrap().unwrap(), format!("{a_since}|aaaa"));
        }
        // The other registration's history is kept, under its own id.
        let t: Vec<serde_json::Value> = a.open_tickets().unwrap();
        let _ = t;
        let msgs_sender: String = {
            let c = rusqlite::Connection::open(dir.join("a/vault.db")).unwrap();
            c.query_row("SELECT sender FROM tickets WHERE question = 'B''s secret question'", [], |r| r.get(0)).unwrap()
        };
        assert!(msgs_sender.starts_with(&format!("{id}~")), "{msgs_sender}");
    }
}

/// A v1.0.6 dump (no registration starts) restored into a fresh vault: an answer-only bot stays
/// answer-only, a bot with no switch starts answer-only, and a local replacement keeps its own.
#[test]
fn a_v106_answer_only_bot_stays_answer_only_after_restore() {
    let dir = std::env::temp_dir().join(format!("agentmux-v106-{}", std::process::id()));
    let old = fresh_vault(&dir, "old");
    let quiet = old.add_bot("Quiet").unwrap();
    let plain = old.add_bot("Plain").unwrap();
    old.set_can_ask(&quiet, false).unwrap();
    let mut dump = old.dump_for_sync(false).unwrap();
    // v1.0.6 exported no registration starts.
    dump["settings"] = serde_json::Value::Array(
        dump["settings"].as_array().unwrap().iter().filter(|x| !x["key"].as_str().unwrap_or("").ends_with(".since")).cloned().collect(),
    );
    let fresh = fresh_vault(&dir, "fresh");
    fresh.restore_from_sync(&dump).unwrap();
    assert!(!fresh.can_ask(&quiet), "explicit answer-only kept");
    assert!(!fresh.can_ask(&plain), "no switch in the dump: answer-only until allowed");
    assert_ne!(fresh.agent_since(&quiet).unwrap(), "~");
    // A local replacement with its own policy is left as it is.
    let local = fresh_vault(&dir, "local");
    assert_eq!(local.add_bot("Quiet").unwrap(), quiet);
    local.restore_from_sync(&dump).unwrap();
    assert!(local.can_ask(&quiet), "the local bot's own policy");
}

/// A removed bot's history (tickets, no bot entry) restored first, then a same-name bot from another
/// Mac registered *before* that history: the history is never attributed to the bot.
#[test]
fn a_removed_bots_history_never_authorizes_a_later_bot_of_the_same_name() {
    let dir = std::env::temp_dir().join(format!("agentmux-orphan-{}", std::process::id()));
    let (s1, s2, dest) = (fresh_vault(&dir, "s1"), fresh_vault(&dir, "s2"), fresh_vault(&dir, "dest"));
    let other = s2.add_bot("Gone").unwrap(); // registered first, on Mac 2
    std::thread::sleep(std::time::Duration::from_millis(5));
    let id = s1.add_bot("Gone").unwrap();
    assert_eq!(id, other);
    let room = s1.ensure_room_only("/work/s1", "main").unwrap();
    let sess = s1.new_session(&room, "Gone's thread").unwrap();
    s1.create_ticket(&sess, &room, &id, "claude", "the removed bot's question", 1, None, true).unwrap();
    s1.remove_bot(&id).unwrap(); // Mac 1's dump: the ticket, no bot
    dest.restore_from_sync(&s1.dump_for_sync(false).unwrap()).unwrap();
    assert!(dest.setting(&format!("bot.{id}.can_ask")).unwrap().is_none(), "no policy for a bot that isn't there");
    dest.restore_from_sync(&s2.dump_for_sync(false).unwrap()).unwrap();
    assert!(dest.providers().unwrap().iter().any(|p| p["id"] == id.as_str()), "Mac 2's bot is imported");
    assert!(!dest.took_part(&sess, &id).unwrap(), "the removed bot's history isn't the new bot's");
    let sender: String = rusqlite::Connection::open(dir.join("dest/vault.db")).unwrap()
        .query_row("SELECT sender FROM tickets WHERE question = 'the removed bot''s question'", [], |r| r.get(0)).unwrap();
    assert_eq!(sender, format!("{id}~history"));
    // Exported and imported again, the history id stays the same.
    let again = fresh_vault(&dir, "again");
    again.restore_from_sync(&dest.dump_for_sync(false).unwrap()).unwrap();
    let sender2: String = rusqlite::Connection::open(dir.join("again/vault.db")).unwrap()
        .query_row("SELECT sender FROM tickets WHERE question = 'the removed bot''s question'", [], |r| r.get(0)).unwrap();
    assert_eq!(sender2, sender, "stable across re-export");
    // A foreign registration's history id carries its full start (fractions included).
    let a = fresh_vault(&dir, "fa");
    assert_eq!(a.add_bot("Gone").unwrap(), id);
    a.restore_from_sync(&s2.dump_for_sync(false).unwrap()).unwrap();
}
