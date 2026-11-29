//! Milestone 3 release test: "is it fixed?" is answered from the recorded result of the right thread,
//! from the phone (handle) or a fresh chat (one tap if unclear), with zero agents woken; "run it again"
//! creates exactly one ticket; the newest attempt's result wins over a late answer to an older one.

mod common;
use common::*;
use serde_json::{json, Value};

fn tickets(core: &std::sync::Arc<agentmux_core::Core>) -> usize {
    let v = &core.vault;
    v.room_ids().unwrap().iter().flat_map(|r| v.session_ids(r).unwrap()).map(|s| v.messages(&s).unwrap().iter().filter(|m| m["type"] == "a2a_request").count()).sum()
}

#[tokio::test]
async fn is_it_fixed_is_answered_from_the_record_without_waking_anyone() {
    let (core, ws) = setup("status-loop");
    let v = &core.vault;
    let phone = v.add_bot("Phone").unwrap();
    let root = std::path::PathBuf::from("/");

    // Two active bugs in one product: PostHog (reported from the phone) and Flutter.
    let (r, _) = tool(&core, &phone, &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "PostHog init fires twice on apito.io", "wait_s": 0})).await.unwrap();
    let t1 = r["ticket"].as_str().unwrap().to_string();
    let handle = r["threadHandle"].as_str().expect("handle").to_string();
    let posthog = session_of(&core, &t1);
    let (r, _) = tool(&core, "gemini", &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "Flutter iOS build fails on CI", "new_session": true, "wait_s": 0})).await.unwrap();
    assert_ne!(session_of(&core, r["ticket"].as_str().unwrap()), posthog);

    // The worker answers with a typed, tested result; "tested" without evidence is refused.
    let e = tool(&core, "claude-desktop", &root, "mux_reply", json!({"ticket": t1, "text": "fixed", "outcome": "fixed", "verification": "tested"})).await.unwrap_err();
    assert!(e.contains("evidence"), "{e}");
    tool(&core, "claude-desktop", &root, "mux_reply", json!({"ticket": t1, "text": "Guarded posthog.init in BaseLayout.", "outcome": "fixed", "verification": "tested",
        "release_stage": "deployed to staging", "head": "abc1234",
        "evidence": {"head": "abc1234", "commands": ["npm test -- posthog"], "passed": ["posthog init once"], "files_changed": ["src/layouts/BaseLayout.astro"]}})).await.unwrap();

    let before = (tickets(&core), v.counter("worker_start").unwrap(), v.counter("writer_run").unwrap());

    // Phone: "is it fixed?" with the handle → the recorded result, nothing created, nobody woken.
    let (s, _) = tool(&core, &phone, &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "is it fixed?", "thread": handle})).await.unwrap();
    assert_eq!(s["status"], "answered_from_record", "{s}");
    let answer = s["answer"].as_str().unwrap();
    assert!(answer.contains("fixed (tested)") && answer.contains("deployed to staging") && answer.contains("BaseLayout"), "{answer}");
    assert_eq!(s["result"]["evidence"]["commands"][0], "npm test -- posthog");
    // Bengali, and without the handle (the phone's recent conversation): the same thread.
    let (s2, _) = tool(&core, &phone, &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "ঠিক হইছে?"})).await.unwrap();
    assert_eq!(s2["session"], posthog.as_str(), "{s2}");
    assert_eq!((tickets(&core), v.counter("worker_start").unwrap(), v.counter("writer_run").unwrap()), before, "status woke or created nothing");

    // A fresh Claude chat: two plausible bugs, so one tap; then the same answer.
    let (q, _) = tool(&core, "claude", &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "is it fixed?"})).await.unwrap();
    assert_eq!(q["status"], "needs_choice", "{q}");
    let pick = q["options"].as_array().unwrap().iter().find(|o| o["session"] == posthog.as_str()).expect("PostHog offered")["pick"].clone();
    let (s3, _) = tool(&core, "claude", &ws, "mux_ask_peer", json!({"to": "claude-desktop", "choice": q["choice"], "pick": pick})).await.unwrap();
    assert_eq!(s3["status"], "answered_from_record", "{s3}");
    assert_eq!(s3["answer"], s["answer"]);
    // A redelivered status question (same request_id) is answered again, still without a ticket.
    for _ in 0..2 {
        let (d, _) = tool(&core, &phone, &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "any update?", "thread": handle, "request_id": "phone-77"})).await.unwrap();
        assert_eq!(d["status"], "answered_from_record", "{d}");
    }
    assert_eq!((tickets(&core), v.counter("worker_start").unwrap()), (before.0, before.1));

    // "run the test again" → exactly one ticket, in the PostHog thread.
    let (w, _) = tool(&core, &phone, &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "run the test again", "thread": handle, "wait_s": 0})).await.unwrap();
    let t2 = w["ticket"].as_str().unwrap_or_else(|| panic!("{w}")).to_string();
    assert_eq!(session_of(&core, &t2), posthog);
    assert_eq!(tickets(&core), before.0 + 1);
    // Status while that attempt runs: the last result, plus that a newer attempt is open.
    let (s4, _) = tool(&core, &phone, &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "status?", "thread": handle})).await.unwrap();
    assert!(s4["answer"].as_str().unwrap().contains("newer attempt"), "{s4}");
    // Status and work together: the status first, then one more ticket.
    let (m, _) = tool(&core, &phone, &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "is it fixed? if not run it again", "thread": handle, "wait_s": 0})).await.unwrap();
    let t3 = m["ticket"].as_str().unwrap_or_else(|| panic!("{m}")).to_string();
    assert_eq!(m["statusBefore"]["status"], "answered_from_record", "{m}");
    assert_eq!(tickets(&core), before.0 + 2);

    // The newest attempt (t3) fails; then the older one (t2) answers late with success. Status
    // reports the newest attempt's failure, not the late success.
    tool(&core, "claude-desktop", &root, "mux_reply", json!({"ticket": t3, "text": "Fails again on Safari.", "outcome": "failed", "verification": "tested",
        "evidence": {"commands": ["npm test -- posthog"], "failed": ["posthog init once (webkit)"]}})).await.unwrap();
    tool(&core, "claude-desktop", &root, "mux_reply", json!({"ticket": t2, "text": "All green.", "outcome": "passed", "verification": "tested", "evidence": {"commands": ["npm test"]}})).await.unwrap();
    let (s5, _) = tool(&core, &phone, &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "did it pass?", "thread": handle})).await.unwrap();
    let a5 = s5["answer"].as_str().unwrap();
    assert!(a5.contains("failed (tested)") && a5.contains("Safari") && !a5.contains("All green"), "{a5}");
    assert_eq!(s5["result"]["ticket"], t3.as_str());

    // An answer without a typed result is only "reported"; never "tested".
    let (w2, _) = tool(&core, &phone, &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "rerun on webkit", "thread": handle, "wait_s": 0})).await.unwrap();
    tool(&core, "claude-desktop", &root, "mux_reply", json!({"ticket": w2["ticket"], "text": "Looks fine now I think."})).await.unwrap();
    let (s6, _) = tool(&core, &phone, &ws, "mux_ask_peer", json!({"to": "claude-desktop", "question": "is it fixed?", "thread": handle})).await.unwrap();
    assert!(s6["answer"].as_str().unwrap().contains("reported, not verified"), "{s6}");

    // Every status answer was recorded as a decision; none started a worker or a writer.
    let d: Vec<Value> = v.decisions(50).unwrap().into_iter().filter(|x| x["outcome"] == "status").collect();
    assert!(d.len() >= 7, "{d:?}");
    assert_eq!(v.counter("worker_start").unwrap(), before.1);
    assert_eq!(v.counter("writer_run").unwrap(), before.2);
    assert!(v.counter("status_answer").unwrap() >= 7);
}
