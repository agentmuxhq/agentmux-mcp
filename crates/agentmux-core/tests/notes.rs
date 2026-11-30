//! Release 2, step A: thread-to-thread notes. A note is addressed to a thread (handle, id or a
//! description), wakes that thread's owner (which may be the sender itself in another folder), and its
//! answer comes back to the sender's thread. Unclear → one-tap choice, never a guess.
//! `claude-desktop` is inbox-only, so nothing is actually launched here.

mod common;
use common::*;
use serde_json::json;
use std::path::PathBuf;

fn folder(base: &PathBuf, name: &str) -> PathBuf {
    let p = base.parent().unwrap().join(name);
    std::fs::create_dir_all(&p).unwrap();
    p
}

#[tokio::test]
async fn a_note_reaches_another_thread_of_the_same_agent_and_its_answer_comes_back() {
    let (core, ws) = setup("notes-main");
    let v = &core.vault;
    let (apito, suchok, kisti) = (folder(&ws, "apito"), folder(&ws, "suchok"), folder(&ws, "kisti"));

    // Three products, each with an "auth" thread (cursor asked claude-desktop there, answered).
    let thread = |dir: &PathBuf| {
        let t = ask_or_new(&core, &ctx("cursor", dir), "claude-desktop", Some("auth"), "Auth work?");
        core.finish(&t, "answered", "ok", None).unwrap();
        v.ticket(&t).unwrap().unwrap()["sessionId"].as_str().unwrap().to_string()
    };
    let (s_apito, s_suchok, s_kisti) = (thread(&apito), thread(&suchok), thread(&kisti));
    // claude-desktop's chats: one in Apito (where it is now), one bound to the Suchok thread.
    v.link_native("claude-desktop", "chat-suchok", &suchok.to_string_lossy(), &s_suchok).unwrap();
    v.link_native("claude-desktop", "chat-apito", &apito.to_string_lossy(), &s_apito).unwrap();

    // 1. A description with a clear winner: the Suchok thread, owned by claude-desktop itself.
    let (r, _) = tool(&core, "claude-desktop", &apito, "mux_send_note", json!({"to_thread": "Suchok auth", "text": "Apito auth now issues apt_ tokens. Reply ok."})).await.unwrap();
    assert_eq!((r["status"].as_str(), r["session"].as_str(), r["to"].as_str()), (Some("sent"), Some(s_suchok.as_str()), Some("claude-desktop")), "{r}");
    assert!(r["thread"].as_str().unwrap().to_lowercase().contains("suchok"), "{r}");
    let ticket = r["ticket"].as_str().unwrap().to_string();
    let t = v.ticket(&ticket).unwrap().unwrap();
    assert!(t["question"].as_str().unwrap().contains("Note from the thread") && t["question"].as_str().unwrap().contains("Reply ok."), "{t}");
    // The sender's chat stays bound to its own thread.
    assert_eq!(v.native_for("claude-desktop", &s_apito).unwrap().unwrap().native_id, "chat-apito");
    assert_eq!(v.thread_binding("claude-desktop", "chat-apito").unwrap().as_deref(), Some(s_apito.as_str()));

    // 2. One open note per target thread.
    let e = tool(&core, "claude-desktop", &apito, "mux_send_note", json!({"to_thread": "Suchok auth", "text": "another"})).await.unwrap_err();
    assert!(e.contains("still working"), "{e}");

    // 3. The answer comes back to the Apito thread (a message) and to the sender (mux_updates).
    core.finish(&ticket, "answered", "ok", None).unwrap();
    let back = v.messages(&s_apito).unwrap();
    assert!(back.iter().any(|m| m["text"].as_str().unwrap_or("").contains("answered your note: ok")), "{back:?}");
    let (u, _) = tool(&core, "claude-desktop", &apito, "mux_updates", json!({})).await.unwrap();
    assert!(u.to_string().contains("answered your note"), "{u}");
    // A repeated finish doesn't link it back twice.
    core.finish(&ticket, "answered", "ok", None).unwrap();
    assert_eq!(v.messages(&s_apito).unwrap().iter().filter(|m| m["text"].as_str().unwrap_or("").contains("answered your note")).count(), 1);

    // 4. Not to the thread you're in.
    let e = tool(&core, "claude-desktop", &apito, "mux_send_note", json!({"to_thread": s_apito, "text": "x"})).await.unwrap_err();
    assert!(e.contains("thread you're in"), "{e}");

    // 5. Unclear ("auth" names Suchok's and Kisti's threads alike): a one-tap choice, nothing created.
    let before = v.open_tickets().unwrap().len();
    let (c, _) = tool(&core, "claude-desktop", &apito, "mux_send_note", json!({"to_thread": "auth", "text": "Rotate the keys", "request_id": "n-1"})).await.unwrap();
    assert_eq!(c["status"], "needs_choice", "{c}");
    assert_eq!(v.open_tickets().unwrap().len(), before);
    let opts = c["options"].as_array().unwrap();
    assert!(opts.iter().all(|o| o["session"] != s_apito.as_str()), "the sender's own thread isn't offered: {c}");
    let kisti_pick = opts.iter().find(|o| o["session"] == s_kisti.as_str()).unwrap()["pick"].as_str().unwrap().to_string();
    let (sent, _) = tool(&core, "claude-desktop", &apito, "mux_send_note", json!({"choice": c["choice"], "pick": kisti_pick})).await.unwrap();
    assert_eq!((sent["status"].as_str(), sent["session"].as_str()), (Some("sent"), Some(s_kisti.as_str())), "{sent}");
    // Kisti's thread has no bound chat: whoever last worked there (claude-desktop answered) is woken.
    assert_eq!(sent["to"], "claude-desktop");
    assert!(v.ticket(sent["ticket"].as_str().unwrap()).unwrap().unwrap()["question"].as_str().unwrap().contains("Rotate the keys"));
    // A double tap and a redelivered request give the same note, not a second one.
    let (again, _) = tool(&core, "claude-desktop", &apito, "mux_send_note", json!({"choice": c["choice"], "pick": kisti_pick})).await.unwrap();
    assert_eq!(again["ticket"], sent["ticket"]);
    let (redo, _) = tool(&core, "claude-desktop", &apito, "mux_send_note", json!({"to_thread": "auth", "text": "Rotate the keys", "request_id": "n-1"})).await.unwrap();
    assert_eq!(redo["ticket"], sent["ticket"], "{redo}");

    // 6. Nothing matches: an error that says so; no thread is created.
    let threads = v.room_ids().unwrap().iter().map(|r| v.session_ids(r).unwrap().len()).sum::<usize>();
    let e = tool(&core, "claude-desktop", &apito, "mux_send_note", json!({"to_thread": "billing dashboard", "text": "x"})).await.unwrap_err();
    assert!(e.contains("no thread matches"), "{e}");
    assert_eq!(v.room_ids().unwrap().iter().map(|r| v.session_ids(r).unwrap().len()).sum::<usize>(), threads);
}
